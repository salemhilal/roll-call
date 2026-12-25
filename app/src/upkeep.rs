//! Keeps the index and what the filters know in step with the photos: drops those that are gone, and moves what's kept
//! about a folder along when it's somewhere else now.

use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::Path;

use anyhow::Result;
use rclip::db::Db;

use crate::engine;
use crate::facts::FactsDb;
use crate::folders::{Source, contains, is_ignored};
use crate::missing::is_missing;
use crate::photos_library::is_library;

/// How many of a folder's photos to look for in the place it may have moved to.
const LOOKED_FOR: usize = 200;

/// Whether the photo was removed, rather than out of reach.
fn is_gone(photo: &str) -> bool {
  let not_there = |error: std::io::Error| matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory);
  if !std::fs::symlink_metadata(photo).is_err_and(not_there) {
    return false;
  }
  // A link to a folder on an unplugged drive is still there, but leads nowhere.
  let nearest = Path::new(photo)
    .ancestors()
    .skip(1)
    .find(|folder| std::fs::symlink_metadata(folder).is_ok());
  nearest.is_some_and(|folder| folder.is_dir())
}

/// Drops the photos in `folder` that are gone, after it was indexed. `anchor` is the folder itself, or one around it
/// that has to be there to tell. Photos in the `elsewhere` folders, which are missing but may be found again, are kept.
pub fn drop_gone(db: &Db, facts: &mut FactsDb, folder: &str, anchor: &str, elsewhere: &[String]) -> Result<usize> {
  if folder != anchor {
    // Indexing doesn't reach a folder that's gone, so nothing has marked its photos.
    for photo in db.filepaths(folder)? {
      if is_gone(&photo) {
        db.mark_deleted(&photo)?;
      }
    }
    db.commit()?;
  }
  let mut gone = db.deleted_filepaths(folder)?;
  gone.retain(|photo| !elsewhere.iter().any(|other| contains(other, photo)) && !is_missing(photo_drive(photo)));
  gone.retain(|photo| is_gone(photo));
  // Last, because the drive may have been unplugged in the meantime.
  if is_missing(anchor) {
    return Ok(0);
  }
  for photo in &gone {
    db.forget(photo)?;
  }
  db.commit()?;
  let mut known: HashSet<String> = db.filepaths(folder)?.into_iter().collect();
  known.extend(db.deleted_filepaths(folder)?);
  facts.keep_only(folder, &known)?;
  Ok(gone.len())
}

/// Forgets the photos in none of these folders, nor in a folder inside them, other than those to keep. The indexer
/// mustn't be running.
pub fn forget_others(folders: &HashSet<String>, keep: &HashSet<String>) -> Result<()> {
  let mut facts = FactsDb::open(&engine::facts_file()?)?;
  forget(&engine::open_index()?, &mut facts, folders, keep)
}

fn forget(db: &Db, facts: &mut FactsDb, folders: &HashSet<String>, keep: &HashSet<String>) -> Result<()> {
  let is_known = |photo: &String| {
    if keep.contains(photo) {
      return true;
    }
    for folder in Path::new(photo).ancestors().skip(1) {
      if folder.to_str().is_some_and(|folder| folders.contains(folder)) {
        return true;
      }
      // What's in an Apple Photos library isn't in the folders around it.
      if is_library(folder) {
        return false;
      }
    }
    false
  };
  let mut photos = db.filepaths("/")?;
  photos.extend(db.deleted_filepaths("/")?);
  let (known, others): (HashSet<String>, HashSet<String>) = photos.into_iter().partition(is_known);
  for photo in &others {
    db.forget(photo)?;
  }
  db.commit()?;
  facts.keep_only("/", &known)?;
  if !others.is_empty() {
    db.compact();
    facts.compact();
  }
  Ok(())
}

/// Forgets the photos in these ignored folders, other than those to keep. The indexer mustn't be running.
pub fn forget_ignored(ignored: &[String], sources: &[Source], keep: &HashSet<String>) -> Result<()> {
  let mut facts = FactsDb::open(&engine::facts_file()?)?;
  forget_in(&engine::open_index()?, &mut facts, ignored, sources, keep)
}

fn forget_in(
  db: &Db,
  facts: &mut FactsDb,
  ignored: &[String],
  sources: &[Source],
  keep: &HashSet<String>,
) -> Result<()> {
  let mut has_forgotten = false;
  for folder in ignored {
    let mut photos = db.filepaths(folder)?;
    photos.extend(db.deleted_filepaths(folder)?);
    let is_known = |photo: &String| keep.contains(photo) || !is_ignored(photo, ignored, sources);
    let (known, others): (HashSet<String>, HashSet<String>) = photos.into_iter().partition(is_known);
    for photo in &others {
      db.forget(photo)?;
    }
    db.commit()?;
    facts.keep_only(folder, &known)?;
    has_forgotten |= !others.is_empty();
  }
  if has_forgotten {
    db.compact();
    facts.compact();
  }
  Ok(())
}

