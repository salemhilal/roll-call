//! Copying a gallery's photos to a new folder.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

pub struct Exported {
  pub folder: PathBuf,
  pub copied: usize,
  /// What couldn't be copied, and why.
  pub failed: Vec<String>,
}

/// Copies the photos into a new folder at `folder`, or beside it as "name 2" if something is there already.
/// Photos with the same name get numbers too. Nothing is ever replaced. `progress` hears how many are done.
pub fn export(photos: &[String], folder: &Path, mut progress: impl FnMut(usize)) -> Result<Exported> {
  let folder = create(folder).with_context(|| format!("cannot create {}", folder.display()))?;
  let mut exported = Exported {
    folder,
    copied: 0,
    failed: Vec::new(),
  };
  for (index, photo) in photos.iter().enumerate() {
    progress(index);
    match copy(Path::new(photo), &exported.folder) {
      Ok(()) => exported.copied += 1,
      Err(error) => exported.failed.push(format!("{photo}: {error:#}")),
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

fn copy(photo: &Path, folder: &Path) -> Result<()> {
  let name = photo.file_name().context("not a file")?;
  // Under another name until it's whole, so that half a photo never looks like one.
  let partial = folder.join(".copying");
  let copied = std::fs::copy(photo, &partial)
    .map_err(anyhow::Error::from)
    .and_then(|_| Ok(std::fs::rename(&partial, free(&folder.join(name))?)?));
  if copied.is_err() {
    let _ = std::fs::remove_file(&partial);
  }
  copied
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
    let photos = [photo("a/1.jpg"), photo("gone.jpg"), photo("b/1.JPG")];
    let exported = export(&photos, &path("Trip"), |done| steps.push(done)).unwrap();
    assert_eq!(exported.folder, path("Trip 2"));
    assert_eq!((exported.copied, exported.failed.len()), (2, 1));
    assert!(exported.failed[0].contains("gone.jpg"));
    assert_eq!(steps, [0, 1, 2]);
    assert_eq!(std::fs::read_dir(path("Trip 2")).unwrap().count(), 2);
    assert_eq!(std::fs::read_to_string(path("Trip 2/1.jpg")).unwrap(), "a");
    assert_eq!(std::fs::read_to_string(path("Trip/1.jpg")).unwrap(), "mine");
    assert_eq!(std::fs::read_to_string(path("a/1.jpg")).unwrap(), "a");
  }
}
