//! Selects, a quick pile of photos, and the galleries saved from it. Both list files where they are: nothing is
//! copied or moved.

use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Gallery {
  pub name: String,
  pub photos: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Collections {
  pub selects: Vec<String>,
  pub galleries: Vec<Gallery>,
}

impl Collections {
  /// Empty if the file doesn't exist yet. A file that can't be read is an error, so that it isn't saved over.
  pub fn load(file: &Path) -> Result<Self> {
    match std::fs::read(file) {
      Ok(data) => serde_json::from_slice(&data).with_context(|| format!("cannot read {}", file.display())),
      Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Collections::default()),
      Err(error) => Err(error).with_context(|| format!("cannot read {}", file.display())),
    }
  }

  /// Written whole and then renamed into place, so a crash can't leave half a file.
  pub fn save(&self, file: &Path) -> Result<()> {
    let partial = file.with_extension("partial");
    std::fs::write(&partial, serde_json::to_vec_pretty(self)?)?;
    Ok(std::fs::rename(partial, file)?)
  }

  pub fn is_select(&self, photo: &str) -> bool {
    self.selects.iter().any(|select| select == photo)
  }

  /// Adds the photo to Selects, or takes it out.
  pub fn toggle_select(&mut self, photo: &str) {
    if self.is_select(photo) {
      self.selects.retain(|select| select != photo);
    } else {
      self.selects.push(photo.to_string());
    }
  }

  /// Moves Selects into the gallery called `name`, making it if there isn't one, and returns its index.
  /// Does nothing without a name or any selects.
  pub fn save_selects(&mut self, name: &str) -> Option<usize> {
    let name = name.trim();
    if name.is_empty() || self.selects.is_empty() {
      return None;
    }
    let index = self
      .galleries
      .iter()
      .position(|gallery| gallery.name == name)
      .unwrap_or_else(|| {
        self.galleries.push(Gallery {
          name: name.to_string(),
          photos: Vec::new(),
        });
        self.galleries.len() - 1
      });
    let gallery = &mut self.galleries[index];
    for photo in std::mem::take(&mut self.selects) {
      if !gallery.photos.contains(&photo) {
        gallery.photos.push(photo);
      }
    }
    Some(index)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn toggles_selects_in_the_order_picked() {
    let mut collections = Collections::default();
    for photo in ["b", "a", "c", "a"] {
      collections.toggle_select(photo);
    }
    assert_eq!(collections.selects, ["b", "c"]);
  }

  #[test]
  fn saving_selects_empties_them_and_adds_to_a_gallery_of_the_same_name() {
    let mut collections = Collections {
      selects: vec!["a".into(), "b".into()],
      galleries: Vec::new(),
    };
    assert_eq!(collections.save_selects("  "), None);
    assert_eq!(collections.save_selects(" Taxis "), Some(0));
    assert!(collections.selects.is_empty());
    assert_eq!(collections.save_selects("Empty"), None);
    collections.selects = vec!["b".into(), "c".into()];
    assert_eq!(collections.save_selects("Taxis"), Some(0));
    assert_eq!(
      collections.galleries,
      [Gallery {
        name: "Taxis".into(),
        photos: vec!["a".into(), "b".into(), "c".into()]
      }]
    );
  }

  #[test]
  fn saves_and_loads_and_refuses_a_damaged_file() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("collections.json");
    assert_eq!(Collections::load(&file).unwrap(), Collections::default());
    let collections = Collections {
      selects: vec!["/a.jpg".into()],
      galleries: vec![Gallery::default()],
    };
    collections.save(&file).unwrap();
    assert_eq!(Collections::load(&file).unwrap(), collections);
    std::fs::write(&file, "{").unwrap();
    assert!(Collections::load(&file).is_err());
  }
}
