//! What the filters need to know about each photo: its size, whether it's black, and what it looks like in miniature.
//! Working that out means reading the photo, so it's kept, in a database of the app's own.

use std::collections::HashSet;
use std::os::macos::fs::MetadataExt;
use std::path::Path;

use anyhow::Result;
use rclip::db::dirpath_range;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::thumbs;

/// The miniature is this many cells wide and tall, whatever the photo's shape.
const CELLS: usize = 32;
/// The size photos are read at, in pixels. Cameras' smallest previews, which have black bars, are smaller than this.
const PIXELS: usize = 320;
/// A photo is black if all but 1 in 200 of its pixels are at most this bright in every color, out of 255. A night
/// photo with even a dim colored light is brighter.
const BLACK: u8 = 16;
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
  /// How bright each cell is, next to the photo's average.
  miniature: Vec<i8>,
}

impl Facts {
  /// Nothing if the photo can't be read, or if reading it would download it from iCloud.
  fn read(path: &Path) -> Option<Self> {
    /// From <sys/stat.h>, which the libc crate doesn't cover.
    const SF_DATALESS: u32 = 0x4000_0000;
    if std::fs::metadata(path).ok()?.st_flags() & SF_DATALESS != 0 {
      return None;
    }
    let (width, height) = thumbs::size(path)?;
    Some(Self::of(width, height, &thumbs::pixels(path, PIXELS)?))
  }

  fn of(width: u32, height: u32, pixels: &image::RgbaImage) -> Self {
    let (w, h) = pixels.dimensions();
    let mut histogram = [0u32; 256];
    let mut cells = vec![(0.0f32, 0.0f32); CELLS * CELLS];
    for (x, y, pixel) in pixels.enumerate_pixels() {
      let [blue, green, red, _] = pixel.0;
      histogram[blue.max(green).max(red) as usize] += 1;
      let cell = &mut cells[y as usize * CELLS / h as usize * CELLS + x as usize * CELLS / w as usize];
      cell.0 += 0.114 * f32::from(blue) + 0.587 * f32::from(green) + 0.299 * f32::from(red);
      cell.1 += 1.0;
    }
    let mut left = w * h / 200;
    let mut brightest = 255u8;
    while brightest > 0 && histogram[brightest as usize] <= left {
      left -= histogram[brightest as usize];
      brightest -= 1;
    }
    let cells: Vec<f32> = cells.into_iter().map(|(sum, count)| sum / count.max(1.0)).collect();
    let mean = cells.iter().sum::<f32>() / cells.len() as f32;
    let most = cells.iter().map(|cell| (cell - mean).abs()).fold(0.0, f32::max);
    // Next to nothing is noise, which would look like a pattern once scaled up.
    let scale = if most < 1.0 { 0.0 } else { 127.0 / most };
    let miniature = cells.iter().map(|cell| ((cell - mean) * scale).round() as i8).collect();
    Facts {
      width,
      height,
      brightest,
      miniature,
    }
  }

  pub fn is_black(&self) -> bool {
    self.brightest <= BLACK
  }

  pub fn aspect(&self) -> f32 {
    self.width as f32 / self.height as f32
  }

  fn pixels(&self) -> u64 {
    u64::from(self.width) * u64::from(self.height)
  }
}

/// A photo's miniature, scaled for comparing.
struct Look {
  cells: Vec<f32>,
  aspect: f32,
  pixels: u64,
  name: String,
}

impl Look {
  fn new(photo: &str, facts: &Facts) -> Self {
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
      name: Path::new(photo)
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
  pub hide_black: bool,
  pub hide_duplicates: bool,
  pub photos: Vec<String>,
  looks: Vec<Option<Look>>,
}

impl Picker {
  pub fn new(hide_black: bool, hide_duplicates: bool) -> Self {
    Picker {
      hide_black,
      hide_duplicates,
      photos: Vec::new(),
      looks: Vec::new(),
    }
  }

