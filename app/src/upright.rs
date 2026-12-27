//! Which way up photos are that don't say so, as scans don't: the model looks at each of them turned all four ways, and
//! a scorer tells which of those looks upright. The scorer learns from the photos someone turns.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use anyhow::Result;
use image::imageops;
use rclip::imaging::RgbImage;
use rclip::imaging::preprocess::preprocess_into;
use rclip::model::{IndexEncoder, VECTOR_SIZE};
use rclip::vector::{self, ENCODED_LEN};
use rusqlite::params;

use crate::engine::Engine;
use crate::facts::{FactsDb, Version, is_readable};
use crate::paths::{Photo, PhotoPath};
use crate::thumbs;
use crate::turns::Turns;

/// The scorer to begin with: how much each of the model's features says that a photo is upright. `trains` made it from
/// photos of cameras, which know which way up they are.
const SCORER: &[u8; VECTOR_SIZE * 4] = include_bytes!("upright.bin");
/// Photos are turned if the scorer is this sure. That's right for over 99 of 100 scans, and settles 9 of 10.
const SURE: f32 = 0.8;
/// How much turning a photo the wrong way counts against turning others the right way.
const WRONG: i64 = 5;
/// How strongly the scorer is held to what it was at first while it learns.
const HOLD: f32 = 0.1;
/// How many photos of a folder it takes to tell which way its photos lie, about.
const DOUBT: f32 = 2.0;
/// The size photos are read at, in pixels on the longest side. The model sees 256 by 256.
const PIXELS: usize = 640;
/// Photos read at once. Each takes 3 MB, for the model's input.
const BATCH: usize = 16;

type Features = [f32; VECTOR_SIZE];
/// What a photo looks like turned each way, in the order of `Turns::ALL`.
type Looks = [Features; 4];

/// What a file says about which way up it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tag {
  /// Nothing. Scanners write that everything is upright, which doesn't mean anything either.
  None,
  /// A camera wrote it.
  Camera,
  /// Someone turned a scan.
  Scan,
}

impl Tag {
  pub fn new(orientation: Option<u32>, is_from_camera: bool) -> Self {
    match orientation {
      Some(1..=8) if is_from_camera => Tag::Camera,
      Some(2..=8) => Tag::Scan,
      _ => Tag::None,
    }
  }
}

/// What's kept about a photo.
struct Kept {
  tag: Tag,
  /// As `vector::encode` stores them. Empty if a camera knows, or the photo can't be read.
  looks: Vec<u8>,
  /// What makes it upright, once that's settled.
  turns: Option<Turns>,
}

impl Kept {
  fn looks(&self) -> Option<Box<Looks>> {
    let mut looks = Box::new([[0.0; VECTOR_SIZE]; 4]);
    for (turns, look) in Turns::ALL.into_iter().zip(looks.iter_mut()) {
      for (feature, value) in look.iter_mut().zip(vector::decode(self.look(turns)?)) {
        *feature = value as f32;
      }
    }
    Some(looks)
  }

  fn look(&self, turns: Turns) -> Option<&[u8]> {
    self
      .looks
      .as_chunks::<ENCODED_LEN>()
      .0
      .get(turns as usize)
      .map(|look| look.as_slice())
  }
}

impl FactsDb {
  fn kept(&self) -> Result<HashMap<PhotoPath, Kept>> {
    let mut statement = self.0.prepare("SELECT path, tag, looks, turns FROM rotations")?;
    let kept = statement.query_map([], |row| {
      let kept = Kept {
        tag: match row.get(1)? {
          0 => Tag::None,
          1 => Tag::Camera,
          _ => Tag::Scan,
        },
        looks: row.get(2)?,
        turns: row.get::<_, Option<u8>>(3)?.map(Turns::from),
      };
      Ok((row.get(0)?, kept))
    })?;
    Ok(kept.collect::<rusqlite::Result<_>>()?)
  }

  /// The photos that aren't shown as they are, going by the scorer, and how far to turn them.
  pub fn turns(&self) -> Result<HashMap<PhotoPath, Turns>> {
    let mut statement = self.0.prepare("SELECT path, turns FROM rotations WHERE turns > 0")?;
    let turns = statement.query_map([], |row| Ok((row.get(0)?, Turns::from(row.get::<_, u8>(1)?))))?;
    Ok(turns.collect::<rusqlite::Result<_>>()?)
  }
}

/// A photo that nothing is known about yet, or that has changed since.
struct New<'a> {
  photo: &'a PhotoPath,
  version: Version,
  is_turned: bool,
}

