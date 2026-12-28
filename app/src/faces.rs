//! Faces in photos: Apple's Vision framework finds them, and a model tells how alike they are.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, ensure};
use gpui_kit::RenderImage;
use image::RgbaImage;
use objc2::AnyThread;
use objc2::rc::{Retained, autoreleasepool};
use objc2_core_foundation::CGSize;
use objc2_foundation::{NSArray, NSDictionary};
use objc2_vision::{
  VNDetectFaceCaptureQualityRequest, VNDetectFaceLandmarksRequest, VNFaceLandmarkRegion2D, VNFaceObservation,
  VNFaceObservationAccepting, VNImageRequestHandler, VNRequest,
};
use rclip::model::download::fetch;
use rclip::model::onnx::OnnxModel;
use rusqlite::params;

use crate::facts::{FactsDb, Version, is_in_icloud, is_readable};
use crate::paths::{Photo, PhotoPath};
use crate::people::{FEATURES, Features};
use crate::turns::Turns;
use crate::{engine, threads, thumbs};

/// SFace, which comes with OpenCV under the Apache License 2.0. It tells whether two faces are the same person's as
/// well as models of ten times its size: right for 99.4% of the pairs of "Labeled Faces in the Wild".
const REPOSITORY: &str = "opencv/face_recognition_sface";
const REVISION: &str = "3d7082438a6e4551e840c9b2bb60b71e8da4b524";
const FILE: &str = "face_recognition_sface_2021dec.onnx";
const SHA256: &str = "0ba9fbfa01b5270c96627c4ef784da859931e02f04419c829e83484087c34e79";

/// The size photos are read at, in pixels on the longest side. More finds hardly any more faces.
const PIXELS: usize = 1600;
/// Faces less wide than this, in pixels, or less clear, are left out, to keep the background out of it.
const SMALLEST: f32 = 40.0;
const UNCLEAR: f32 = 0.2;
/// Photos looked at before what was found is saved.
const BATCH: usize = 32;

/// The model's input is this wide and tall.
const SIDE: usize = 112;
/// Where the model has the eyes, the tip of the nose and the corners of the mouth.
const PLACES: [[f32; 2]; 5] = [
  [38.2946, 51.6963],
  [73.5318, 51.5014],
  [56.0252, 71.7366],
  [41.5493, 92.3655],
  [70.7299, 92.2041],
];

/// Where a face is in a picture: its left and top edges, width and height, as parts of the picture's.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Area {
  pub x: f32,
  pub y: f32,
  pub width: f32,
  pub height: f32,
}

impl Area {
  /// Where it is once the picture is turned.
  pub fn turned(self, turns: Turns) -> Self {
    (0..turns.into()).fold(self, |area, _| Area {
      x: 1.0 - area.y - area.height,
      y: area.x,
      width: area.height,
      height: area.width,
    })
  }

  pub fn middle(&self) -> [f32; 2] {
    [self.x + self.width / 2.0, self.y + self.height / 2.0]
  }
}

/// A face in a picture.
#[derive(Clone, Debug)]
pub struct Found {
  pub area: Area,
  /// How well it can be seen, up to 1.
  pub quality: f32,
  /// Where its eyes, nose and mouth are, in pixels, as `PLACES` has them.
  points: [[f32; 2]; 5],
}

impl Found {
  /// Whether it's big and clear enough to tell whose it is, in a picture this wide.
  fn is_clear(&self, width: u32) -> bool {
    self.area.width * width as f32 >= SMALLEST && self.quality >= UNCLEAR
  }
}

