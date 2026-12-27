//! What the filters and groups need to know about each photo: its size, whether it's blank, its colors, and what it
//! looks like in miniature.
//! Working that out means reading the photo, so it's kept, in a database of the app's own.

use std::collections::HashSet;
use std::io::Read;
use std::os::macos::fs::MetadataExt;
use std::path::Path;

use anyhow::Result;
use rclip::db::dirpath_range;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::paths::{Move, Photo, PhotoPath};
use crate::turns::Turns;
use crate::{saliency, thumbs};

/// The miniature is this many cells wide and tall, whatever the photo's shape.
const CELLS: usize = 32;
/// The size photos are read at, in pixels. Cameras' smallest previews, which have black bars, are smaller than this.
const PIXELS: usize = 320;
/// A photo is black if all but 1 in 200 of its pixels are at most this bright in every color, out of 255. A night
/// photo with even a dim colored light is brighter.
const BLACK: u8 = 16;
/// A photo is white if every part of it is at least this bright in every color, but for its edges and a few specks.
/// Pictures of only a light table aren't quite white: the darkest color of real ones is at about 200.
const WHITE: u8 = 175;
/// How many cells around the edges don't count for that: a film holder may show there.
const EDGE: usize = 3;
/// Dust on it may show in this many cells, which differ this much from those around them.
const SPECKS: usize = 10;
const SPECK: f32 = 4.0;
/// Colors are counted in this many steps of lightness, and of the two scales of color in Lab.
const TONES: [usize; 3] = [4, 8, 8];
/// How far from gray the scales of color go.
const CHROMA: f32 = 48.0;
/// How alike two photos' miniatures are, at least, if they're the same picture: other sizes, formats and copies are at
/// 0.9999, but shots a moment apart can reach 0.9995. RAW conversions go down to 0.998, so photos named the same need
/// less. Measured on 1,700 real photos.
const SAME: f32 = 0.9996;
const SAME_IF_NAMED_THE_SAME: f32 = 0.998;

#[derive(Clone, Debug, PartialEq)]
pub struct Facts {
  /// Upright.
  pub width: u32,
  pub height: u32,
  /// How bright all but the brightest 1 in 200 pixels are, at most.
  brightest: u8,
  /// How bright all but a few cells are in every color, at least, leaving out the edges. 0 if there's anything on them:
  /// a pale drawing isn't a blank photo.
  darkest: u8,
  /// How bright each cell is, next to the photo's average.
  miniature: Vec<i8>,
  /// How much there is of each color, as square roots, so that a dot product compares them.
  colors: Vec<u8>,
  /// See `saliency::saliency`. Empty if that didn't work.
  saliency: Vec<u8>,
}

/// How much has to be known about a photo.
#[derive(Clone, Copy, PartialEq)]
pub enum Enough {
  /// What the first version kept: that doesn't tell whether a photo is white.
  Look,
  Colors,
  Everything,
}

/// When a file was last modified, in nanoseconds, and how large it is. Another version means that it has changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Version {
  pub modified_at: i64,
  pub size: u64,
}

impl Version {
  pub fn of(metadata: &std::fs::Metadata) -> Self {
    Version {
      modified_at: metadata.st_mtime() * 1_000_000_000 + metadata.st_mtime_nsec(),
      size: metadata.len(),
    }
  }

  /// Nothing if the file isn't there.
  pub fn at(photo: &Photo) -> Option<Self> {
    Some(Self::of(&std::fs::metadata(photo).ok()?))
  }
}

/// Whether reading the file would download it from iCloud.
pub fn is_in_icloud(metadata: &std::fs::Metadata) -> bool {
  /// From <sys/stat.h>, which the libc crate doesn't cover.
  const SF_DATALESS: u32 = 0x4000_0000;
  metadata.st_flags() & SF_DATALESS != 0
}

/// Whether what's in the file can be read now, without downloading it. If not, that nothing could be made of it says
/// nothing about the photo: its drive may have been unplugged, or it's for others to read.
pub fn is_readable(path: &Path) -> bool {
  let is_here = std::fs::metadata(path).is_ok_and(|metadata| !is_in_icloud(&metadata));
  is_here && std::fs::File::open(path).is_ok_and(|mut file| file.read(&mut [0]).is_ok())
}

