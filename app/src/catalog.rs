//! The photos that another app keeps track of: a Lightroom Classic catalog, or an Apple Photos library, which
//! `photos_library` reads.
//!
//! Reading which photos a Lightroom Classic catalog holds. The catalog itself is never opened, because Lightroom may be
//! using it: SQLite reads a copy, which takes no time or space on the same disk.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result, bail};
use rclip::walk::PathFilter;
use rusqlite::{Connection, OpenFlags};

use crate::folders::contains;
use crate::photos_library::{self, is_library};

pub fn is_catalog(path: &str) -> bool {
  let path = Path::new(path);
  let is_lightroom = |extension: &std::ffi::OsStr| extension.eq_ignore_ascii_case("lrcat");
  is_library(path) || path.extension().is_some_and(is_lightroom)
}

/// A folder at the top of Lightroom's Folders panel.
#[derive(Clone, Debug, PartialEq)]
pub struct Root {
  pub name: String,
  pub path: String,
}

#[derive(Debug, Default)]
pub struct Catalog {
  pub path: String,
  pub roots: Vec<Root>,
  /// See `key`.
  photos: HashSet<String>,
  /// The folders that hold its photos.
  folders: Vec<String>,
  /// For an Apple Photos library, its photos, and where each one is shown: in a folder for its month, with the name it
  /// was taken with. The files themselves have neither.
  names: HashMap<String, String>,
  /// Until then it's empty, which doesn't mean that it has no photos.
  pub is_read: bool,
}

/// The photo's path without the extension: Lightroom lists a RAW file and the JPEG shot with it as one photo, under the
/// RAW file, while rclip indexes only the JPEG.
fn key(photo: &str) -> String {
  let name = photo.rfind('/').map_or(0, |slash| slash + 1);
  let end = photo[name..]
    .rfind('.')
    .filter(|dot| *dot > 0)
    .map_or(photo.len(), |dot| name + dot);
  photo[..end].to_lowercase()
}

impl Catalog {
  /// Without any photos, until it has been read.
  pub fn unread(path: &str) -> Self {
    Catalog {
      path: path.to_string(),
      ..Default::default()
    }
  }

  /// Copies the catalog into `scratch` to read it.
  pub fn load(path: &str, scratch: &Path) -> Result<Self> {
    std::fs::create_dir_all(scratch)?;
    let copies = tempfile::tempdir_in(scratch)?;
    if is_library(Path::new(path)) {
      return photos_library::load(path, copies.path()).with_context(|| format!("cannot read {path}"));
    }
    let copy = copy(Path::new(path), copies.path()).with_context(|| format!("cannot read {path}"))?;
    Self::read(path, &copy).with_context(|| format!("cannot read {path}"))
  }

  fn read(path: &str, copy: &Path) -> Result<Self> {
    // Writable, because SQLite has to take in what Lightroom hadn't yet moved into the main file.
    let connection = Connection::open_with_flags(copy, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let mut statement = connection.prepare("SELECT name, absolutePath FROM AgLibraryRootFolder")?;
    let roots = statement
      .query_map([], |row| {
        Ok(Root {
          name: row.get(0)?,
          path: trimmed(row.get(1)?),
        })
      })?
      .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut statement = connection.prepare(
      "SELECT root.absolutePath || folder.pathFromRoot, file.baseName
      FROM AgLibraryFile file
      JOIN AgLibraryFolder folder ON file.folder = folder.id_local
      JOIN AgLibraryRootFolder root ON folder.rootFolder = root.id_local",
    )?;
    let mut rows = statement.query([])?;
    let (mut photos, mut folders) = (HashSet::new(), HashSet::new());
    while let Some(row) = rows.next()? {
      let folder = trimmed(row.get(0)?);
      photos.insert(format!("{folder}/{}", row.get::<_, String>(1)?).to_lowercase());
      folders.insert(folder);
    }
    let mut folders: Vec<String> = folders.into_iter().collect();
    folders.sort();
    Ok(Catalog {
      path: path.to_string(),
      roots,
      photos,
      folders,
      names: HashMap::new(),
      is_read: true,
    })
  }

  pub fn of_library(path: &str, names: HashMap<String, String>, folders: HashSet<String>) -> Self {
    let mut folders: Vec<String> = folders.into_iter().collect();
    folders.sort();
    Catalog {
      path: path.to_string(),
      names,
      folders,
      is_read: true,
      ..Default::default()
    }
  }

  pub fn is_library(&self) -> bool {
    is_library(Path::new(&self.path))
  }

  /// Where a photo of an Apple Photos library is shown.
  pub fn shown(&self, photo: &str) -> Option<&str> {
    self.names.get(photo).map(String::as_str)
  }

  /// Which of these photos of an Apple Photos library have another file now, because they were edited, and which.
  pub fn now(&self, photos: &[String]) -> HashMap<String, String> {
    let is_old = |photo: &&String| contains(&self.path, photo) && !self.names.contains_key(*photo);
    let old: Vec<&String> = photos.iter().filter(is_old).collect();
    if old.is_empty() {
      return HashMap::new();
    }
    let now: HashMap<&str, &String> = self
      .names
      .keys()
      .filter_map(|photo| Some((photos_library::id(photo)?, photo)))
      .collect();
    let now = |photo: &String| Some((photo.clone(), now.get(photos_library::id(photo)?)?.to_string()));
    old.into_iter().filter_map(now).collect()
  }

  pub fn contains(&self, photo: &str) -> bool {
    if self.is_library() {
      return self.names.contains_key(photo);
    }
    self.photos.contains(&key(photo))
  }

  /// The folders that hold its photos. None until it has been read.
  pub fn folders(&self) -> &[String] {
    &self.folders
  }

  pub fn len(&self) -> usize {
    self.photos.len() + self.names.len()
  }

  /// The folders to index so that all its photos are: those that hold photos, without the ones inside another that
  /// indexing it reaches.
  pub fn folders_to_index(&self, filter: &PathFilter) -> Vec<String> {
    let mut chosen: Vec<String> = Vec::new();
    for folder in &self.folders {
      let reached = |other: &String| contains(other, folder) && !filter.is_excluded(&format!("{folder}/x.jpg"), other);
      if !chosen.iter().any(reached) {
        chosen.push(folder.clone());
      }
    }
    chosen
  }
}

fn trimmed(path: String) -> String {
  path.trim_end_matches('/').to_string()
}

/// Copies the catalog and its write-ahead log, which holds the latest changes while the app is open. Tries again if
/// the app writes to them in the meantime, since then they may not fit together.
pub fn copy(catalog: &Path, folder: &Path) -> Result<PathBuf> {
  let mut log = catalog.as_os_str().to_owned();
  log.push("-wal");
  let log = PathBuf::from(log);
  let state = || -> Vec<Option<(SystemTime, u64)>> {
    let state = |file: &Path| {
      std::fs::metadata(file)
        .ok()
        .and_then(|file| Some((file.modified().ok()?, file.len())))
    };
    vec![state(catalog), state(&log)]
  };
  let (copy, log_copy) = (folder.join("copy.lrcat"), folder.join("copy.lrcat-wal"));
  for _ in 0..10 {
    let before = state();
    for file in [&copy, &log_copy] {
      let _ = std::fs::remove_file(file);
    }
    std::fs::copy(catalog, &copy)?;
    if before[1].is_some() {
      let _ = std::fs::copy(&log, &log_copy);
    }
    if state() == before {
      return Ok(copy);
    }
    std::thread::sleep(std::time::Duration::from_millis(300));
  }
  bail!("its app keeps writing to it")
}

#[cfg(test)]
pub mod tests {
  use super::*;