/// The drive a photo is on, or the top of the startup disk.
fn photo_drive(photo: &str) -> &str {
  let Some(rest) = photo.strip_prefix("/Volumes/") else {
    return "/";
  };
  let name = rest.find('/').unwrap_or(rest.len());
  &photo[..photo.len() - rest.len() + name]
}

/// Whether `to` looks like the place that the folder `from` moved to: it has some of its photos, or none are known.
pub fn is_same_folder(from: &str, to: &str) -> Result<bool> {
  let db = engine::open_index()?;
  let mut photos = db.filepaths(from)?;
  photos.extend(db.deleted_filepaths(from)?);
  Ok(has_some(&photos, from, to))
}

fn has_some(photos: &[String], from: &str, to: &str) -> bool {
  let some = photos.iter().step_by(photos.len().div_ceil(LOOKED_FOR).max(1));
  let mut moved = some.filter_map(|photo| moved(photo, from, to));
  photos.is_empty() || moved.any(|photo| Path::new(&photo).exists())
}

/// Moves what's kept about the photos in `from` to the same photos in `to`. The indexer mustn't be running.
pub fn move_folder(from: &str, to: &str) -> Result<()> {
  let db = engine::open_index()?;
  db.move_images(from, to)?;
  FactsDb::open(&engine::facts_file()?)?.move_photos(from, to)
}

/// Where the file or folder is after `from` became `to`, if that moved it.
pub fn moved(path: &str, from: &str, to: &str) -> Option<String> {
  if path == from {
    return Some(to.to_string());
  }
  let rest = path.strip_prefix(from.trim_end_matches('/'))?.strip_prefix('/')?;
  Some(format!("{}/{rest}", to.trim_end_matches('/')))
}

/// Changes the paths that moved, and leaves out any that are then there twice.
pub fn move_all(paths: &mut Vec<String>, from: &str, to: &str) {
  let mut seen = HashSet::new();
  for path in paths.iter_mut() {
    if let Some(moved) = moved(path, from, to) {
      *path = moved;
    }
  }
  paths.retain(|path| seen.insert(path.clone()));
}

#[cfg(test)]
mod tests {
  use rclip::db::{NewImage, VectorCacheReset};

  use super::*;
  use crate::facts::tests::picture;

  struct Kept {
    db: Db,
    facts: FactsDb,
    directory: tempfile::TempDir,
  }

  impl Kept {
    /// An index of these photos, which are there too.
    fn new(photos: &[&str]) -> Self {
      let directory = tempfile::tempdir().unwrap();
      let kept = Kept {
        db: Db::open(&directory.path().join("db.sqlite3"), VectorCacheReset::Forbid).unwrap(),
        facts: FactsDb::open(&directory.path().join("facts.sqlite3")).unwrap(),
        directory,
      };
      for photo in photos {
        let path = kept.path(photo);
        std::fs::create_dir_all(Path::new(&path).parent().unwrap()).unwrap();
        std::fs::write(&path, photo).unwrap();
        let image = NewImage {
          filepath: &path,
          modified_at: 1.0,
          size: 1,
          vector: &[1],
          hash: photo,
        };
        kept.db.upsert_image(&image).unwrap();
        kept.facts.put(&path, &picture(300, 200, 0.0)).unwrap();
      }
      kept.db.commit().unwrap();
      kept
    }

    fn path(&self, path: &str) -> String {
      self.directory.path().join(path).to_string_lossy().into_owned()
    }

    /// Everything known, live or marked, in both databases, which have to agree.
    fn known(&self) -> Vec<String> {
      let root = self.path("");
      let mut known = self.db.filepaths(&root).unwrap();
      known.extend(self.db.deleted_filepaths(&root).unwrap());
      known.sort();
      let mut facts = self.facts.photos(&root).unwrap();
      facts.sort();
      assert_eq!(known, facts);
      let short = |path: &String| path.strip_prefix(&root).unwrap().to_string();
      known.iter().map(short).collect()
    }

    fn drop_gone(&mut self, folder: &str, anchor: &str, elsewhere: &[String]) -> usize {
      let (folder, anchor) = (self.path(folder), self.path(anchor));
      drop_gone(&self.db, &mut self.facts, &folder, &anchor, elsewhere).unwrap()
    }
  }

  #[test]
  fn drops_only_photos_that_are_surely_gone() {
    let mut kept = Kept::new(&["a/gone.jpg", "a/here.jpg", "a/trip/moved.jpg", "a/x.jpg", "b/other.jpg"]);
    for photo in ["a/gone.jpg", "a/here.jpg", "a/trip/moved.jpg"] {
      kept.db.mark_deleted(&kept.path(photo)).unwrap();
    }
    kept.db.commit().unwrap();
    std::fs::remove_file(kept.path("a/gone.jpg")).unwrap();
    std::fs::remove_dir_all(kept.path("a/trip")).unwrap();
    // "a/trip" was added too, so it may be found again. "a/here.jpg" can't be read, but it's there.
    let elsewhere = [kept.path("a/trip")];
    assert_eq!(kept.drop_gone("a", "a", &elsewhere), 1);
    assert_eq!(
      kept.known(),
      ["a/here.jpg", "a/trip/moved.jpg", "a/x.jpg", "b/other.jpg"]
    );
    assert_eq!(kept.drop_gone("a", "a", &[]), 1);
    assert_eq!(kept.known(), ["a/here.jpg", "a/x.jpg", "b/other.jpg"]);
  }