/// Square cells, row by row from the top, turned.
fn turn_cells<T: Copy>(cells: &mut [T], side: usize, turns: Turns) {
  for _ in 0..turns.into() {
    let from = cells.to_vec();
    for (index, cell) in cells.iter_mut().enumerate() {
      let (x, y) = (index % side, index / side);
      *cell = from[(side - 1 - x) * side + y];
    }
  }
}

impl Facts {
  /// The facts of the photo as it looks when it's turned.
  pub fn turned(mut self, turns: Turns) -> Self {
    if turns.is_sideways() {
      (self.width, self.height) = (self.height, self.width);
    }
    turn_cells(&mut self.miniature, CELLS, turns);
    let maps = self.saliency.chunks(saliency::CELLS * saliency::CELLS);
    self.saliency = maps
      .flat_map(|map| {
        let mut map = map.to_vec();
        turn_cells(&mut map, saliency::CELLS, turns);
        map
      })
      .collect();
    self
  }

  /// Nothing if the photo can't be read, or if reading it would download it from iCloud.
  fn read(path: &Path) -> Option<Self> {
    if is_in_icloud(&std::fs::metadata(path).ok()?) {
      return None;
    }
    let (width, height) = thumbs::size(path)?;
    let mut pixels = thumbs::pixels(path, PIXELS)?;
    let mut facts = Self::of(width, height, &pixels);
    facts.look_at(&mut pixels);
    Some(facts)
  }

  fn look_at(&mut self, pixels: &mut image::RgbaImage) {
    let saliency = thumbs::image(pixels).and_then(|image| saliency::saliency(&image));
    self.saliency = saliency.unwrap_or_default();
  }

  /// All but the saliency.
  fn of(width: u32, height: u32, pixels: &image::RgbaImage) -> Self {
    let (w, h) = pixels.dimensions();
    let mut histogram = [0u32; 256];
    let mut cells = vec![([0.0f32; 3], 0.0f32); CELLS * CELLS];
    for (x, y, pixel) in pixels.enumerate_pixels() {
      let [blue, green, red, _] = pixel.0;
      histogram[blue.max(green).max(red) as usize] += 1;
      let cell = &mut cells[y as usize * CELLS / h as usize * CELLS + x as usize * CELLS / w as usize];
      for (sum, value) in cell.0.iter_mut().zip([red, green, blue]) {
        *sum += f32::from(value);
      }
      cell.1 += 1.0;
    }
    let mut left = w * h / 200;
    let mut brightest = 255u8;
    while brightest > 0 && histogram[brightest as usize] <= left {
      left -= histogram[brightest as usize];
      brightest -= 1;
    }
    let colors: Vec<[f32; 3]> = cells
      .into_iter()
      .map(|(sums, count)| sums.map(|sum| sum / count.max(1.0)))
      .collect();
    let cells: Vec<f32> = colors
      .iter()
      .map(|[red, green, blue]| 0.299 * red + 0.587 * green + 0.114 * blue)
      .collect();
    let mean = cells.iter().sum::<f32>() / cells.len() as f32;
    let most = cells.iter().map(|cell| (cell - mean).abs()).fold(0.0, f32::max);
    // Next to nothing is noise, which would look like a pattern once scaled up.
    let scale = if most < 1.0 { 0.0 } else { 127.0 / most };
    let miniature = cells.iter().map(|cell| ((cell - mean) * scale).round() as i8).collect();
    Facts {
      width,
      height,
      brightest,
      darkest: darkest(&colors),
      miniature,
      colors: count_colors(&colors),
      saliency: Vec::new(),
    }
  }

  /// Whether there's nothing on it: it's black, or white.
  pub fn is_blank(&self) -> bool {
    self.brightest <= BLACK || self.darkest >= WHITE
  }

  /// Its colors as features of length 1.
  pub fn colors(&self) -> Vec<f32> {
    let mut colors: Vec<f32> = self.colors.iter().map(|color| f32::from(*color)).collect();
    normalize(&mut colors);
    colors
  }

  /// Where its subjects are and how much space they take up, as features of length 1. Nothing if that isn't known.
  pub fn composition(&self) -> Option<Vec<f32>> {
    let mut both = Vec::new();
    // Each map counts as much as the other, however much stands out.
    for map in self.saliency.chunks(saliency::CELLS * saliency::CELLS) {
      let mut map: Vec<f32> = map.iter().map(|cell| f32::from(*cell)).collect();
      let mean = map.iter().sum::<f32>() / map.len() as f32;
      map.iter_mut().for_each(|cell| *cell -= mean);
      normalize(&mut map);
      both.extend(map);
    }
    normalize(&mut both).then_some(both)
  }