/// The faces in the picture.
fn find(pixels: &mut RgbaImage) -> Option<Vec<Found>> {
  let (width, height) = pixels.dimensions();
  let image = thumbs::image(pixels)?;
  // Threads other than the main one have no pool of their own.
  autoreleasepool(|_| {
    // SAFETY: there are no options to get wrong, and the requests are used on this thread only.
    let faces = unsafe {
      let landmarks = VNDetectFaceLandmarksRequest::new();
      let quality = VNDetectFaceCaptureQualityRequest::new();
      let handler =
        VNImageRequestHandler::initWithCGImage_options(VNImageRequestHandler::alloc(), &image, &NSDictionary::new());
      let requests: [&VNRequest; 1] = [&landmarks];
      handler.performRequests_error(&NSArray::from_slice(&requests)).ok()?;
      let faces = landmarks.results()?;
      if faces.is_empty() {
        return Some(Vec::new());
      }
      // Of the same faces, which stay in their order.
      quality.setInputFaceObservations(Some(&faces));
      let requests: [&VNRequest; 1] = [&quality];
      handler.performRequests_error(&NSArray::from_slice(&requests)).ok()?;
      let graded = quality.results()?;
      faces.iter().zip(graded.iter()).collect::<Vec<_>>()
    };
    let size = CGSize::new(f64::from(width), f64::from(height));
    Some(
      faces
        .iter()
        .filter_map(|(face, graded)| found(face, graded, size))
        .collect(),
    )
  })
}

fn found(face: &VNFaceObservation, graded: &VNFaceObservation, size: CGSize) -> Option<Found> {
  // SAFETY: only reads what Vision found.
  unsafe {
    let bounds = face.boundingBox();
    let landmarks = face.landmarks()?;
    // From the top, as pixels are.
    let points = |part: Retained<VNFaceLandmarkRegion2D>| -> Vec<[f32; 2]> {
      let points = std::slice::from_raw_parts(part.pointsInImageOfSize(size).as_ptr(), part.pointCount());
      points
        .iter()
        .map(|point| [point.x as f32, (size.height - point.y) as f32])
        .collect()
    };
    let eyes = [
      middle(&points(landmarks.leftEye()?))?,
      middle(&points(landmarks.rightEye()?))?,
    ];
    let along = [eyes[1][0] - eyes[0][0], eyes[1][1] - eyes[0][1]];
    let place = |point: &[f32; 2]| point[0] * along[0] + point[1] * along[1];
    let lips = points(landmarks.outerLips()?);
    let left = lips.iter().min_by(|a, b| place(a).total_cmp(&place(b)))?;
    let right = lips.iter().max_by(|a, b| place(a).total_cmp(&place(b)))?;
    let nose = tip(&points(landmarks.noseCrest()?), eyes)?;
    Some(Found {
      area: Area {
        x: bounds.origin.x as f32,
        y: (1.0 - bounds.origin.y - bounds.size.height) as f32,
        width: bounds.size.width as f32,
        height: bounds.size.height as f32,
      },
      quality: graded.faceCaptureQuality().map_or(0.0, |quality| quality.floatValue()),
      points: [eyes[0], eyes[1], nose, *left, *right],
    })
  }
}

fn middle(points: &[[f32; 2]]) -> Option<[f32; 2]> {
  let count = points.len() as f32;
  let sum = |axis: usize| points.iter().map(|point| point[axis]).sum::<f32>() / count;
  (!points.is_empty()).then(|| [sum(0), sum(1)])
}

/// The end of the nose's ridge that's away from the eyes.
fn tip(ridge: &[[f32; 2]], eyes: [[f32; 2]; 2]) -> Option<[f32; 2]> {
  let between = middle(&eyes)?;
  let far = |point: &[f32; 2]| (point[0] - between[0]).powi(2) + (point[1] - between[1]).powi(2);
  ridge.iter().copied().max_by(|a, b| far(a).total_cmp(&far(b)))
}

/// Tells faces apart.
pub struct Model(OnnxModel);

impl Model {
  /// Downloads the model first if it's missing.
  fn open() -> Result<Self> {
    let file = engine::datadir()?.join("faces").join(FILE);
    fetch(REPOSITORY, REVISION, FILE, SHA256, &file)?;
    Self::load(&file)
  }

  pub fn load(file: &Path) -> Result<Self> {
    Ok(Model(OnnxModel::load(file)?))
  }