/// Finds out which way up the photos are that don't say so, and has searches know them that way. `turned` has the
/// photos that someone turned, which counts more than anything else. Returns false if it was cancelled.
pub fn find(
  engine: &Engine,
  facts: &mut FactsDb,
  photos: &[PhotoPath],
  turned: &HashMap<PhotoPath, Turns>,
  workers: usize,
  cancel: &AtomicBool,
  progress: impl Fn(usize, usize),
) -> Result<bool> {
  let new = missing(facts, photos, turned)?;
  let mut encoder = None;
  for (index, some) in new.chunks(BATCH).enumerate() {
    if cancel.load(Ordering::Relaxed) {
      return Ok(false);
    }
    look_at(engine, &mut encoder, facts, some, workers)?;
    progress((index * BATCH + some.len()).min(new.len()), new.len());
  }
  let mut kept = facts.kept()?;
  settle(facts, &mut kept, turned)?;
  tell_index(engine, &kept, photos, turned)?;
  Ok(true)
}

fn missing<'a>(facts: &FactsDb, photos: &'a [PhotoPath], turned: &HashMap<PhotoPath, Turns>) -> Result<Vec<New<'a>>> {
  let mut is_kept = facts.0.prepare(
    "SELECT 1 FROM rotations WHERE path = ? AND modified_at = ? AND size = ? AND (NOT ? OR length(looks) > 0)",
  )?;
  let mut new = Vec::new();
  for photo in photos {
    let Ok(metadata) = std::fs::metadata(photo) else {
      continue;
    };
    let photo = New {
      photo,
      version: Version::of(&metadata),
      is_turned: turned.contains_key(photo),
    };
    if !is_kept.exists(params![
      photo.photo,
      photo.version.modified_at,
      photo.version.size as i64,
      photo.is_turned
    ])?
      && !crate::facts::is_in_icloud(&metadata)
    {
      new.push(photo);
    }
  }
  Ok(new)
}

fn look_at(
  engine: &Engine,
  encoder: &mut Option<IndexEncoder>,
  facts: &mut FactsDb,
  photos: &[New],
  workers: usize,
) -> Result<()> {
  let next = AtomicUsize::new(0);
  let read = Mutex::new(Vec::new());
  std::thread::scope(|scope| {
    for _ in 0..workers.clamp(1, photos.len().max(1)) {
      scope.spawn(|| {
        while let Some(new) = photos.get(next.fetch_add(1, Ordering::Relaxed)) {
          let tag = thumbs::tag(new.photo.as_ref());
          // What a camera says only has to be looked at if someone disagrees.
          let is_wanted = tag != Tag::Camera || new.is_turned;
          let input = is_wanted.then(|| input(new.photo.as_ref())).flatten();
          // It's tried again next time.
          if is_wanted && input.is_none() && !is_readable(new.photo.as_ref()) {
            continue;
          }
          let mut read = read.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
          read.push((new, tag, input));
        }
      });
    }
  });
  let mut rows = Vec::new();
  for (new, tag, input) in read.into_inner().unwrap_or_else(|poisoned| poisoned.into_inner()) {
    let looks = match input {
      Some(input) => {
        let encoder = match encoder {
          Some(encoder) => encoder,
          None => encoder.insert(engine.model.index_encoder()?),
        };
        let looks = encoder.encode(&input)?;
        looks
          .as_chunks::<VECTOR_SIZE>()
          .0
          .iter()
          .flat_map(|look| vector::encode(look))
          .collect()
      }
      None => Vec::new(),
    };
    rows.push((new, tag, looks));
  }
  let transaction = facts.0.transaction()?;
  for (new, tag, looks) in rows {
    // What was settled stays that way, unless the photo has changed.
    transaction
      .prepare_cached(
        "INSERT INTO rotations VALUES (?1, ?2, ?3, ?4, ?5, NULL) ON CONFLICT(path) DO UPDATE SET
          turns = iif(modified_at = ?2 AND size = ?3, turns, NULL), modified_at = ?2, size = ?3, tag = ?4, looks = ?5",
      )?
      .execute(params![
        new.photo,
        new.version.modified_at,
        new.version.size as i64,
        tag as u8,
        looks
      ])?;
  }
  Ok(transaction.commit()?)
}