  pub fn aspect(&self) -> f32 {
    self.width as f32 / self.height as f32
  }

  fn pixels(&self) -> u64 {
    u64::from(self.width) * u64::from(self.height)
  }
}

/// See `Facts::darkest`.
fn darkest(cells: &[[f32; 3]]) -> u8 {
  let least = |x: usize, y: usize| cells[y * CELLS + x].into_iter().fold(255.0, f32::min);
  let inside = EDGE..CELLS - EDGE;
  let places = inside.clone().flat_map(|y| inside.clone().map(move |x| (x, y)));
  let is_even = |&(x, y): &(usize, usize)| {
    // Only among those inside, or the edges would count after all.
    let near = [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)];
    let near = near
      .into_iter()
      .filter(|(x, y)| inside.contains(x) && inside.contains(y));
    let (sum, count) = near.fold((0.0, 0.0), |(sum, count), (x, y)| (sum + least(x, y), count + 1.0));
    (least(x, y) - sum / count).abs() <= SPECK
  };
  let even: Vec<_> = places.clone().filter(is_even).collect();
  if places.count() - even.len() > SPECKS {
    return 0;
  }
  even.into_iter().map(|(x, y)| least(x, y)).fold(255.0, f32::min) as u8
}

/// Makes the features' length 1, unless it's 0.
fn normalize(features: &mut [f32]) -> bool {
  let length = features.iter().map(|feature| feature * feature).sum::<f32>().sqrt();
  if length > 0.0 {
    features.iter_mut().for_each(|feature| *feature /= length);
  }
  length > 0.0
}

/// Lightness from 0 to 100, and how far the color is from green to red and from blue to yellow.
fn lab(color: [f32; 3]) -> [f32; 3] {
  let [red, green, blue] = color.map(|value| {
    let value = value / 255.0;
    if value <= 0.04045 {
      value / 12.92
    } else {
      ((value + 0.055) / 1.055).powf(2.4)
    }
  });
  let curve = |value: f32| {
    if value > 0.008856 {
      value.cbrt()
    } else {
      7.787 * value + 16.0 / 116.0
    }
  };
  let x = curve((0.4124 * red + 0.3576 * green + 0.1805 * blue) / 0.9505);
  let y = curve(0.2126 * red + 0.7152 * green + 0.0722 * blue);
  let z = curve((0.0193 * red + 0.1192 * green + 0.9505 * blue) / 1.089);
  [116.0 * y - 16.0, 500.0 * (x - y), 200.0 * (y - z)]
}

/// How much there is of each color, with some of it counted as the colors next to it, so that a slight change of light
/// doesn't make all the difference.
fn count_colors(cells: &[[f32; 3]]) -> Vec<u8> {
  let mut counts = vec![0.0f32; TONES.iter().product()];
  // How far apart the neighbors on each scale are.
  let strides = [TONES[1] * TONES[2], TONES[2], 1];
  for cell in cells {
    let [lightness, a, b] = lab(*cell);
    let chroma = |value: f32| (value + CHROMA) / (2.0 * CHROMA);
    let scales = [lightness / 100.0, chroma(a), chroma(b)];
    let steps = scales.iter().zip(TONES).zip(strides);
    let index: usize = steps
      .map(|((value, tones), stride)| ((value * tones as f32).max(0.0) as usize).min(tones - 1) * stride)
      .sum();
    counts[index] += 1.0;
  }
  for (tones, stride) in TONES.into_iter().zip(strides) {
    let from = counts.clone();
    for (index, count) in counts.iter_mut().enumerate() {
      let step = index / stride % tones;
      let before = if step > 0 { from[index - stride] } else { 0.0 };
      let after = if step + 1 < tones { from[index + stride] } else { 0.0 };
      *count = 0.5 * from[index] + 0.25 * (before + after);
    }
  }
  let most = counts.iter().copied().fold(f32::MIN_POSITIVE, f32::max).sqrt();
  counts
    .iter()
    .map(|count| (count.sqrt() / most * 255.0).round() as u8)
    .collect()
}

/// A photo's miniature, scaled for comparing.
struct Look {
  cells: Vec<f32>,
  aspect: f32,
  pixels: u64,
  name: String,
}

