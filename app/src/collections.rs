//! Selects, a quick pile of photos, and the galleries saved from it. Both list files where they are: nothing is
//! copied or moved.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

/// Which gallery, whatever happens to it and to the others. It isn't saved: each run of the app has its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GalleryId(u64);

impl GalleryId {
  /// One that no gallery has had.
  fn new() -> Self {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    GalleryId(NEXT.fetch_add(1, Ordering::Relaxed))
  }

  pub fn number(self) -> u64 {
    self.0
  }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Gallery {
  #[serde(skip, default = "GalleryId::new")]
  pub id: GalleryId,
  pub name: String,
  pub photos: Vec<String>,
}

/// Photos and what to call them: those that a gallery had, Selects, or some that were dropped.
#[derive(Clone, Debug, PartialEq)]
pub struct Named {
  pub name: String,
  pub photos: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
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
  fn new(name: &str) -> Self {
    Gallery {
      id: GalleryId::new(),
      name: name.to_string(),
      photos: Vec::new(),
    }
  }

  /// What's in it now.
  pub fn to_named(&self) -> Named {
    Named {
      name: self.name.clone(),
      photos: self.photos.clone(),
    }
  }
}

impl Named {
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
  /// The gallery, unless it was deleted.
  pub fn gallery(&self, id: GalleryId) -> Option<&Gallery> {
    self.galleries.iter().find(|gallery| gallery.id == id)
  }

  pub fn gallery_mut(&mut self, id: GalleryId) -> Option<&mut Gallery> {
    self.galleries.iter_mut().find(|gallery| gallery.id == id)
  }

  pub fn is_select(&self, photo: &str) -> bool {
    self.selects.iter().any(|select| select == photo)
  }

  /// Changes the photos' paths after the folder `from` became `to`.
  pub fn move_photos(&mut self, from: &str, to: &str) {
    crate::upkeep::move_all(&mut self.selects, from, to);
    self
      .galleries
      .iter_mut()
      .for_each(|gallery| crate::upkeep::move_all(&mut gallery.photos, from, to));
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
    self
      .galleries
      .iter_mut()
      .for_each(|gallery| replace(&mut gallery.photos, now));
  }

  /// Moves Selects into the gallery called `name`, making it if there isn't one, and returns which that is.
  /// Does nothing without a name or any selects.
  pub fn save_selects(&mut self, name: &str) -> Option<GalleryId> {
    let name = name.trim();
    if name.is_empty() || self.selects.is_empty() {
      return None;
    }
    let there = self.galleries.iter().find(|gallery| gallery.name == name);
    let id = there.map(|gallery| gallery.id).unwrap_or_else(|| {
      let new = Gallery::new(name);
      let id = new.id;
      self.galleries.push(new);
      id
    });
    self.move_selects(id);
    Some(id)
  }

  /// Deletes the gallery, whatever is in it by now.
  pub fn delete(&mut self, id: GalleryId) {
    self.galleries.retain(|gallery| gallery.id != id);
  }

  /// Moves Selects into a gallery there is.
  pub fn move_selects(&mut self, gallery: GalleryId) {
    if self.gallery(gallery).is_some() {
      let selects = std::mem::take(&mut self.selects);
      self.add(&selects, Some(gallery));
    }
  }

  /// Adds the photos to a gallery, or to Selects without one, except those there already.
  pub fn add(&mut self, new: &[String], gallery: Option<GalleryId>) {
    let photos = match gallery {
      Some(id) => self.gallery_mut(id).map(|gallery| &mut gallery.photos),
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
    let taxis = collections.save_selects(" Taxis ").unwrap();
    assert!(collections.selects.is_empty());
    assert_eq!(collections.save_selects("Empty"), None);
    collections.selects = vec!["b".into(), "c".into()];
    assert_eq!(collections.save_selects("Taxis"), Some(taxis));
    assert_eq!(collections.galleries.len(), 1);
    assert_eq!(
      collections.galleries[0].to_named(),
      Named {
        name: "Taxis".into(),
        photos: vec!["a".into(), "b".into(), "c".into()]
      }
    );
  }

  #[test]
  fn a_gallery_stays_the_same_one_when_another_is_deleted() {
    let saved = r#"{"selects": [], "galleries": [{"name": "a", "photos": ["1"]}, {"name": "b", "photos": ["2"]}]}"#;
    let mut collections: Collections = serde_json::from_str(saved).unwrap();
    // The file is as it was before there were ids.
    let same: serde_json::Value = serde_json::from_str(saved).unwrap();
    assert_eq!(serde_json::to_value(&collections).unwrap(), same);
    let [a, b] = [0, 1].map(|index| collections.galleries[index].id);
    collections.delete(a);
    assert!(collections.gallery(a).is_none());
    assert_eq!(collections.gallery(b).unwrap().name, "b");
    // Nor does a new one take its place.
    collections.selects = vec!["3".into()];
    let c = collections.save_selects("c").unwrap();
    assert!(c != a && c != b);
  }

  #[test]
  fn adds_a_photo_once_and_moves_selects_into_a_gallery() {
    let mut gallery = Gallery::new("Taxis");
    gallery.photos = vec!["a".into()];
    let (taxis, deleted) = (gallery.id, GalleryId::new());
    let mut collections = Collections {
      selects: Vec::new(),
      galleries: vec![gallery],
    };
    for (photo, gallery) in [
      ("a", None),
      ("b", None),
      ("b", None),
      ("c", Some(taxis)),
      ("a", Some(taxis)),
      ("x", Some(deleted)),
    ] {
      collections.add(&[photo.to_string()], gallery);
    }
    assert_eq!(collections.selects, ["a", "b"]);
    assert_eq!(collections.galleries[0].photos, ["a", "c"]);
    collections.move_selects(deleted);
    assert_eq!(collections.selects.len(), 2);
    collections.move_selects(taxis);
    assert!(collections.selects.is_empty());
    assert_eq!(collections.galleries[0].photos, ["a", "c", "b"]);
  }
}