/// The model's input for the photo turned all four ways.
fn input(photo: &Path) -> Option<Vec<f32>> {
  let pixels = thumbs::pixels(photo, PIXELS)?;
  let (width, height) = pixels.dimensions();
  let colors = pixels.pixels().flat_map(|pixel| [pixel[2], pixel[1], pixel[0]]);
  let mut pixels = image::RgbImage::from_raw(width, height, colors.collect())?;
  let mut input = Vec::new();
  for _ in 0..4 {
    let image = RgbImage {
      width: pixels.width(),
      height: pixels.height(),
      pixels: pixels.into_raw(),
    };
    preprocess_into(&image, &mut input);
    pixels = imageops::rotate90(&image::RgbImage::from_raw(image.width, image.height, image.pixels)?);
  }
  Some(input)
}

/// How likely each of the four ways is the one that's upright.
fn chances(scorer: &Features, looks: &Looks) -> [f32; 4] {
  let scores = looks
    .each_ref()
    .map(|look| look.iter().zip(scorer).map(|(a, b)| a * b).sum::<f32>());
  let most = scores.iter().copied().fold(f32::MIN, f32::max);
  let chances = scores.map(|score| (score - most).exp());
  let sum: f32 = chances.iter().sum();
  chances.map(|chance| chance / sum)
}

fn sure(chances: [f32; 4]) -> Option<Turns> {
  let mut chances = Turns::ALL.into_iter().zip(chances);
  chances.find_map(|(turns, chance)| (chance > SURE).then_some(turns))
}

/// The scorer after learning from these photos and the turns that make them upright.
fn learn(first: &Features, examples: &[(Box<Looks>, Turns)], hold: f32, steps: i32, rate: f32) -> Features {
  // Adam, on the whole of them.
  const FORGET: [f32; 2] = [0.9, 0.999];
  let mut scorer = *first;
  let (mut slope, mut spread) = ([0.0f32; VECTOR_SIZE], [0.0f32; VECTOR_SIZE]);
  for step in 1..=steps {
    let mut gradient = [0.0f32; VECTOR_SIZE];
    for (looks, turns) in examples {
      let chances = chances(&scorer, looks);
      for (way, look) in looks.iter().enumerate() {
        let off = chances[way] - f32::from(way == *turns as usize);
        for (sum, feature) in gradient.iter_mut().zip(look) {
          *sum += off * feature;
        }
      }
    }
    for index in 0..VECTOR_SIZE {
      let gradient = gradient[index] + hold * (scorer[index] - first[index]);
      slope[index] = FORGET[0] * slope[index] + (1.0 - FORGET[0]) * gradient;
      spread[index] = FORGET[1] * spread[index] + (1.0 - FORGET[1]) * gradient * gradient;
      let slope = slope[index] / (1.0 - FORGET[0].powi(step));
      let spread = spread[index] / (1.0 - FORGET[1].powi(step));
      scorer[index] -= rate * slope / (spread.sqrt() + 1e-8);
    }
  }
  scorer
}

/// How well the scorer does on photos that are known to be upright after these turns.
fn grade(scorer: &Features, known: &[(Box<Looks>, Turns)]) -> i64 {
  let grade = |(looks, turns): &(Box<Looks>, Turns)| match sure(chances(scorer, looks)) {
    Some(found) if found == *turns => 1,
    Some(_) => -WRONG,
    None => 0,
  };
  known.iter().map(grade).sum()
}

fn first_scorer() -> Features {
  let mut scorer = [0.0; VECTOR_SIZE];
  for (weight, bytes) in scorer.iter_mut().zip(SCORER.as_chunks::<4>().0) {
    *weight = f32::from_le_bytes(*bytes);
  }
  scorer
}

/// The scorer that has learned from what someone turned, unless it does worse on the photos whose rotation is known.
fn scorer(kept: &HashMap<PhotoPath, Kept>, turned: &HashMap<PhotoPath, Turns>) -> Features {
  let first = first_scorer();
  // In the same order every time, as the sums depend on it.
  let mut photos: Vec<_> = kept.iter().collect();
  photos.sort_unstable_by_key(|(photo, _)| *photo);
  let (mut examples, mut known) = (Vec::new(), Vec::new());
  for (photo, kept) in photos {
    let turned = turned.get(photo);
    if turned.is_none() && kept.tag != Tag::Scan {
      continue;
    }
    if let Some(looks) = kept.looks() {
      match turned {
        Some(turns) => examples.push((looks, *turns)),
        // Shown the way its tag says.
        None => known.push((looks, Turns::Zero)),
      }
    }
  }
  if examples.is_empty() {
    return first;
  }
  let learned = learn(&first, &examples, HOLD, 300, 0.05);
  known.extend(examples);
  if grade(&learned, &known) >= grade(&first, &known) {
    learned
  } else {
    first
  }
}

