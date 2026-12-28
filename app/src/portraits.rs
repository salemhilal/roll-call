//! The pictures of faces that the window shows.

use std::collections::HashMap;
use std::sync::Arc;

use gpui_kit::{Context, RenderImage};

use crate::faces::{self, FaceId};
use crate::people::Portrait;
use crate::turns::Turns;

/// How wide and tall they are, in pixels: twice as many as points, for Retina screens.
const PIXELS: usize = 208;
/// How many are kept, at up to 170 KB each, and the window keeps a copy of those it has drawn.
const CAPACITY: usize = 400;

/// Those that were read, keeping the ones used last.
#[derive(Default)]
pub struct Portraits {
  /// By the face, and how its photo is turned.
  entries: HashMap<(FaceId, Turns), Entry>,
  uses: u64,
  /// `uses` when the window last began drawing.
  frame: u64,
}

struct Entry {
  /// Nothing while it's being read, or if it can't be.
  image: Option<Arc<RenderImage>>,
  used: u64,
}

impl Portraits {
  /// The face, if it has been read. Otherwise it's read in the background, and the owner is notified once it's there.
  /// `portraits` finds this in its owner.
  pub fn image<T: 'static>(
    &mut self,
    face: &Portrait,
    turns: Turns,
    portraits: fn(&mut T) -> &mut Portraits,
    cx: &mut Context<T>,
  ) -> Option<Arc<RenderImage>> {
    self.uses += 1;
    let (key, used) = ((face.id, turns), self.uses);
    if let Some(entry) = self.entries.get_mut(&key) {
      entry.used = used;
      return entry.image.clone();
    }
    self.entries.insert(key, Entry { image: None, used });
    let (photo, area) = (face.photo.clone(), face.area);
    let reading = cx
      .background_executor()
      .spawn(async move { faces::portrait(photo.as_ref(), area, turns, PIXELS) });
    cx.spawn(async move |owner, cx| {
      let image = reading.await;
      let _ = owner.update(cx, |owner, cx| {
        let portraits = portraits(owner);
        if let Some(entry) = portraits.entries.get_mut(&key) {
          entry.image = image;
        }
        // The window keeps its own copy of what it has drawn until told otherwise.
        for image in portraits.evict() {
          cx.drop_image(image, None);
        }
        cx.notify();
      });
    })
    .detach();
    None
  }

  /// Called as the window begins drawing: what it uses from here on isn't forgotten before the next time.
  pub fn begin_frame(&mut self) {
    self.frame = self.uses;
  }

  /// Has those that couldn't be read tried again.
  pub fn retry(&mut self) {
    self.entries.retain(|_, entry| entry.image.is_some());
  }

  /// Forgets those used longest ago, past the capacity.
  fn evict(&mut self) -> Vec<Arc<RenderImage>> {
    let over = self.entries.len().saturating_sub(CAPACITY);
    if over == 0 {
      return Vec::new();
    }
    let old = self.entries.iter().filter(|(_, entry)| entry.used <= self.frame);
    let mut old: Vec<_> = old.map(|(key, entry)| (entry.used, *key)).collect();
    old.sort_unstable_by_key(|(used, _)| *used);
    let old = old.into_iter().take(over);
    old
      .filter_map(|(_, key)| self.entries.remove(&key).and_then(|entry| entry.image))
      .collect()
  }
}