  /// Photos nothing is known about are never hidden. Of the same picture, the one with the most pixels is kept, in the
  /// place of the first.
  pub fn add(&mut self, photo: String, facts: Option<&Facts>) {
    if self.hide_black && facts.is_some_and(Facts::is_black) {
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

pub struct FactsDb(Connection);

impl FactsDb {
  pub fn open(file: &Path) -> Result<Self> {
    let connection = Connection::open(file)?;
    connection.busy_timeout(std::time::Duration::from_secs(10))?;
    connection.pragma_update(None, "journal_mode", "WAL")?;
    let facts = FactsDb(connection);
    facts.make_table("photos")?;
    facts.shrink()?;
    Ok(facts)
  }

  fn make_table(&self, name: &str) -> Result<()> {
    // A width of 0 is for a photo that can't be read.
    Ok(self.0.execute_batch(&format!(
      "CREATE TABLE IF NOT EXISTS {name} (
        path TEXT PRIMARY KEY, modified_at INTEGER NOT NULL, size INTEGER NOT NULL,
        width INTEGER NOT NULL, height INTEGER NOT NULL, brightest INTEGER NOT NULL, miniature BLOB NOT NULL
      )"
    ))?)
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
  pub fn photos(&self, folder: &str) -> Result<Vec<String>> {
    let (start, end) = dirpath_range(folder);
    let mut statement = self
      .0
      .prepare_cached("SELECT path FROM photos WHERE path >= ? AND path < ?")?;
    let photos = statement.query_map([start, end], |row| row.get(0))?;
    Ok(photos.collect::<rusqlite::Result<_>>()?)
  }

  /// Forgets the folder's photos other than these.
  pub fn keep_only(&mut self, folder: &str, photos: &HashSet<String>) -> Result<()> {
    let mut others = self.photos(folder)?;
    others.retain(|photo| !photos.contains(photo));
    if others.is_empty() {
      return Ok(());
    }
    let transaction = self.0.transaction()?;
    for photo in others {
      transaction
        .prepare_cached("DELETE FROM photos WHERE path = ?")?
        .execute([photo])?;
    }
    Ok(transaction.commit()?)
  }

  /// Returns the space of forgotten photos, unless something else is using it.
  pub fn compact(&self) {
    let _ = self.0.execute_batch("VACUUM");
  }

  /// Changes the paths of the photos in `from` to the same ones in `to`.
  pub fn move_photos(&self, from: &str, to: &str) -> Result<()> {
    let ((start, end), (to, _)) = (dirpath_range(from), dirpath_range(to));
    self.0.execute(
      "UPDATE OR REPLACE photos SET path = ?3 || substr(path, length(?1) + 1) WHERE path >= ?1 AND path < ?2",
      [start, end, to],
    )?;
    Ok(())
  }

  #[cfg(test)]
  pub fn put(&self, photo: &str, facts: &Facts) -> Result<()> {
    let miniature: Vec<u8> = facts.miniature.iter().map(|cell| *cell as u8).collect();
    self.0.execute(
      "INSERT INTO photos VALUES (?, 1, 1, ?, ?, ?, ?)",
      params![photo, facts.width, facts.height, facts.brightest, miniature],
    )?;
    Ok(())
  }

  /// What's kept about the photo, unless it has changed since. The inner option is empty if it can't be read.
  fn get(&self, photo: &str, modified_at: i64, size: u64) -> Result<Option<Option<Facts>>> {
    let mut statement = self.0.prepare_cached(
      "SELECT width, height, brightest, miniature FROM photos WHERE path = ? AND modified_at = ? AND size = ?",
    )?;
    let facts = statement
      .query_row(params![photo, modified_at, size as i64], |row| {
        Ok(Facts {
          width: row.get(0)?,
          height: row.get(1)?,
          brightest: row.get(2)?,
          miniature: row.get::<_, Vec<u8>>(3)?.into_iter().map(|cell| cell as i8).collect(),
        })
      })
      .optional()?;
    Ok(facts.map(|facts| (facts.width > 0).then_some(facts)))
  }

  /// The facts of each photo, reading those that aren't kept yet on this many threads.
  pub fn facts(&mut self, photos: &[String], threads: usize) -> Result<Vec<Option<Facts>>> {
    let mut found = vec![None; photos.len()];
    let mut missing = Vec::new();
    for (index, photo) in photos.iter().enumerate() {
      let Ok(metadata) = std::fs::metadata(photo) else {
        continue;
      };
      let modified_at = metadata.st_mtime() * 1_000_000_000 + metadata.st_mtime_nsec();
      match self.get(photo, modified_at, metadata.len())? {
        Some(facts) => found[index] = facts,
        None => missing.push((index, photo, modified_at, metadata.len())),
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
            let facts = Facts::read(Path::new(photo.1));
            read
              .lock()
              .unwrap_or_else(|poisoned| poisoned.into_inner())
              .push((photo, facts));
          }
        });
      }
    });
    let transaction = self.0.transaction()?;
    for ((index, photo, modified_at, size), facts) in read.into_inner().unwrap_or_else(|p| p.into_inner()) {
      let (width, height, brightest, miniature) = match &facts {
        Some(facts) => (
          facts.width,
          facts.height,
          facts.brightest,
          facts.miniature.iter().map(|cell| *cell as u8).collect(),
        ),
        None => (0, 0, 0, Vec::new()),
      };
      transaction
        .prepare_cached("INSERT OR REPLACE INTO photos VALUES (?, ?, ?, ?, ?, ?, ?)")?
        .execute(params![
          photo,
          modified_at,
          *size as i64,
          width,
          height,
          brightest,
          miniature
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
      old.put(&format!("/a/{photo}.jpg"), &waves).unwrap();
    }
    drop(old);
    let before = std::fs::metadata(&file).unwrap().len();
    for _ in 0..2 {
      let db = FactsDb::open(&file).unwrap();
      assert_eq!(db.photos("/a").unwrap().len(), 500);
      assert_eq!(db.get("/a/7.jpg", 1, 1).unwrap(), Some(Some(waves.clone())));
    }
    assert!(std::fs::metadata(&file).unwrap().len() < before / 2);
  }

  #[test]
  fn black_photos_may_have_specks_but_no_color() {
    assert!(plain([3, 3, 3, 255], 0).is_black());
    assert!(plain([3, 3, 3, 255], 250).is_black());
    assert!(!plain([40, 0, 0, 255], 0).is_black());
    assert!(!plain([255, 255, 255, 255], 0).is_black());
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
    let kept = [
      "large.jpg",
      "moment later.jpg",
      "unknown.jpg",
      "square.jpg",
      "white.jpg",
      "gray.jpg",
    ];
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
    let photos = [photo.to_string_lossy().into_owned(), "/gone.jpg".to_string()];
    let mut db = FactsDb::open(&directory.path().join("facts.sqlite3")).unwrap();
    assert_eq!(db.facts(&photos, 2).unwrap(), [None, None]);
    let rows = |db: &FactsDb| {
      db.0.query_row("SELECT count(*), max(size) FROM photos", [], |row| {
        Ok((row.get(0)?, row.get(1)?))
      })
    };
    assert_eq!(rows(&db).unwrap(), (1, 11));
    std::fs::write(&photo, "still not").unwrap();
    db.facts(&photos, 2).unwrap();
    assert_eq!(rows(&db).unwrap(), (1, 9));
  }
}