impl Look {
  fn new(photo: &Photo, facts: &Facts) -> Self {
    let length = facts
      .miniature
      .iter()
      .map(|cell| f32::from(*cell).powi(2))
      .sum::<f32>()
      .sqrt()
      .max(1.0);
    Look {
      cells: facts.miniature.iter().map(|cell| f32::from(*cell) / length).collect(),
      aspect: facts.aspect(),
      pixels: facts.pixels(),
      name: AsRef::<Path>::as_ref(photo)
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase(),
    }
  }

  fn is_same_picture(&self, other: &Look) -> bool {
    if (self.aspect / other.aspect - 1.0).abs() > 0.03 {
      return false;
    }
    let alike = self.cells.iter().zip(&other.cells).map(|(a, b)| a * b).sum::<f32>();
    alike
      >= if self.name == other.name {
        SAME_IF_NAMED_THE_SAME
      } else {
        SAME
      }
  }
}

/// Picks results, best first, leaving out what the filters hide.
pub struct Picker {
  pub hide_blank: bool,
  pub hide_duplicates: bool,
  pub photos: Vec<PhotoPath>,
  looks: Vec<Option<Look>>,
}

impl Picker {
  pub fn new(hide_blank: bool, hide_duplicates: bool) -> Self {
    Picker {
      hide_blank,
      hide_duplicates,
      photos: Vec::new(),
      looks: Vec::new(),
    }
  }

  /// Photos nothing is known about are never hidden. Of the same picture, the one with the most pixels is kept, in the
  /// place of the first.
  pub fn add(&mut self, photo: PhotoPath, facts: Option<&Facts>) {
    if self.hide_blank && facts.is_some_and(Facts::is_blank) {
      return;
    }
    let look = facts
      .filter(|_| self.hide_duplicates)
      .map(|facts| Look::new(&photo, facts));
    if let Some(look) = &look
      && let Some(index) = self
        .looks
        .iter()
        .position(|other| other.as_ref().is_some_and(|other| other.is_same_picture(look)))
    {
      if self.looks[index]
        .as_ref()
        .is_some_and(|other| look.pixels > other.pixels)
      {
        self.photos[index] = photo;
        self.looks[index] = Some(Look {
          cells: look.cells.clone(),
          name: look.name.clone(),
          ..*look
        });
      }
      return;
    }
    self.photos.push(photo);
    self.looks.push(look);
  }
}

pub struct FactsDb(pub(crate) Connection);

