//! Copying photos to a new folder, as they are or as smaller JPEGs.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::paths::PhotoPath;
use crate::thumbs;
use crate::turns::Turns;

/// What the files in the folder are.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
  /// JPEGs rather than copies of the files.
  pub jpeg: bool,
  /// The JPEGs' longest side, at most, in pixels. Nothing for the photos' own size.
  pub longest: Option<usize>,
}

impl Default for Options {
  fn default() -> Self {
    Options {
      jpeg: true,
      longest: Some(2048),
    }
  }
}

pub struct Exported {
  pub folder: PathBuf,
  /// The new files, in the photos' order.
  pub files: Vec<PathBuf>,
  /// What couldn't be copied, and why.
  pub failed: Vec<String>,
}

/// A photo to export.
#[derive(Clone, Debug)]
pub struct Item {
  pub photo: PhotoPath,
  /// How far it's turned, which only JPEGs are: copies are the files as they are.
  pub turns: Turns,
  /// What to call its file.
  pub name: String,
}

/// Copies the photos into a new folder at `folder`, or beside it as "name 2" if something is there already.
/// Photos with the same name get numbers too. Nothing is ever replaced. `progress` hears how many are done.
pub fn export(photos: &[Item], folder: &Path, options: Options, mut progress: impl FnMut(usize)) -> Result<Exported> {
  let folder = create(folder).with_context(|| format!("cannot create {}", folder.display()))?;
  let mut exported = Exported {
    folder,
    files: Vec::new(),
    failed: Vec::new(),
  };
  for (index, item) in photos.iter().enumerate() {
    progress(index);
    match save(item, &exported.folder, options) {
      Ok(file) => exported.files.push(file),
      Err(error) => exported.failed.push(format!("{}: {error:#}", item.photo)),
    }
  }
  Ok(exported)
}

/// Creates the folder, which is then this export's alone.
fn create(folder: &Path) -> Result<PathBuf> {
  std::fs::create_dir_all(folder.parent().context("no name")?)?;
  loop {
    let folder = free(folder)?;
    match std::fs::create_dir(&folder) {
      Ok(()) => return Ok(folder),
      // Another export took the name just now.
      Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
      Err(error) => return Err(error.into()),
    }
  }
}

fn save(item: &Item, folder: &Path, options: Options) -> Result<PathBuf> {
  let photo: &Path = item.photo.as_ref();
  let mut name = PathBuf::from(&item.name);
  if options.jpeg {
    name.set_extension("jpg");
  }
  // Under another name until it's whole, so that half a photo never looks like one.
  let partial = folder.join(".copying");
  let saved = if options.jpeg {
    thumbs::save_jpeg(photo, options.longest, item.turns, &partial)
  } else {
    std::fs::copy(photo, &partial).map(|_| ()).map_err(Into::into)
  };
  let saved = saved.and_then(|()| {
    let file = free(&folder.join(name))?;
    std::fs::rename(&partial, &file)?;
    Ok(file)
  });
  if saved.is_err() {
    let _ = std::fs::remove_file(&partial);
  }
  saved
}

/// The path, or the first of "name 2", "name 3", and so on that nothing is at.
fn free(path: &Path) -> Result<PathBuf> {
  let stem = path.file_stem().context("no name")?.to_string_lossy();
  let extension = path
    .extension()
    .map(|extension| format!(".{}", extension.to_string_lossy()))
    .unwrap_or_default();
  for number in 1..100_000 {
    let candidate = match number {
      1 => path.to_path_buf(),
      number => path.with_file_name(format!("{stem} {number}{extension}")),
    };
    match std::fs::symlink_metadata(&candidate) {
      Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(candidate),
      Err(error) => return Err(error.into()),
      Ok(_) => {}
    }
  }
  bail!("too many files named {}", path.display())
}

#[cfg(test)]
mod tests {
  use super::*;

  fn item(photo: String, turns: Turns) -> Item {
    let name = photo.rsplit('/').next().unwrap().to_string();
    Item {
      photo: photo.into(),
      turns,
      name,
    }
  }