  /// What the face looks like, from its aligned picture: features of length 1.
  fn features(&self, input: Vec<f32>) -> Result<Features> {
    let mut features: Features = self
      .0
      .run(&[1, 3, SIDE, SIDE], input)?
      .try_into()
      .ok()
      .context("not the model's features")?;
    let length = features.iter().map(|value| value * value).sum::<f32>().sqrt();
    ensure!(length > 0.0, "a face without features");
    features.iter_mut().for_each(|value| *value /= length);
    Ok(features)
  }
}

/// The faces of a photo that are big and clear enough to tell whose they are, and the model's input for each.
fn read(photo: &Path, turns: Turns) -> Option<Vec<(Found, Vec<f32>)>> {
  let mut pixels = thumbs::rotated(thumbs::pixels(photo, PIXELS)?, turns);
  let mut faces = find(&mut pixels)?;
  faces.retain(|face| face.is_clear(pixels.width()));
  let faces = faces.into_iter().map(|face| {
    let input = aligned(&pixels, &face);
    (face, input)
  });
  Some(faces.collect())
}

/// The face and a little around it, at most `side` pixels wide and tall. `area` is where it is in the photo's file, and
/// `turns` is how far to turn it.
pub fn portrait(photo: &Path, area: Area, turns: Turns, side: usize) -> Option<Arc<RenderImage>> {
  /// How much bigger than the face it is.
  const AROUND: f32 = 1.5;
  // Sharp enough, unless that takes reading a huge picture.
  let share = (area.width.max(area.height) * AROUND).max(0.01);
  let pixels = thumbs::pixels(photo, ((side as f32 / share) as usize).clamp(480, 3000))?;
  let pixels = thumbs::rotated(pixels, turns);
  let area = area.turned(turns);
  let (width, height) = (pixels.width() as f32, pixels.height() as f32);
  let around = (area.width * width).max(area.height * height) * AROUND;
  let size = around.min(width).min(height).max(1.0);
  let [x, y] = area.middle();
  let left = (x * width - size / 2.0).clamp(0.0, width - size);
  let top = (y * height - size / 2.0).clamp(0.0, height - size);
  let part = image::imageops::crop_imm(&pixels, left as u32, top as u32, size as u32, size as u32).to_image();
  let side = (side as u32).min(part.width()).max(1);
  let part = image::imageops::resize(&part, side, side, image::imageops::FilterType::Triangle);
  Some(Arc::new(RenderImage::new(vec![image::Frame::new(part)])))
}

/// Which face, among all that were ever found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FaceId(pub i64);

/// A face that was found in a photo.
#[derive(Clone, Debug)]
pub struct Face {
  pub id: FaceId,
  pub photo: PhotoPath,
  /// Where it is in the photo's file, which isn't turned.
  pub area: Area,
  pub quality: f32,
  pub features: Features,
  /// The first of the faces it's grouped with, which may be itself. Nothing if it hasn't been compared yet.
  pub group: Option<FaceId>,
}