impl FactsDb {
  pub fn open(file: &Path) -> Result<Self> {
    let connection = Connection::open(file)?;
    connection.busy_timeout(std::time::Duration::from_secs(10))?;
    connection.pragma_update(None, "journal_mode", "WAL")?;
    let facts = FactsDb(connection);
    facts.make_table("photos")?;
    // What `upright` finds out. `looks` is empty for photos that it needn't look at.
    facts.0.execute_batch(
      "CREATE TABLE IF NOT EXISTS rotations (
        path TEXT PRIMARY KEY, modified_at INTEGER NOT NULL, size INTEGER NOT NULL,
        tag INTEGER NOT NULL, looks BLOB NOT NULL, turns INTEGER
      )",
    )?;
    facts.widen()?;
    facts.shrink()?;
    Ok(facts)
  }

  fn make_table(&self, name: &str) -> Result<()> {
    // A width of 0 is for a file that isn't a photo, or a damaged one.
    Ok(self.0.execute_batch(&format!(
      "CREATE TABLE IF NOT EXISTS {name} (
        path TEXT PRIMARY KEY, modified_at INTEGER NOT NULL, size INTEGER NOT NULL,
        width INTEGER NOT NULL, height INTEGER NOT NULL, brightest INTEGER NOT NULL, miniature BLOB NOT NULL,
        darkest INTEGER, colors BLOB, saliency BLOB
      )"
    ))?)
  }

  /// Adds what wasn't kept at first. Photos without it are read again when it's needed.
  fn widen(&self) -> Result<()> {
    // In the order `make_table` has them.
    for (column, kind) in [("darkest", "INTEGER"), ("colors", "BLOB"), ("saliency", "BLOB")] {
      let is_missing = || -> Result<bool> {
        let columns = "SELECT count(*) FROM pragma_table_info('photos') WHERE name = ?";
        Ok(self.0.query_row(columns, [column], |row| row.get::<_, i64>(0))? == 0)
      };
      if is_missing()? {
        let transaction = Transaction::new_unchecked(&self.0, TransactionBehavior::Immediate)?;
        // The indexer may have done it in the meantime.
        if is_missing()? {
          transaction.execute_batch(&format!("ALTER TABLE photos ADD COLUMN {column} {kind}"))?;
        }
        transaction.commit()?;
      }
    }
    Ok(())
  }

  /// Rebuilds the table as it was made at first, WITHOUT ROWID, where each photo took up over 4 KB for its 1 KB.
  fn shrink(&self) -> Result<()> {
    let is_old = || -> Result<bool> {
      let sql: String = self
        .0
        .query_row("SELECT sql FROM sqlite_master WHERE name = 'photos'", [], |row| {
          row.get(0)
        })?;
      Ok(sql.contains("WITHOUT ROWID"))
    };
    if !is_old()? {
      return Ok(());
    }
    let transaction = Transaction::new_unchecked(&self.0, TransactionBehavior::Immediate)?;
    // The indexer may have done it in the meantime.
    if is_old()? {
      self.make_table("smaller")?;
      transaction.execute_batch(
        "INSERT INTO smaller SELECT * FROM photos; DROP TABLE photos; ALTER TABLE smaller RENAME TO photos;",
      )?;
    }
    transaction.commit()?;
    // If something else is using it, the space is used again for other photos instead.
    let _ = self.0.execute_batch("VACUUM");
    Ok(())
  }

  /// The photos in the folder that something is kept about.
  pub fn photos(&self, folder: &str) -> Result<Vec<PhotoPath>> {
    let (start, end) = dirpath_range(folder);
    let mut statement = self
      .0
      .prepare_cached("SELECT path FROM photos WHERE path >= ?1 AND path < ?2 UNION SELECT path FROM rotations WHERE path >= ?1 AND path < ?2")?;
    let photos = statement.query_map([start, end], |row| row.get(0))?;
    Ok(photos.collect::<rusqlite::Result<_>>()?)
  }

  /// Forgets the folder's photos other than these.
  pub fn keep_only(&mut self, folder: &str, photos: &HashSet<PhotoPath>) -> Result<()> {
    let mut others = self.photos(folder)?;
    others.retain(|photo| !photos.contains(photo));
    if others.is_empty() {
      return Ok(());
    }
    let transaction = self.0.transaction()?;
    for photo in others {
      for table in ["photos", "rotations"] {
        transaction
          .prepare_cached(&format!("DELETE FROM {table} WHERE path = ?"))?
          .execute([&photo])?;
      }
    }
    Ok(transaction.commit()?)
  }

  /// Returns the space of forgotten photos, unless something else is using it.
  pub fn compact(&self) {
    let _ = self.0.execute_batch("VACUUM");
  }

  /// Changes the paths of a source's photos to where they are now.
  pub fn move_photos(&self, change: &Move) -> Result<()> {
    let (start, end) = dirpath_range(change.from.as_str());
    let (to, _) = dirpath_range(change.to.as_str());
    for table in ["photos", "rotations"] {
      self.0.execute(
        &format!(
          "UPDATE OR REPLACE {table} SET path = ?3 || substr(path, length(?1) + 1) WHERE path >= ?1 AND path < ?2"
        ),
        [&start, &end, &to],
      )?;
    }
    Ok(())
  }

  #[cfg(test)]
  pub fn put(&self, photo: &Photo, facts: &Facts) -> Result<()> {
    let miniature: Vec<u8> = facts.miniature.iter().map(|cell| *cell as u8).collect();
    self.0.execute(
      "INSERT INTO photos (path, modified_at, size, width, height, brightest, miniature) VALUES (?, 1, 1, ?, ?, ?, ?)",
      params![photo, facts.width, facts.height, facts.brightest, miniature],
    )?;
    Ok(())
  }

  /// What's kept about the photo, unless it has changed since. The inner option is empty if it can't be read.
  /// Earlier versions kept less, which may not be enough.
  fn get(&self, photo: &Photo, version: Version, enough: Enough) -> Result<Option<Option<Facts>>> {
    let mut statement = self.0.prepare_cached(
      "SELECT width, height, brightest, miniature, darkest, colors, saliency FROM photos
        WHERE path = ? AND modified_at = ? AND size = ? AND (width = 0 OR ? OR colors IS NOT NULL) AND (width = 0 OR ? OR saliency IS NOT NULL)",
    )?;
    let facts = statement
      .query_row(
        params![
          photo,
          version.modified_at,
          version.size as i64,
          enough == Enough::Look,
          enough != Enough::Everything
        ],
        |row| {
          Ok(Facts {
            width: row.get(0)?,
            height: row.get(1)?,
            brightest: row.get(2)?,
            miniature: row.get::<_, Vec<u8>>(3)?.into_iter().map(|cell| cell as i8).collect(),
            darkest: row.get::<_, Option<u8>>(4)?.unwrap_or(0),
            colors: row.get::<_, Option<Vec<u8>>>(5)?.unwrap_or_default(),
            saliency: row.get::<_, Option<Vec<u8>>>(6)?.unwrap_or_default(),
          })
        },
      )
      .optional()?;
    Ok(facts.map(|facts| (facts.width > 0).then_some(facts)))
  }

  /// The facts of each photo, reading those that aren't kept yet on this many threads. Those kept have to
  /// be `enough`.
  pub fn facts(&mut self, photos: &[PhotoPath], threads: usize, enough: Enough) -> Result<Vec<Option<Facts>>> {
    let mut found = vec![None; photos.len()];
    let mut missing = Vec::new();
    for (index, photo) in photos.iter().enumerate() {
      let Some(version) = Version::at(photo) else { continue };
      match self.get(photo, version, enough)? {
        Some(facts) => found[index] = facts,
        None => missing.push((index, photo, version)),
      }
    }
    if missing.is_empty() {
      return Ok(found);
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let read = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
      for _ in 0..threads.min(missing.len()) {
        scope.spawn(|| {
          while let Some(photo) = missing.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
            let facts = Facts::read(photo.1.as_ref());
            // It's tried again next time.
            if facts.is_none() && !is_readable(photo.1.as_ref()) {
              continue;
            }
            read
              .lock()
              .unwrap_or_else(|poisoned| poisoned.into_inner())
              .push((photo, facts));
          }
        });
      }
    });
    let transaction = self.0.transaction()?;
    for ((index, photo, version), facts) in read.into_inner().unwrap_or_else(|p| p.into_inner()) {
      let (width, height, brightest, miniature, darkest, colors, saliency) = match &facts {
        Some(facts) => (
          facts.width,
          facts.height,
          facts.brightest,
          facts.miniature.iter().map(|cell| *cell as u8).collect(),
          facts.darkest,
          facts.colors.clone(),
          facts.saliency.clone(),
        ),
        None => (0, 0, 0, Vec::new(), 0, Vec::new(), Vec::new()),
      };
      transaction
        .prepare_cached("INSERT OR REPLACE INTO photos VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)")?
        .execute(params![
          photo,
          version.modified_at,
          version.size as i64,
          width,
          height,
          brightest,
          miniature,
          darkest,
          colors,
          saliency
        ])?;
      found[*index] = facts;
    }
    transaction.commit()?;
    Ok(found)
  }
}