  #[test]
  fn copies_into_a_new_folder_and_replaces_nothing() {
    let directory = tempfile::tempdir().unwrap();
    let path = |name: &str| directory.path().join(name);
    let photo = |name: &str| path(name).to_string_lossy().into_owned();
    for folder in ["a", "b", "Trip"] {
      std::fs::create_dir(path(folder)).unwrap();
    }
    std::fs::write(path("a/1.jpg"), "a").unwrap();
    std::fs::write(path("b/1.JPG"), "b").unwrap();
    std::fs::write(path("Trip/1.jpg"), "mine").unwrap();
    let mut steps = Vec::new();
    let photos = [photo("a/1.jpg"), photo("gone.jpg"), photo("b/1.JPG")].map(|photo| item(photo, Turns::Once));
    let originals = Options {
      jpeg: false,
      ..Default::default()
    };
    let exported = export(&photos, &path("Trip"), originals, |done| steps.push(done)).unwrap();
    assert_eq!(exported.folder, path("Trip 2"));
    assert_eq!((exported.files.len(), exported.failed.len()), (2, 1));
    assert!(exported.failed[0].contains("gone.jpg"));
    assert_eq!(steps, [0, 1, 2]);
    assert_eq!(std::fs::read_dir(path("Trip 2")).unwrap().count(), 2);
    assert_eq!(std::fs::read_to_string(path("Trip 2/1.jpg")).unwrap(), "a");
    assert_eq!(std::fs::read_to_string(path("Trip/1.jpg")).unwrap(), "mine");
    assert_eq!(std::fs::read_to_string(path("a/1.jpg")).unwrap(), "a");
  }

  /// Writes a photo with a red left half and a blue right one, as a JPEG that ImageIO made from an uncompressed file.
  fn picture(path: &Path, width: u32, height: u32) {
    let mut bytes = Vec::new();
    // A TGA file: 18 bytes of header, then blue, green and red from the top left.
    bytes.extend([0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    bytes.extend((width as u16).to_le_bytes());
    bytes.extend((height as u16).to_le_bytes());
    bytes.extend([24, 0x20]);
    for _ in 0..height {
      for x in 0..width {
        bytes.extend(if x < width / 2 { [0, 0, 255] } else { [255, 0, 0] });
      }
    }
    let source = path.with_extension("tga");
    std::fs::write(&source, bytes).unwrap();
    thumbs::save_jpeg(&source, None, Turns::Zero, path).unwrap();
    std::fs::remove_file(source).unwrap();
  }

  #[test]
  fn jpegs_are_alike_in_size_and_turned_as_shown() {
    let directory = tempfile::tempdir().unwrap();
    let path = |name: &str| directory.path().join(name);
    let photo = |name: &str| path(name).to_string_lossy().into_owned();
    picture(&path("wide.jpg"), 900, 600);
    picture(&path("tall.jpg"), 600, 900);
    picture(&path("small.jpg"), 90, 60);
    std::fs::rename(path("small.jpg"), path("small.JPEG")).unwrap();
    std::fs::write(path("broken.jpg"), "not a photo").unwrap();
    let photos = [
      item(photo("wide.jpg"), Turns::Zero),
      item(photo("tall.jpg"), Turns::Zero),
      item(photo("wide.jpg"), Turns::Once),
      item(photo("small.JPEG"), Turns::Zero),
      item(photo("broken.jpg"), Turns::Zero),
    ];
    let options = Options {
      jpeg: true,
      longest: Some(300),
    };
    let exported = export(&photos, &path("Trip"), options, |_| ()).unwrap();
    assert_eq!((exported.files.len(), exported.failed.len()), (4, 1));
    let size = |name: &str| thumbs::size(&path("Trip").join(name)).unwrap();
    assert_eq!(size("wide.jpg"), (300, 200));
    assert_eq!(size("tall.jpg"), (200, 300));
    assert_eq!(size("wide 2.jpg"), (200, 300));
    assert_eq!(size("small.jpg"), (90, 60));
    assert_eq!(std::fs::read_dir(path("Trip")).unwrap().count(), 4);
    // Turned clockwise, what was on the left is at the top. Blue, green, red.
    let turned = thumbs::pixels(&path("Trip/wide 2.jpg"), 300).unwrap();
    let (top, bottom) = (turned.get_pixel(100, 20).0, turned.get_pixel(100, 280).0);
    assert!(top[2] > 200 && top[0] < 50, "{top:?}");
    assert!(bottom[0] > 200 && bottom[2] < 50, "{bottom:?}");
  }
}