impl FactsDb {
  pub fn make_faces(&self) -> Result<()> {
    // Photos are looked at the way they're shown, as faces that lie on their side aren't always found.
    Ok(self.0.execute_batch(
      "CREATE TABLE IF NOT EXISTS looked (
        path TEXT PRIMARY KEY, modified_at INTEGER NOT NULL, size INTEGER NOT NULL, turns INTEGER NOT NULL
      );
      CREATE TABLE IF NOT EXISTS faces (
        id INTEGER PRIMARY KEY AUTOINCREMENT, path TEXT NOT NULL,
        x REAL NOT NULL, y REAL NOT NULL, width REAL NOT NULL, height REAL NOT NULL,
        quality REAL NOT NULL, features BLOB NOT NULL, person INTEGER
      );
      CREATE INDEX IF NOT EXISTS faces_by_path ON faces (path);",
    )?)
  }

  /// All faces that were found.
  pub fn faces(&self) -> Result<Vec<Face>> {
    let mut statement = self
      .0
      .prepare("SELECT id, path, x, y, width, height, quality, features, person FROM faces ORDER BY id")?;
    let faces = statement.query_map([], |row| {
      let mut features = [0.0; FEATURES];
      let kept: Vec<u8> = row.get(7)?;
      for (feature, bytes) in features.iter_mut().zip(kept.as_chunks::<4>().0) {
        *feature = f32::from_le_bytes(*bytes);
      }
      Ok(Face {
        id: FaceId(row.get(0)?),
        photo: row.get(1)?,
        area: Area {
          x: row.get(2)?,
          y: row.get(3)?,
          width: row.get(4)?,
          height: row.get(5)?,
        },
        quality: row.get(6)?,
        features,
        group: row.get::<_, Option<i64>>(8)?.map(FaceId),
      })
    })?;
    Ok(faces.collect::<rusqlite::Result<_>>()?)
  }

  /// Keeps which faces these are grouped with.
  pub fn group_faces(&mut self, groups: &[(FaceId, FaceId)]) -> Result<()> {
    if groups.is_empty() {
      return Ok(());
    }
    let transaction = self.0.transaction()?;
    for (face, group) in groups {
      transaction
        .prepare_cached("UPDATE faces SET person = ? WHERE id = ?")?
        .execute([group.0, face.0])?;
    }
    Ok(transaction.commit()?)
  }

  /// Keeps what was found in a photo as it's turned, in place of what was found in it before.
  pub fn set_faces(
    &mut self,
    photo: &Photo,
    version: Version,
    turns: Turns,
    faces: &[(Area, f32, Features)],
  ) -> Result<()> {
    let transaction = self.0.transaction()?;
    transaction
      .prepare_cached("DELETE FROM faces WHERE path = ?")?
      .execute([photo])?;
    for (area, quality, features) in faces {
      let features: Vec<u8> = features.iter().flat_map(|feature| feature.to_le_bytes()).collect();
      transaction
        .prepare_cached(
          "INSERT INTO faces (path, x, y, width, height, quality, features) VALUES (?, ?, ?, ?, ?, ?, ?)",
        )?
        .execute(params![
          photo,
          area.x,
          area.y,
          area.width,
          area.height,
          quality,
          features
        ])?;
    }
    transaction
      .prepare_cached("INSERT OR REPLACE INTO looked VALUES (?, ?, ?, ?)")?
      .execute(params![
        photo,
        version.modified_at,
        version.size as i64,
        u8::from(turns)
      ])?;
    Ok(transaction.commit()?)
  }

  /// Whether faces were looked for in this version of the photo, turned like this.
  fn has_looked(&self, photo: &Photo, version: Version, turns: Turns) -> Result<bool> {
    let mut statement = self
      .0
      .prepare_cached("SELECT 1 FROM looked WHERE path = ? AND modified_at = ? AND size = ? AND turns = ?")?;
    Ok(statement.exists(params![
      photo,
      version.modified_at,
      version.size as i64,
      u8::from(turns)
    ])?)
  }
}

/// Finds the faces in photos that weren't looked at yet, or have changed since. `turned` says how far to turn those
/// that aren't upright. Returns false if it was cancelled.
pub fn look(
  facts: &mut FactsDb,
  photos: &[PhotoPath],
  turned: &HashMap<PhotoPath, Turns>,
  workers: usize,
  cancel: &AtomicBool,
  progress: impl Fn(usize, usize),
) -> Result<bool> {
  let mut new = Vec::new();
  for photo in photos {
    let Ok(metadata) = std::fs::metadata(photo) else {
      continue;
    };
    let (version, turns) = (Version::of(&metadata), turned.get(photo).copied().unwrap_or_default());
    if !facts.has_looked(photo, version, turns)? && !is_in_icloud(&metadata) {
      new.push((photo, version, turns));
    }
  }
  if new.is_empty() {
    return Ok(true);
  }
  let model = Model::open()?;
  for (index, some) in new.chunks(BATCH).enumerate() {
    if cancel.load(Ordering::Relaxed) {
      return Ok(false);
    }
    let found = threads::read(some, workers, |(photo, _, turns)| {
      let faces = read(photo.as_ref(), *turns);
      // Otherwise it's tried again next time.
      (faces.is_some() || is_readable(photo.as_ref())).then(|| faces.unwrap_or_default())
    });
    for ((photo, version, turns), faces) in some.iter().zip(found) {
      let Some(faces) = faces else { continue };
      let mut kept = Vec::new();
      for (face, input) in faces {
        // Where it is in the file.
        let area = face.area.turned(Turns::Zero - *turns);
        kept.push((area, face.quality, model.features(input)?));
      }
      facts.set_faces(photo, *version, *turns, &kept)?;
    }
    progress(index * BATCH + some.len(), new.len());
  }
  Ok(true)
}