  #[test]
  fn keeps_the_photos_of_a_missing_folder() {
    let mut kept = Kept::new(&["a/1.jpg", "a/in/2.jpg"]);
    for photo in ["a/1.jpg", "a/in/2.jpg"] {
      kept.db.mark_deleted(&kept.path(photo)).unwrap();
    }
    kept.db.commit().unwrap();
    std::fs::remove_dir_all(kept.path("a")).unwrap();
    assert_eq!(kept.drop_gone("a", "a", &[]), 0);
    assert_eq!(kept.known().len(), 2);
    // Only if a folder around it is there, as for one in a catalog, is it surely gone.
    assert_eq!(kept.drop_gone("a", "", &[]), 2);
    assert!(kept.known().is_empty());
  }

  #[test]
  fn a_link_that_leads_nowhere_isnt_gone() {
    let kept = Kept::new(&["a/1.jpg"]);
    std::os::unix::fs::symlink("/Volumes/Not There/photos", kept.path("a/link")).unwrap();
    assert!(!is_gone(&kept.path("a/link/2.jpg")));
    assert!(!is_gone(&kept.path("a/link")));
    assert!(!is_gone(&kept.path("a/1.jpg")));
    assert!(is_gone(&kept.path("a/2.jpg")));
    assert_eq!(photo_drive("/Volumes/My Drive/a/b.jpg"), "/Volumes/My Drive");
    assert_eq!(photo_drive("/Users/a/b.jpg"), "/");
  }

  #[test]
  fn what_is_kept_moves_with_the_folder() {
    let kept = Kept::new(&["ä/1.jpg", "ä/in/2.jpg", "ä2/3.jpg", "new/1.jpg"]);
    let (from, to) = (kept.path("ä"), kept.path("new"));
    kept.db.move_images(&from, &to).unwrap();
    kept.facts.move_photos(&from, &to).unwrap();
    assert_eq!(kept.known(), ["new/1.jpg", "new/in/2.jpg", "ä2/3.jpg"]);

    let photos = [kept.path("ä/1.jpg"), kept.path("ä/in/2.jpg")];
    assert!(has_some(&photos, &from, &to));
    assert!(!has_some(&photos, &from, &kept.path("ä2")));
    assert!(has_some(&[], &from, &kept.path("ä2")));
  }

  #[test]
  fn forgets_what_no_source_has() {
    let mut kept = Kept::new(&[
      "a/1.jpg",
      "a/in/2.jpg",
      "ab/3.jpg",
      "b/4.jpg",
      "b/5.jpg",
      "b/in/6.jpg",
      "a/x.photoslibrary/originals/7.jpg",
    ]);
    kept.db.mark_deleted(&kept.path("b/5.jpg")).unwrap();
    kept.db.commit().unwrap();
    let folders = HashSet::from([kept.path("a"), kept.path("b/in")]);
    let keep = HashSet::from([kept.path("b/4.jpg")]);
    forget(&kept.db, &mut kept.facts, &folders, &keep).unwrap();
    assert_eq!(kept.known(), ["a/1.jpg", "a/in/2.jpg", "b/4.jpg", "b/in/6.jpg"]);
  }

  #[test]
  fn forgets_ignored_folders_but_not_whats_kept_or_added_in_them() {
    let mut kept = Kept::new(&[
      "a/1.jpg",
      "a/in/2.jpg",
      "a/in/3.jpg",
      "a/in/own/4.jpg",
      "a/in 2/5.jpg",
      "a/in/6.jpg",
    ]);
    kept.db.mark_deleted(&kept.path("a/in/6.jpg")).unwrap();
    kept.db.commit().unwrap();
    let sources = ["a", "a/in/own"].map(|folder| Source::Folder(kept.path(folder)));
    let keep = HashSet::from([kept.path("a/in/3.jpg")]);
    let ignored = [kept.path("a/in")];
    forget_in(&kept.db, &mut kept.facts, &ignored, &sources, &keep).unwrap();
    assert_eq!(
      kept.known(),
      ["a/1.jpg", "a/in 2/5.jpg", "a/in/3.jpg", "a/in/own/4.jpg"]
    );
  }

  #[test]
  fn paths_move_once() {
    let mut paths: Vec<String> = ["/a", "/a/1", "/ab/1", "/b/1"].map(String::from).into();
    move_all(&mut paths, "/a", "/b");
    assert_eq!(paths, ["/b", "/b/1", "/ab/1"]);
    assert_eq!(
      moved("/Volumes/X/1", "/Volumes/X", "/Volumes/Y/").unwrap(),
      "/Volumes/Y/1"
    );
  }
}