#[cfg(test)]
pub mod tests {
  use super::*;

  #[test]
  fn facts_turn_with_the_photo() {
    let mut cells = vec![1, 2, 3, 4];
    turn_cells(&mut cells, 2, Turns::Once);
    assert_eq!(cells, [3, 1, 4, 2]);
    let facts = picture(300, 200, 0.0);
    let once = facts.clone().turned(Turns::Once);
    assert_eq!((once.width, once.height), (200, 300));
    assert_ne!(once.miniature, facts.miniature);
    assert_eq!(once.turned(Turns::Thrice), facts);
  }

  /// A picture of waves, which `shift` moves along.
  pub fn picture(width: u32, height: u32, shift: f32) -> Facts {
    let image = image::RgbaImage::from_fn(320, 320 * height / width, |x, y| {
      let (x, y) = (x as f32 / 320.0, y as f32 * width as f32 / 320.0 / height as f32);
      let bright = 128.0 + 90.0 * ((x * 9.0 + shift).sin() * (y * 7.0).cos());
      image::Rgba([bright as u8, bright as u8, bright as u8, 255])
    });
    Facts::of(width, height, &image)
  }

  fn plain(color: [u8; 4], dots: u32) -> Facts {
    let dot = image::Rgba([255, 255, 255, 255]);
    Facts::of(
      300,
      200,
      &image::RgbaImage::from_fn(
        300,
        200,
        |x, y| if y == 0 && x < dots { dot } else { image::Rgba(color) },
      ),
    )
  }