/// The face, turned and scaled to have everything in its place, as red, green and blue from 0 to 255: all of the reds
/// first, as the model takes them.
fn aligned(pixels: &RgbaImage, face: &Found) -> Vec<f32> {
  // How to get from the model's input to the picture: turned and scaled by (a, b), and moved.
  let (from, to) = (middle(&PLACES).unwrap(), middle(&face.points).unwrap());
  let (mut a, mut b, mut spread) = (0.0, 0.0, 0.0);
  for (place, point) in PLACES.iter().zip(&face.points) {
    let (px, py) = (place[0] - from[0], place[1] - from[1]);
    let (qx, qy) = (point[0] - to[0], point[1] - to[1]);
    a += px * qx + py * qy;
    b += px * qy - py * qx;
    spread += px * px + py * py;
  }
  let (a, b) = (a / spread, b / spread);
  // A big face has several pixels for each of the input's, which are averaged.
  let steps = ((a * a + b * b).sqrt().ceil() as usize).clamp(1, 8);
  let mut input = vec![0.0; 3 * SIDE * SIDE];
  for y in 0..SIDE {
    for x in 0..SIDE {
      let mut sums = [0.0f32; 3];
      for step in 0..steps * steps {
        let part = |step: usize| (step as f32 + 0.5) / steps as f32 - 0.5;
        let dx = x as f32 + part(step % steps) - from[0];
        let dy = y as f32 + part(step / steps) - from[1];
        let color = color_at(pixels, a * dx - b * dy + to[0], b * dx + a * dy + to[1]);
        sums.iter_mut().zip(color).for_each(|(sum, value)| *sum += value);
      }
      for (color, sum) in sums.into_iter().enumerate() {
        input[(color * SIDE + y) * SIDE + x] = sum / (steps * steps) as f32;
      }
    }
  }
  input
}

/// The red, green and blue between pixels, or black outside the picture.
fn color_at(pixels: &RgbaImage, x: f32, y: f32) -> [f32; 3] {
  let (left, top) = (x.floor(), y.floor());
  let mut color = [0.0; 3];
  for (dx, dy) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
    let (px, py) = (left + dx, top + dy);
    if px < 0.0 || py < 0.0 {
      continue;
    }
    let share = (1.0 - (x - px).abs()) * (1.0 - (y - py).abs());
    if let Some(pixel) = pixels.get_pixel_checked(px as u32, py as u32) {
      for (sum, value) in color.iter_mut().zip([pixel[2], pixel[1], pixel[0]]) {
        *sum += share * f32::from(value);
      }
    }
  }
  color
}

#[cfg(test)]
pub mod tests {
  use std::path::PathBuf;
  use std::time::Instant;

  use super::*;
  use crate::people::dot;