/// Photos on their side mostly lie the same way as others in their folder, because a roll's frames all do. `left` and
/// `right` are how many of those are upright after 1 and 3 quarter turns.
fn lean(mut chances: [f32; 4], left: usize, right: usize) -> [f32; 4] {
  let share = (left as f32 + DOUBT / 2.0) / ((left + right) as f32 + DOUBT);
  let on_side = chances[1] + chances[3];
  let (once, thrice) = (chances[1] * share, chances[3] * (1.0 - share));
  if once + thrice > 0.0 {
    chances[1] = on_side * once / (once + thrice);
    chances[3] = on_side * thrice / (once + thrice);
  }
  chances
}

/// The folder of the photo, or itself in an Apple Photos library, whose folders say nothing.
fn folder(photo: &Photo) -> &str {
  if crate::photos_library::id(photo).is_some() {
    return photo.as_str();
  }
  photo.as_str().rsplit_once('/').map_or("", |(folder, _)| folder)
}

/// Settles which way up photos are, for those where that's clear by now. What was settled before stays.
fn settle(facts: &mut FactsDb, kept: &mut HashMap<PhotoPath, Kept>, turned: &HashMap<PhotoPath, Turns>) -> Result<()> {
  let scorer = scorer(kept, turned);
  let mut open = Vec::new();
  let mut sides: HashMap<String, [usize; 4]> = HashMap::new();
  for (photo, kept) in kept.iter().filter(|(_, kept)| kept.tag == Tag::None) {
    let mut turns = turned.get(photo).copied().or(kept.turns);
    if turns.is_none()
      && let Some(looks) = kept.looks()
    {
      let chances = chances(&scorer, &looks);
      turns = sure(chances);
      open.push((photo.clone(), chances));
    }
    if let Some(turns) = turns {
      sides.entry(folder(photo).to_string()).or_default()[turns as usize] += 1;
    }
  }
  let transaction = facts.0.transaction()?;
  for (photo, chances) in open {
    let [_, left, _, right] = sides.get(folder(&photo)).copied().unwrap_or_default();
    let found = sure(chances).or_else(|| sure(lean(chances, left, right)));
    if let Some(turns) = found {
      transaction
        .prepare_cached("UPDATE rotations SET turns = ? WHERE path = ?")?
        .execute(params![turns as u8, photo])?;
      if let Some(kept) = kept.get_mut(&photo) {
        kept.turns = Some(turns);
      }
    }
  }
  Ok(transaction.commit()?)
}

