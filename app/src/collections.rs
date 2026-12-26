//! Selects, a quick pile of photos, and the galleries saved from it. Both list files where they are: nothing is
//! copied or moved.

use std::collections::{HashMap, HashSet};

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

/// Has other files in place of some, for the same photos.
fn replace(photos: &mut Vec<String>, now: &HashMap<String, String>) {
  for photo in photos.iter_mut() {
    if let Some(now) = now.get(photo) {
      photo.clone_from(now);
    }
  }
  let mut seen = HashSet::new();
  photos.retain(|photo| seen.insert(photo.clone()));
}

impl Gallery {
  /// Changes the photos' paths after the folder `from` became `to`.
  pub fn move_photos(&mut self, from: &str, to: &str) {
    crate::upkeep::move_all(&mut self.photos, from, to);
  }

  /// See `Collections::replace`.
  pub fn replace(&mut self, now: &HashMap<String, String>) {
    replace(&mut self.photos, now);
  }
}

impl Collections {
  pub fn is_select(&self, photo: &str) -> bool {
    self.selects.iter().any(|select| select == photo)
  }

  /// Changes the photos' paths after the folder `from` became `to`.
  pub fn move_photos(&mut self, from: &str, to: &str) {
    crate::upkeep::move_all(&mut self.selects, from, to);
    self
      .galleries
      .iter_mut()
      .for_each(|gallery| gallery.move_photos(from, to));
  }

  /// Adds the photos to Selects or, if they're all there, takes them out.
  pub fn toggle_selects(&mut self, photos: &[String]) {
    let selects: HashSet<&String> = self.selects.iter().collect();
    if photos.iter().all(|photo| selects.contains(photo)) {
      let photos: HashSet<&String> = photos.iter().collect();
      self.selects.retain(|select| !photos.contains(select));
    } else {
      self.add(photos, None);
    }
  }

  /// Has other files in place of some, for the same photos.
  pub fn replace(&mut self, now: &HashMap<String, String>) {
    replace(&mut self.selects, now);
    self.galleries.iter_mut().for_each(|gallery| gallery.replace(now));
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
    self.move_selects(index);
    Some(index)
  }

  /// Deletes the gallery called `name`, whatever is in it by now. No two have the same name.
  pub fn delete(&mut self, name: &str) {
    if let Some(index) = self.galleries.iter().position(|gallery| gallery.name == name) {
      self.galleries.remove(index);
    }
  }

  /// Moves Selects into a gallery there is.
  pub fn move_selects(&mut self, gallery: usize) {
    if gallery < self.galleries.len() {
      let selects = std::mem::take(&mut self.selects);
      self.add(&selects, Some(gallery));
    }
  }

  /// Adds the photos to a gallery, or to Selects without one, except those there already.
  pub fn add(&mut self, new: &[String], gallery: Option<usize>) {
    let photos = match gallery {
      Some(index) => self.galleries.get_mut(index).map(|gallery| &mut gallery.photos),
      None => Some(&mut self.selects),
    };
    if let Some(photos) = photos {
      let mut there: HashSet<String> = photos.iter().cloned().collect();
      photos.extend(new.iter().filter(|photo| there.insert(photo.to_string())).cloned());
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn toggles_selects_in_the_order_picked() {
    let mut collections = Collections::default();
    for photo in ["b", "a", "c", "a"] {
      collections.toggle_selects(&[photo.to_string()]);
    }
    assert_eq!(collections.selects, ["b", "c"]);
    // Together, they're added until all are there.
    let both = ["c".to_string(), "d".to_string()];
    collections.toggle_selects(&both);
    assert_eq!(collections.selects, ["b", "c", "d"]);
    collections.toggle_selects(&both);
    assert_eq!(collections.selects, ["b"]);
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
  fn adds_a_photo_once_and_moves_selects_into_a_gallery() {
    let gallery = Gallery {
      name: "Taxis".into(),
      photos: vec!["a".into()],
    };
    let mut collections = Collections {
      selects: Vec::new(),
      galleries: vec![gallery],
    };
    for (photo, gallery) in [
      ("a", None),
      ("b", None),
      ("b", None),
      ("c", Some(0)),
      ("a", Some(0)),
      ("x", Some(9)),
    ] {
      collections.add(&[photo.to_string()], gallery);
    }
    assert_eq!(collections.selects, ["a", "b"]);
    assert_eq!(collections.galleries[0].photos, ["a", "c"]);
    collections.move_selects(9);
    assert_eq!(collections.selects.len(), 2);
    collections.move_selects(0);
    assert!(collections.selects.is_empty());
    assert_eq!(collections.galleries[0].photos, ["a", "c", "b"]);
  }
}