  /// The features of the face in the middle of each photo, whose name the photo has, and whether it's clear enough for
  /// the app. The face is picked first: if it's unclear, someone behind them isn't who the name is about.
  pub fn features(model: &Path, photos: &[PathBuf]) -> Vec<Option<(Features, bool)>> {
    let model = Model::load(model).unwrap();
    let inputs = threads::read(photos, 6, |photo| {
      let mut pixels = thumbs::pixels(photo, PIXELS)?;
      let faces = find(&mut pixels)?;
      let off = |face: &Found| {
        let [x, y] = face.area.middle();
        (x - 0.5).abs() + (y - 0.5).abs()
      };
      let face = faces.iter().min_by(|a, b| off(a).total_cmp(&off(b)))?;
      Some((aligned(&pixels, face), face.is_clear(pixels.width())))
    });
    let features = inputs.into_iter().map(|input| {
      let (input, is_clear) = input?;
      Some((model.features(input).unwrap(), is_clear))
    });
    features.collect()
  }

  /// How well the model tells people apart: `LFW=folder MODEL=file cargo test tells_people -- --ignored`, with "Labeled
  /// Faces in the Wild" and its pairs.txt in the folder.
  #[test]
  #[ignore = "needs the model and labeled faces"]
  fn tells_people_apart() {
    let folder = std::env::var("LFW").unwrap();
    let pairs = std::fs::read_to_string(format!("{folder}/pairs.txt")).unwrap();
    let (mut photos, mut same) = (Vec::new(), Vec::new());
    for line in pairs.lines().skip(1).take(3000) {
      let parts: Vec<&str> = line.split_whitespace().collect();
      let is_same = parts.len() == 3;
      let photo = |name: &str, number: &str| {
        let file = format!("{name}_{:04}.jpg", number.parse::<usize>().unwrap());
        PathBuf::from(format!("{folder}/lfw/{name}/{file}"))
      };
      photos.push(photo(parts[0], parts[1]));
      photos.push(photo(parts[if is_same { 0 } else { 2 }], parts[parts.len() - 1]));
      same.push(is_same);
    }
    let start = Instant::now();
    let features = features(Path::new(&std::env::var("MODEL").unwrap()), &photos);
    println!("{} photos, {:?}", photos.len(), start.elapsed());
    let right = |only_clear: bool| {
      let mut scores = Vec::new();
      for (pair, same) in features.chunks(2).zip(&same) {
        if let [Some((a, a_clear)), Some((b, b_clear))] = pair
          && (!only_clear || (*a_clear && *b_clear))
        {
          scores.push((dot(a, b), *same));
        }
      }
      scores.sort_by(|a, b| b.0.total_cmp(&a.0));
      // Everything from the best limit up is taken for the same.
      let mut right = scores.iter().filter(|score| !score.1).count();
      let mut best = (0, 0.0);
      for (score, same) in &scores {
        if *same {
          right += 1;
        } else {
          right -= 1;
        }
        best = if right > best.0 { (right, *score) } else { best };
      }
      let share = best.0 as f32 / scores.len() as f32;
      println!(
        "only clear ones: {only_clear}, {} pairs, {share:.4} right at {:.3}",
        scores.len(),
        best.1
      );
      share
    };
    assert!(right(false) > 0.99);
    assert!(right(true) > 0.99);
  }

  #[test]
  fn areas_turn_with_the_photo() {
    let area = Area {
      x: 0.1,
      y: 0.2,
      width: 0.3,
      height: 0.1,
    };
    let once = area.turned(Turns::Once);
    // What was near the top left is near the top right.
    assert!((once.x - 0.7).abs() < 1e-6 && (once.y - 0.1).abs() < 1e-6);
    assert_eq!((once.width, once.height), (0.1, 0.3));
    let back = once.turned(Turns::Thrice);
    assert!((back.x - area.x).abs() < 1e-6 && (back.y - area.y).abs() < 1e-6);
  }