  #[test]
  fn rebuilds_the_wasteful_table_without_losing_anything() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("facts.sqlite3");
    let old = Connection::open(&file).unwrap();
    old
      .execute_batch(
        "CREATE TABLE photos (
          path TEXT PRIMARY KEY, modified_at INTEGER NOT NULL, size INTEGER NOT NULL,
          width INTEGER NOT NULL, height INTEGER NOT NULL, brightest INTEGER NOT NULL, miniature BLOB NOT NULL
        ) WITHOUT ROWID",
      )
      .unwrap();
    let old = FactsDb(old);
    let waves = picture(300, 200, 0.0);
    for photo in 0..500 {
      old.put(Photo::new(&format!("/a/{photo}.jpg")), &waves).unwrap();
    }
    drop(old);
    let before = std::fs::metadata(&file).unwrap().len();
    let version = Version {
      modified_at: 1,
      size: 1,
    };
    for _ in 0..2 {
      let db = FactsDb::open(&file).unwrap();
      assert_eq!(db.photos("/a").unwrap().len(), 500);
      // It has to be read again for what wasn't kept then.
      assert_eq!(db.get(Photo::new("/a/7.jpg"), version, Enough::Colors).unwrap(), None);
      let kept = db
        .get(Photo::new("/a/7.jpg"), version, Enough::Look)
        .unwrap()
        .unwrap()
        .unwrap();
      assert_eq!((&kept.miniature, kept.is_blank()), (&waves.miniature, false));
    }
    assert!(std::fs::metadata(&file).unwrap().len() < before / 2);
  }

  #[test]
  fn black_and_white_photos_are_blank_but_not_gray_or_colored_ones() {
    assert!(plain([3, 3, 3, 255], 0).is_blank());
    assert!(plain([3, 3, 3, 255], 250).is_blank());
    assert!(!plain([40, 0, 0, 255], 0).is_blank());
    assert!(!plain([120, 120, 120, 255], 0).is_blank());
    assert!(plain([255, 255, 255, 255], 0).is_blank());
    // Light tables, which are a little pink or blue. The first number is blue.
    assert!(plain([213, 205, 214, 255], 0).is_blank());
    assert!(plain([255, 233, 199, 255], 0).is_blank());
    // A blue sky.
    assert!(!plain([228, 185, 144, 255], 0).is_blank());
  }

  #[test]
  fn white_photos_may_have_dark_edges_but_nothing_inside() {
    let light_table = |dark: &dyn Fn(u32, u32) -> bool| {
      let image = image::RgbaImage::from_fn(320, 320, |x, y| {
        let value = if dark(x, y) { 20 } else { 230 };
        image::Rgba([value, value, value, 255])
      });
      Facts::of(320, 320, &image)
    };
    assert!(light_table(&|x, _| x < 15).is_blank());
    assert!(light_table(&|x, y| x == 100 && y % 100 == 0).is_blank());
    let lines = image::RgbaImage::from_fn(320, 320, |x, y| {
      let value = if (x + y) % 80 < 4 { 215 } else { 250 };
      image::Rgba([value, value, value, 255])
    });
    assert!(!Facts::of(320, 320, &lines).is_blank());
    // Something as small as a bird in the sky.
    assert!(!light_table(&|x, y| (100..125).contains(&x) && (100..125).contains(&y)).is_blank());
  }

  /// Prints which of the photos listed in the file `RCLIP_MAC_LIST` are blank.
  #[test]
  #[ignore = "measures"]
  fn blank() {
    let list = std::fs::read_to_string(std::env::var("RCLIP_MAC_LIST").unwrap()).unwrap();
    for photo in list.lines() {
      let facts = Facts::read(Path::new(photo));
      let facts = facts.map(|facts| (facts.is_blank(), facts.brightest, facts.darkest));
      println!("{facts:?} {photo}");
    }
  }

  #[test]
  fn colors_are_compared_wherever_they_are() {
    let halves = |left: [u8; 4], right: [u8; 4]| {
      let image = image::RgbaImage::from_fn(320, 320, |x, _| image::Rgba(if x < 160 { left } else { right }));
      Facts::of(320, 320, &image).colors()
    };
    let alike = |a: &[f32], b: &[f32]| crate::order::dot(a, b);
    let (red, green, gray) = ([30, 30, 200, 255], [40, 160, 40, 255], [128, 128, 128, 255]);
    let photo = halves(red, gray);
    assert!(alike(&photo, &halves(gray, red)) > 0.999);
    assert!(alike(&photo, &halves(green, gray)) < 0.7);
    assert!(alike(&halves(red, red), &halves(green, green)) < 0.2);
  }

  #[test]
  fn compositions_are_compared_by_where_the_subject_is() {
    // A bright ball on a dark ground.
    let ball = |x: f32, radius: f32, color: [f32; 3]| {
      let mut image = image::RgbaImage::from_fn(320, 320, |px, py| {
        let far = ((px as f32 - x).powi(2) + (py as f32 - 160.0).powi(2)).sqrt();
        let light = if far < radius { 1.0 - far / radius * 0.5 } else { 0.1 };
        let [blue, green, red] = color.map(|value| (value * light) as u8);
        image::Rgba([blue, green, red, 255])
      });
      let mut facts = Facts::of(320, 320, &image);
      assert_eq!(facts.composition(), None);
      facts.look_at(&mut image);
      facts.composition().unwrap()
    };
    let photo = ball(80.0, 40.0, [60.0, 120.0, 250.0]);
    let like = |other: Vec<f32>| crate::order::dot(&photo, &other);
    let (same, elsewhere) = (
      like(ball(80.0, 40.0, [200.0, 200.0, 90.0])),
      like(ball(240.0, 40.0, [60.0, 120.0, 250.0])),
    );
    assert!(same > 0.8 && elsewhere < 0.3, "{same} {elsewhere}");
  }

  #[test]
  fn keeps_the_largest_of_the_same_picture_in_the_first_ones_place() {
    let mut picker = Picker::new(true, true);
    for (photo, facts) in [
      ("small.jpg", Some(picture(1500, 1000, 0.0))),
      ("moment later.jpg", Some(picture(6000, 4000, 0.15))),
      ("black.jpg", Some(plain([0, 0, 0, 255], 0))),
      ("unknown.jpg", None),
      ("large.jpg", Some(picture(6000, 4000, 0.0))),
      ("same size.jpg", Some(picture(6000, 4000, 0.0))),
      ("square.jpg", Some(picture(4000, 4000, 0.0))),
      ("white.jpg", Some(plain([255, 255, 255, 255], 0))),
      ("gray.jpg", Some(plain([99, 99, 99, 255], 0))),
    ] {
      picker.add(photo.into(), facts.as_ref());
    }
    let kept = ["large.jpg", "moment later.jpg", "unknown.jpg", "square.jpg", "gray.jpg"];
    assert_eq!(picker.photos, kept);
    let mut picker = Picker::new(false, false);
    picker.add("black.jpg".into(), Some(&plain([0, 0, 0, 255], 0)));
    picker.add("black 2.jpg".into(), Some(&plain([0, 0, 0, 255], 0)));
    assert_eq!(picker.photos.len(), 2);
  }

  #[test]
  fn reads_a_photo_once_until_it_changes() {
    let directory = tempfile::tempdir().unwrap();
    let photo = directory.path().join("a.txt");
    std::fs::write(&photo, "not a photo").unwrap();
    let photos = [photo.to_str().unwrap(), "/gone.jpg"].map(PhotoPath::from);
    let mut db = FactsDb::open(&directory.path().join("facts.sqlite3")).unwrap();
    assert_eq!(db.facts(&photos, 2, Enough::Everything).unwrap(), [None, None]);
    let rows = |db: &FactsDb| {
      db.0.query_row("SELECT count(*), max(size) FROM photos", [], |row| {
        Ok((row.get(0)?, row.get(1)?))
      })
    };
    assert_eq!(rows(&db).unwrap(), (1, 11));
    std::fs::write(&photo, "still not").unwrap();
    db.facts(&photos, 2, Enough::Everything).unwrap();
    assert_eq!(rows(&db).unwrap(), (1, 9));
  }

  #[test]
  fn tries_a_photo_again_that_couldnt_be_opened() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().unwrap();
    let photo = directory.path().join("a.png");
    image::RgbaImage::new(40, 20).save(&photo).unwrap();
    let mut db = FactsDb::open(&directory.path().join("facts.sqlite3")).unwrap();
    let mut is_known = |mode| {
      std::fs::set_permissions(&photo, PermissionsExt::from_mode(mode)).unwrap();
      let photos = [PhotoPath::from(photo.to_str().unwrap())];
      db.facts(&photos, 1, Enough::Look).unwrap()[0].is_some()
    };
    // That changes neither its size nor when it was modified.
    assert_eq!([is_known(0), is_known(0o644)], [false, true]);
  }
}