/// Has the index know the photos the way they're shown.
fn tell_index(
  engine: &Engine,
  kept: &HashMap<PhotoPath, Kept>,
  photos: &[PhotoPath],
  turned: &HashMap<PhotoPath, Turns>,
) -> Result<()> {
  for photo in photos {
    let Some(kept) = kept.get(photo).filter(|kept| !kept.looks.is_empty()) else {
      continue;
    };
    let turns = turned.get(photo).copied().or(kept.turns).unwrap_or_default();
    let (Some(old), Some(new)) = (engine.db.vector(photo.as_str())?, kept.look(turns)) else {
      continue;
    };
    // The indexer's own is as good for a photo that's shown as it is.
    let mut ways = Turns::ALL[1..].iter();
    let is_turned = ways.any(|turns| kept.look(*turns) == Some(&old));
    if old != new && (turns != Turns::Zero || is_turned) {
      engine.db.set_vector(photo.as_str(), new)?;
    }
  }
  engine.db.commit()
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Photos in a space where feature `turns` of a look says that it's upright.
  fn looks(turns: Turns, strength: f32) -> Box<Looks> {
    let mut looks = Box::new([[0.0; VECTOR_SIZE]; 4]);
    looks[turns as usize][0] = strength;
    looks
  }

  fn kept(looks: &Looks, tag: Tag) -> Kept {
    Kept {
      tag,
      looks: looks.iter().flat_map(|look| vector::encode(look)).collect(),
      turns: None,
    }
  }

  #[test]
  fn only_tags_that_mean_something_count() {
    assert_eq!(Tag::new(Some(1), true), Tag::Camera);
    assert_eq!(Tag::new(Some(8), true), Tag::Camera);
    // Scanners write 1, whatever is on the film.
    assert_eq!(Tag::new(Some(1), false), Tag::None);
    assert_eq!(Tag::new(Some(6), false), Tag::Scan);
    assert_eq!(Tag::new(None, true), Tag::None);
    assert_eq!(Tag::new(Some(0), false), Tag::None);
  }

  #[test]
  fn learns_what_it_didnt_know() {
    let examples = Turns::ALL.map(|turns| (looks(turns, 1.0), turns));
    let first = [0.0; VECTOR_SIZE];
    assert_eq!(grade(&first, &examples), 0);
    let learned = learn(&first, &examples, 0.01, 300, 0.05);
    assert_eq!(grade(&learned, &examples), 4);
  }

  #[test]
  fn others_in_the_folder_tell_which_side_is_up() {
    let unsure = [0.1, 0.45, 0.0, 0.45];
    assert_eq!(sure(lean(unsure, 0, 0)), None);
    assert_eq!(sure(lean(unsure, 20, 0)), Some(Turns::Once));
    assert_eq!(sure(lean(unsure, 0, 20)), Some(Turns::Thrice));
    // But not whether it's on its side at all.
    assert_eq!(lean([0.7, 0.2, 0.0, 0.1], 0, 20)[0], 0.7);
  }

  #[test]
  fn settles_once_and_not_what_someone_turned() {
    let directory = tempfile::tempdir().unwrap();
    let mut facts = FactsDb::open(&directory.path().join("facts.sqlite3")).unwrap();
    // As upright as the scorer can tell.
    let mut sideways = Box::new([[0.0; VECTOR_SIZE]; 4]);
    let scorer = first_scorer();
    let length = scorer.iter().map(|weight| weight * weight).sum::<f32>().sqrt();
    sideways[1] = scorer.map(|weight| weight / length);
    let mut all = HashMap::new();
    for (photo, tag) in [("/a/1", Tag::None), ("/a/2", Tag::None), ("/a/3", Tag::Scan)] {
      facts
        .0
        .execute(
          "INSERT INTO rotations VALUES (?, 1, 1, ?, x'', NULL)",
          params![photo, tag as u8],
        )
        .unwrap();
      all.insert(PhotoPath::from(photo), kept(&sideways, tag));
    }
    let turned = HashMap::from([("/a/2".into(), Turns::Zero)]);
    settle(&mut facts, &mut all, &turned).unwrap();
    let found = HashMap::from([("/a/1".into(), Turns::Once)]);
    assert_eq!(facts.turns().unwrap(), found);
    // Even if it would be another way by now.
    all.get_mut(Photo::new("/a/1")).unwrap().looks = kept(&looks(Turns::Thrice, 1.0), Tag::None).looks;
    settle(&mut facts, &mut all, &turned).unwrap();
    assert_eq!(facts.turns().unwrap(), found);
    // It goes with the photo.
    let change = crate::paths::Move {
      from: "/a".into(),
      to: "/b".into(),
    };
    facts.move_photos(&change).unwrap();
    assert_eq!(facts.turns().unwrap(), HashMap::from([("/b/1".into(), Turns::Once)]));
    facts.keep_only("/b", &Default::default()).unwrap();
    assert!(facts.turns().unwrap().is_empty());
  }

  /// Makes `upright.bin` from photos that are upright, and says how the scorer does on others. `RCLIP_MAC_DATADIR` is
  /// a folder with the models, not the app's own, and with the lists `cameras.txt`, `scans.txt` (upright by their tags) and `turned.txt` (as "turns, tab, path").
  #[test]
  #[ignore = "measures"]
  fn trains() {
    let folder = std::path::PathBuf::from(std::env::var("RCLIP_MAC_DATADIR").unwrap());
    let mut facts = FactsDb::open(&folder.join("facts.sqlite3")).unwrap();
    let lists = ["cameras.txt", "scans.txt", "turned.txt"].map(|name| std::fs::read_to_string(folder.join(name)));
    let lists: Vec<String> = lists.into_iter().map(Result::unwrap).collect();
    let photos = lists.iter().flat_map(|list| list.lines());
    let photos: Vec<PhotoPath> = photos.map(|line| line.rsplit('\t').next().unwrap().into()).collect();
    // As if all were turned, so as to look at cameras' too.
    let turned = photos.iter().map(|photo| (photo.clone(), Turns::Zero)).collect();
    let engine = Engine::open().unwrap();
    let mut encoder = None;
    for some in missing(&facts, &photos, &turned).unwrap().chunks(BATCH) {
      look_at(&engine, &mut encoder, &mut facts, some, 8).unwrap();
    }
    let kept = facts.kept().unwrap();
    let list = |name: &str| -> Vec<(String, Box<Looks>, Turns)> {
      let list = std::fs::read_to_string(folder.join(name)).unwrap();
      let photos = list.lines().map(|line| line.split_once('\t').unwrap_or(("0", line)));
      photos
        .filter_map(|(turns, photo)| {
          let turns: u8 = turns.parse().unwrap();
          Some((photo.to_string(), kept.get(Photo::new(photo))?.looks()?, turns.into()))
        })
        .collect()
    };
    let known = |list: Vec<(String, Box<Looks>, Turns)>| -> Vec<_> {
      list.into_iter().map(|(_, looks, turns)| (looks, turns)).collect()
    };
    let report = |name: &str, scorer: &Features, photos: &[(Box<Looks>, Turns)]| {
      let found: Vec<_> = photos
        .iter()
        .map(|(looks, turns)| (sure(chances(scorer, looks)), *turns))
        .collect();
      let count =
        |is: &dyn Fn(Option<Turns>, Turns) -> bool| found.iter().filter(|(found, turns)| is(*found, *turns)).count();
      println!(
        "{name}: {} photos, {} right, {} wrong",
        found.len(),
        count(&|found, turns| found == Some(turns)),
        count(&|found, turns| found.is_some_and(|found| found != turns))
      );
    };
    let cameras = known(list("cameras.txt"));
    let hold = 1e-4 * cameras.len() as f32;
    let first = learn(&[0.0; VECTOR_SIZE], &cameras, hold, 600, 0.24);
    let scans = list("scans.txt");
    let turned = known(list("turned.txt"));
    report("cameras", &first, &cameras);
    report("turned", &first, &turned);
    let mut folders: Vec<_> = scans.iter().map(|(photo, ..)| folder_of(photo)).collect();
    folders.dedup();
    let (some, others): (Vec<_>, Vec<_>) = scans
      .into_iter()
      .partition(|(photo, ..)| folders.iter().position(|folder| *folder == folder_of(photo)).unwrap() % 2 == 0);
    let (some, others) = (known(some), known(others));
    report("scans, one half", &first, &some);
    report("scans, the other half", &first, &others);
    let start = std::time::Instant::now();
    let learned = learn(&first, &some, HOLD, 300, 0.05);
    println!("learned from {} in {:?}", some.len(), start.elapsed());
    report("the other half after learning from the first", &learned, &others);
    report(
      "the other half after learning from turned",
      &learn(&first, &turned, HOLD, 300, 0.05),
      &others,
    );
    let bytes: Vec<u8> = first.iter().flat_map(|weight| weight.to_le_bytes()).collect();
    std::fs::write(folder.join("upright.bin"), bytes).unwrap();
  }

  /// Prints which of the photos listed in the file `RCLIP_MAC_LIST` would be turned, and how far. `RCLIP_MAC_DATADIR`
  /// is a folder with the models, not the app's own.
  #[test]
  #[ignore = "measures"]
  fn would_turn() {
    let folder = std::path::PathBuf::from(std::env::var("RCLIP_MAC_DATADIR").unwrap());
    let list = std::fs::read_to_string(std::env::var("RCLIP_MAC_LIST").unwrap()).unwrap();
    let photos: Vec<PhotoPath> = list.lines().map(PhotoPath::from).collect();
    let mut facts = FactsDb::open(&folder.join("facts.sqlite3")).unwrap();
    let engine = Engine::open().unwrap();
    let cancel = AtomicBool::new(false);
    find(&engine, &mut facts, &photos, &HashMap::new(), 8, &cancel, |_, _| {}).unwrap();
    let kept = facts.kept().unwrap();
    let kept: Vec<_> = photos
      .iter()
      .filter_map(|photo| Some((photo, kept.get(photo)?)))
      .collect();
    let count = |is: &dyn Fn(&Kept) -> bool| kept.iter().filter(|(_, kept)| is(kept)).count();
    println!(
      "{} photos, {} with no word on it, {} of them unsure",
      kept.len(),
      count(&|kept| kept.tag == Tag::None),
      count(&|kept| kept.tag == Tag::None && kept.turns.is_none())
    );
    for (photo, kept) in &kept {
      if let Some(turns) = kept.turns.filter(|turns| *turns != Turns::Zero) {
        println!("{}\t{photo}", turns as u8);
      }
    }
  }

  fn folder_of(photo: &str) -> String {
    folder(Photo::new(photo)).to_string()
  }
}