  #[test]
  fn aligns_a_turned_and_scaled_face() {
    // The model's own places, twice as big and on their side, somewhere in the picture.
    let points = PLACES.map(|[x, y]| [300.0 - 2.0 * y, 40.0 + 2.0 * x]);
    let mut pixels = RgbaImage::from_pixel(400, 400, image::Rgba([10, 10, 10, 255]));
    for (index, [x, y]) in points.iter().enumerate() {
      for (dx, dy) in (0..49).map(|cell| (cell % 7, cell / 7)) {
        let level = 100 + 30 * index as u8;
        pixels.put_pixel(*x as u32 + dx - 3, *y as u32 + dy - 3, image::Rgba([0, 0, level, 255]));
      }
    }
    let face = Found {
      area: Area::default(),
      quality: 1.0,
      points,
    };
    let input = aligned(&pixels, &face);
    for (index, [x, y]) in PLACES.iter().enumerate() {
      let red = input[y.round() as usize * SIDE + x.round() as usize];
      assert!((red - (100.0 + 30.0 * index as f32)).abs() < 2.0, "{index}: {red}");
    }
  }

  #[test]
  fn faces_are_kept_until_the_photo_changes() {
    let directory = tempfile::tempdir().unwrap();
    let mut facts = FactsDb::open(&directory.path().join("facts.sqlite3")).unwrap();
    let photo = PhotoPath::from("/a/1.jpg");
    let version = Version {
      modified_at: 1,
      size: 2,
    };
    let area = Area {
      x: 0.5,
      y: 0.25,
      width: 0.125,
      height: 0.25,
    };
    let mut features = [0.0; FEATURES];
    features[3] = 1.0;
    assert!(!facts.has_looked(&photo, version, Turns::Zero).unwrap());
    facts
      .set_faces(
        &photo,
        version,
        Turns::Zero,
        &[(area, 0.5, features), (area, 0.75, features)],
      )
      .unwrap();
    assert!(facts.has_looked(&photo, version, Turns::Zero).unwrap());
    // It has to be looked at the way it's shown.
    assert!(!facts.has_looked(&photo, version, Turns::Once).unwrap());
    let faces = facts.faces().unwrap();
    assert_eq!(faces.len(), 2);
    assert_eq!((&faces[0].photo, faces[0].area, faces[0].quality), (&photo, area, 0.5));
    assert_eq!((faces[0].features, faces[0].group), (features, None));
    facts.group_faces(&[(faces[1].id, faces[0].id)]).unwrap();
    assert_eq!(facts.faces().unwrap()[1].group, Some(faces[0].id));

    // Those found again are others, as far as anyone knows.
    facts
      .set_faces(&photo, version, Turns::Once, &[(area, 0.5, features)])
      .unwrap();
    let again = facts.faces().unwrap();
    assert!(again.len() == 1 && again[0].id > faces[1].id);
    let change = crate::paths::Move {
      from: "/a".into(),
      to: "/b".into(),
    };
    facts.move_photos(&change).unwrap();
    let photo = PhotoPath::from("/b/1.jpg");
    assert_eq!(facts.faces().unwrap()[0].photo, photo);
    assert!(facts.has_looked(&photo, version, Turns::Once).unwrap());
    facts.keep_only("/b", &Default::default()).unwrap();
    assert!(facts.faces().unwrap().is_empty());
    assert!(!facts.has_looked(&photo, version, Turns::Once).unwrap());
  }

  #[test]
  fn a_portrait_is_a_square_around_the_face() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("a.png");
    // Red at the top left, where the face is.
    let picture = RgbaImage::from_fn(600, 400, |x, y| {
      image::Rgba(if x < 200 && y < 200 {
        [255, 0, 0, 255]
      } else {
        [0, 0, 255, 255]
      })
    });
    picture.save(&file).unwrap();
    let area = Area {
      x: 0.1,
      y: 0.15,
      width: 0.1,
      height: 0.15,
    };
    for turns in Turns::ALL {
      let portrait = portrait(&file, area, turns, 200).unwrap();
      assert_eq!(portrait.size(0).width, portrait.size(0).height);
      let pixels = portrait.as_bytes(0).unwrap().as_chunks::<4>().0;
      assert!(pixels.iter().all(|pixel| pixel[2] > 200 && pixel[0] < 50), "{turns:?}");
    }
  }
}