  /// A catalog file with these photos in "/lr/2024/", "/lr/x.lrdata/" and "/scans/".
  pub fn write(file: &Path) -> Connection {
    let connection = Connection::open(file).unwrap();
    connection.pragma_update(None, "journal_mode", "WAL").unwrap();
    connection
      .execute_batch(
        "CREATE TABLE AgLibraryRootFolder (id_local, name, absolutePath);
        CREATE TABLE AgLibraryFolder (id_local, rootFolder, pathFromRoot);
        CREATE TABLE AgLibraryFile (folder, baseName, extension);
        INSERT INTO AgLibraryRootFolder VALUES (1, 'Lightroom', '/lr/'), (2, 'Scans', '/scans/');
        INSERT INTO AgLibraryFolder VALUES (1, 1, ''), (2, 1, '2024/'), (3, 1, 'x.lrdata/'), (4, 2, '');
        INSERT INTO AgLibraryFile VALUES (1, 'top', 'jpg'), (2, 'DSC_1', 'NEF'), (3, 'phone', 'heic'), (4, 'v1.2', 'tif');",
      )
      .unwrap();
    connection
  }

  #[test]
  fn reads_an_open_catalog_without_touching_it() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("Mine.lrcat");
    // Kept open, so that everything is still in the log.
    let _lightroom = write(&file);
    let list = || {
      let files = std::fs::read_dir(directory.path()).unwrap().map(|file| file.unwrap());
      let mut files: Vec<_> = files
        .map(|file| (file.file_name(), std::fs::read(file.path()).ok()))
        .collect();
      files.sort();
      files
    };
    let before = list();
    let scratch = tempfile::tempdir().unwrap();
    let catalog = Catalog::load(file.to_str().unwrap(), scratch.path()).unwrap();
    assert!(before == list(), "the catalog's files changed");
    assert_eq!(std::fs::read_dir(scratch.path()).unwrap().count(), 0);

    assert_eq!(catalog.len(), 4);
    assert_eq!(
      catalog.roots[1],
      Root {
        name: "Scans".into(),
        path: "/scans".into()
      }
    );
    for photo in [
      "/lr/top.jpg",
      "/lr/2024/DSC_1.JPG",
      "/lr/2024/DSC_1.NEF",
      "/scans/v1.2.tif",
    ] {
      assert!(catalog.contains(photo), "{photo}");
    }
    for photo in ["/lr/2024/DSC_2.JPG", "/lr/DSC_1.JPG", "/scans/v1.3.tif"] {
      assert!(!catalog.contains(photo), "{photo}");
    }
    // Indexing "/lr" passes over Lightroom's own data, but this catalog has a photo in it.
    let filter = PathFilter::new(&[]).unwrap();
    let excluded = filter.is_excluded("/lr/x.lrdata/x.jpg", "/lr");
    let expected: &[&str] = if excluded {
      &["/lr", "/lr/x.lrdata", "/scans"]
    } else {
      &["/lr", "/scans"]
    };
    assert_eq!(catalog.folders_to_index(&filter), expected);
  }

  #[test]
  fn refuses_what_is_not_a_catalog() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("Bad.lrcat");
    std::fs::write(&file, "hello").unwrap();
    assert!(Catalog::load(file.to_str().unwrap(), directory.path()).is_err());
  }
}
