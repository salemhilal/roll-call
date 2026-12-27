//! Paths of photos and of sources, each of a type of its own, so that one isn't taken for the other. Other paths, such
//! as those of the folders inside sources, are plain text.

use std::borrow::Borrow;
use std::fmt;
use std::hash::Hash;
use std::ops::Deref;
use std::path::Path;

use rusqlite::types::{Assign, FromSql, FromSqlResult, ToSql, ValueRef};
use serde::{Deserialize, Serialize};

/// The path of a photo's file.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PhotoPath(String);

/// A `PhotoPath` that's borrowed, as a `Path` is a `PathBuf`.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct Photo(str);

/// The path of a folder or catalog that was added, as it was added.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SourcePath(String);

impl Photo {
  pub fn new(path: &str) -> &Self {
    // SAFETY: it has the layout of a str, being transparent, and any is valid.
    unsafe { &*(std::ptr::from_ref(path) as *const Photo) }
  }

  pub fn as_str(&self) -> &str {
    &self.0
  }
}

impl SourcePath {
  pub fn as_str(&self) -> &str {
    &self.0
  }
}

impl Deref for PhotoPath {
  type Target = Photo;

  fn deref(&self) -> &Photo {
    Photo::new(&self.0)
  }
}

// They're equal, ordered and hashed alike: both go by the text.
impl Borrow<Photo> for PhotoPath {
  fn borrow(&self) -> &Photo {
    self
  }
}

impl ToOwned for Photo {
  type Owned = PhotoPath;

  fn to_owned(&self) -> PhotoPath {
    PhotoPath(self.0.to_string())
  }
}

macro_rules! is_a_path {
  ($($path:ty)*) => {$(
    impl AsRef<str> for $path {
      fn as_ref(&self) -> &str {
        self.as_str()
      }
    }

    impl AsRef<Path> for $path {
      fn as_ref(&self) -> &Path {
        Path::new(self.as_str())
      }
    }

    impl fmt::Display for $path {
      fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
      }
    }

    impl PartialEq<str> for $path {
      fn eq(&self, other: &str) -> bool {
        self.as_str() == other
      }
    }

    impl PartialEq<&str> for $path {
      fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
      }
    }
  )*};
}

macro_rules! is_owned {
  ($($path:ident)*) => {$(
    impl From<String> for $path {
      fn from(path: String) -> Self {
        $path(path)
      }
    }

    impl From<&str> for $path {
      fn from(path: &str) -> Self {
        $path(path.to_string())
      }
    }
  )*};
}

is_a_path!(Photo PhotoPath SourcePath);
is_owned!(PhotoPath SourcePath);

impl ToSql for Photo {
  fn to_sql(&self, to: Assign) -> rusqlite::Result<()> {
    self.0.to_sql(to)
  }
}

impl ToSql for PhotoPath {
  fn to_sql(&self, to: Assign) -> rusqlite::Result<()> {
    self.0.to_sql(to)
  }
}

impl FromSql for PhotoPath {
  fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
    String::column_result(value).map(PhotoPath)
  }
}

/// The photos at these paths, which the index has.
pub fn photos(paths: Vec<String>) -> Vec<PhotoPath> {
  paths.into_iter().map(PhotoPath).collect()
}

/// A source that's somewhere else now, or whose drive has another name.
#[derive(Clone, Debug, PartialEq)]
pub struct Move {
  pub from: SourcePath,
  pub to: SourcePath,
}

impl Move {
  /// Where the file or folder is now, if it moved along.
  pub fn moved(&self, path: &str) -> Option<String> {
    let (from, to) = (self.from.as_str(), self.to.as_str());
    if path == from {
      return Some(to.to_string());
    }
    let rest = path.strip_prefix(from.trim_end_matches('/'))?.strip_prefix('/')?;
    Some(format!("{}/{rest}", to.trim_end_matches('/')))
  }

  /// The path as it is now, whether it moved along or not.
  pub fn now<P: AsRef<str> + From<String>>(&self, path: P) -> P {
    self.moved(path.as_ref()).map_or(path, P::from)
  }

  /// Changes the paths that moved, and leaves out any that are then there twice.
  pub fn apply_to<P: AsRef<str> + From<String> + Clone + Eq + Hash>(&self, paths: &mut Vec<P>) {
    let mut seen = std::collections::HashSet::new();
    *paths = std::mem::take(paths).into_iter().map(|path| self.now(path)).collect();
    paths.retain(|path| seen.insert(path.clone()));
  }
}

#[cfg(test)]
mod tests {
  use std::collections::{HashMap, HashSet};

  use super::*;

  #[test]
  fn paths_move_once() {
    let moved = Move {
      from: "/a".into(),
      to: "/b".into(),
    };
    let mut paths: Vec<PhotoPath> = ["/a", "/a/1", "/ab/1", "/b/1"].map(PhotoPath::from).into();
    moved.apply_to(&mut paths);
    assert_eq!(paths, ["/b", "/b/1", "/ab/1"]);
    let renamed = Move {
      from: "/Volumes/X".into(),
      to: "/Volumes/Y/".into(),
    };
    assert_eq!(renamed.moved("/Volumes/X/1").unwrap(), "/Volumes/Y/1");
  }

  #[test]
  fn a_borrowed_photo_finds_the_same_one() {
    let photo = PhotoPath::from("/ä/1.jpg");
    assert!(HashSet::from([photo.clone()]).contains(Photo::new("/ä/1.jpg")));
    // Saved as plain text, also as a key.
    let saved = serde_json::to_string(&HashMap::from([(photo.clone(), &photo)])).unwrap();
    assert_eq!(saved, r#"{"/ä/1.jpg":"/ä/1.jpg"}"#);
    let read: HashMap<PhotoPath, PhotoPath> = serde_json::from_str(&saved).unwrap();
    assert_eq!(read[&photo], photo);
  }
}
