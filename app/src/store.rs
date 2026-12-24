//! The app's own small files, as JSON.

use std::path::Path;

use anyhow::{Context, Result};
use serde::Serialize;
use serde::de::DeserializeOwned;

/// The default if the file doesn't exist yet. A file that can't be read is an error, so that it isn't saved over.
pub fn load<T: Default + DeserializeOwned>(file: &Path) -> Result<T> {
  match std::fs::read(file) {
    Ok(data) => serde_json::from_slice(&data).with_context(|| format!("cannot read {}", file.display())),
    Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
    Err(error) => Err(error).with_context(|| format!("cannot read {}", file.display())),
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
    assert!(load::<Vec<String>>(&file).is_err());
  }
}
