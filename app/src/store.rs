//! The app's own small files, as JSON.

use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Serialize;
use serde::de::DeserializeOwned;

/// The file that couldn't be read, for errors to name.
#[derive(Debug)]
pub struct Unreadable(pub PathBuf);

impl fmt::Display for Unreadable {
  fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
    write!(f, "cannot read {}", self.0.display())
  }
}

/// The default if the file doesn't exist yet. A file that can't be read is an error, so that it isn't saved over.
pub fn load<T: Default + DeserializeOwned>(file: &Path) -> Result<T> {
  match std::fs::read(file) {
    Ok(data) => serde_json::from_slice(&data).with_context(|| Unreadable(file.into())),
    Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
    Err(error) => Err(error).with_context(|| Unreadable(file.into())),
  }
}

/// Written whole and then renamed into place, so a crash can't leave half a file.
pub fn save<T: Serialize>(value: &T, file: &Path) -> Result<()> {
  let partial = file.with_extension("partial");
  std::fs::write(&partial, serde_json::to_vec_pretty(value)?)?;
  Ok(std::fs::rename(partial, file)?)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn saves_and_loads_and_refuses_a_damaged_file() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("names.json");
    assert!(load::<Vec<String>>(&file).unwrap().is_empty());
    save(&vec!["a"], &file).unwrap();
    assert_eq!(load::<Vec<String>>(&file).unwrap(), ["a"]);
    std::fs::write(&file, "{").unwrap();
    let error = load::<Vec<String>>(&file).unwrap_err();
    assert_eq!(error.downcast_ref::<Unreadable>().unwrap().0, file);
  }
}
