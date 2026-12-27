//! What has been read of photos to show them: their shapes, and their images at three sizes.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui_kit::{Context, RenderImage};

use crate::facts::Version;
use crate::paths::{Photo, PhotoPath};
use crate::thumbs::{self, Shape, turned};
use crate::turns::Turns;

/// Up to this height in the grid, in points, the small size is sharp.
const SMALL_HEIGHT: f32 = 160.0;

/// The sizes that photos are read at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Size {
  /// The grid's two sizes.
  Small,
  Large,
  /// The window's.
  Full,
}

impl Size {
  /// The one for photos drawn this tall in the grid.
  pub fn at_height(height: f32) -> Self {
    if height <= SMALL_HEIGHT {
      Size::Small
    } else {
      Size::Large
    }
  }
}

/// What has been read of photos.
pub struct PhotoCache {
  shapes: HashMap<PhotoPath, Shape>,
  /// Photos being measured, or that can't be.
  measuring: HashSet<PhotoPath>,
  /// By `Size`.
  images: [Images; 3],
}

impl PhotoCache {
  pub fn new() -> Self {
    PhotoCache {
      shapes: HashMap::new(),
      measuring: HashSet::new(),
      // Twice as many pixels as points, for Retina screens.
      images: [
        // At up to about 0.6 and 2.5 MB each, and the window keeps a copy of those it has drawn.
        Images::new(480, 300),
        Images::new(960, 80),
        // The photo on screen, its neighbors, and one more, at up to about 25 MB each.
        Images::new(3000, 4),
      ],
    }
  }

  /// The photo's shape, which isn't turned, once it has been read.
  pub fn shape(&self, photo: &Photo) -> Option<Shape> {
    self.shapes.get(photo).copied()
  }

  pub fn add_shapes(&mut self, shapes: Vec<(PhotoPath, Shape)>) {
    self.shapes.extend(shapes);
  }

  /// Those whose shapes have to be read, and aren't being read yet. They count as being read from here on.
  pub fn start_measuring(&mut self, photos: &[PhotoPath]) -> Vec<PhotoPath> {
    let new = |photo: &&PhotoPath| !self.shapes.contains_key(*photo) && !self.measuring.contains(*photo);
    let new: Vec<PhotoPath> = photos.iter().filter(new).cloned().collect();
    self.measuring.extend(new.iter().cloned());
    new
  }

  /// The photo, if it has been read. Otherwise it's read in the background, and the owner is notified once it's there.
  /// `cache` finds this in its owner.
  pub fn image<T: 'static>(
    &mut self,
    photo: &Photo,
    size: Size,
    turns: Turns,
    cache: fn(&mut T) -> &mut PhotoCache,
    cx: &mut Context<T>,
  ) -> Option<Arc<RenderImage>> {
    self.images[size as usize].get(photo, size, turns, cache, cx)
  }

  /// The photo, only if it's already here.
  pub fn peek(&self, photo: &Photo, size: Size) -> Option<Arc<RenderImage>> {
    self.images[size as usize].peek(photo)
  }

  /// Called as the window begins drawing: see `Images`.
  pub fn begin_frame(&mut self) {
    self.images.iter_mut().for_each(Images::begin_frame);
  }

  /// Turns the photo further, and returns the images that are no longer drawn.
  #[must_use = "the window keeps its copies until they're dropped"]
  pub fn turn(&mut self, photo: &Photo, turns: Turns) -> Vec<Arc<RenderImage>> {
    let images = self.images.iter_mut();
    images.filter_map(|images| images.turn(photo, turns)).collect()
  }

  /// Forgets the images of these photos, so that they're read again, and returns those that are no longer drawn. Their
  /// shapes stay until there are new ones, so that the grid keeps its place.
  #[must_use = "the window keeps its copies until they're dropped"]
  pub fn forget_images(&mut self, photos: &HashSet<PhotoPath>) -> Vec<Arc<RenderImage>> {
    let images = self.images.iter_mut();
    images
      .flat_map(|images| photos.iter().filter_map(|photo| images.forget(photo)))
      .collect()
  }

  /// Has the photos that couldn't be read tried again.
  pub fn retry(&mut self) {
    self.images.iter_mut().for_each(Images::retry);
    self.measuring.clear();
  }

  /// The photos that have been read, and the version of each. A photo may be there several times.
  pub fn versions(&self) -> impl Iterator<Item = (&PhotoPath, Version)> {
    let shapes = self.shapes.iter().map(|(photo, shape)| (photo, shape.version));
    shapes.chain(self.images.iter().flat_map(Images::versions))
  }
}

/// Photos read at one size, keeping those used last.
struct Images {
  pixels: usize,
  capacity: usize,
  entries: HashMap<PhotoPath, Entry>,
  uses: u64,
  /// `uses` when the window last began drawing.
  frame: u64,
}

struct Entry {
  /// Nothing while it's being read, or if it can't be.
  image: Option<Arc<RenderImage>>,
  /// The file's when it was read. Nothing before that, or if it wasn't there.
  version: Option<Version>,
  /// `uses` when that began, which tells it from reading the same photo before or after.
  began: u64,
  /// How far it's turned.
  turns: Turns,
  used: u64,
}

impl Images {
  fn new(pixels: usize, capacity: usize) -> Self {
    Images {
      pixels,
      capacity,
      entries: HashMap::new(),
      frame: 0,
      uses: 0,
    }
  }

  /// The photo, if it has been read. Otherwise it's read in the background, and the owner is notified once it's
  /// there. `cache` finds what this is in, at this `size`, in its owner.
  fn get<T: 'static>(
    &mut self,
    photo: &Photo,
    size: Size,
    turns: Turns,
    cache: fn(&mut T) -> &mut PhotoCache,
    cx: &mut Context<T>,
  ) -> Option<Arc<RenderImage>> {
    self.uses += 1;
    if let Some(entry) = self.entries.get_mut(photo) {
      entry.used = self.uses;
      return entry.image.clone();
    }
    self.entries.insert(
      photo.to_owned(),
      Entry {
        image: None,
        version: None,
        began: self.uses,
        turns,
        used: self.uses,
      },
    );
    let began = self.uses;
    let (photo, pixels) = (photo.to_owned(), self.pixels);
    let file = photo.clone();
    let reading = cx.background_executor().spawn(async move {
      // First, so that a change in the meantime isn't missed.
      let version = Version::at(&file);
      let image = thumbs::load(file.as_ref(), pixels).map(|image| turned(image, turns));
      (version, image)
    });
    cx.spawn(async move |owner, cx| {
      let (version, image) = reading.await;
      let _ = owner.update(cx, |owner, cx| {
        let images = &mut cache(owner).images[size as usize];
        if let Some(entry) = images.entries.get_mut(&photo).filter(|entry| entry.began == began) {
          entry.version = version;
          // It may have been turned further in the meantime.
          entry.image = image.map(|image| turned(image, entry.turns - turns));
        }
        // The window keeps its own copy of what it has drawn until told otherwise.
        for image in images.evict() {
          cx.drop_image(image, None);
        }
        cx.notify();
      });
    })
    .detach();
    None
  }

  /// Forgets the photos that couldn't be read, so that they're tried again.
  fn retry(&mut self) {
    self.entries.retain(|_, entry| entry.image.is_some());
  }

  /// The photos that have been read, and the version of each.
  fn versions(&self) -> impl Iterator<Item = (&PhotoPath, Version)> {
    let entries = self.entries.iter();
    entries.filter_map(|(photo, entry)| Some((photo, entry.version?)))
  }

  /// Forgets the photo, so that it's read again, and returns the image that is no longer drawn.
  fn forget(&mut self, photo: &Photo) -> Option<Arc<RenderImage>> {
    self.entries.remove(photo)?.image
  }

  /// Turns the photo, if it's here, and returns the image that is no longer drawn.
  fn turn(&mut self, photo: &Photo, turns: Turns) -> Option<Arc<RenderImage>> {
    let entry = self.entries.get_mut(photo)?;
    entry.turns = entry.turns + turns;
    let old = entry.image.take()?;
    entry.image = Some(turned(old.clone(), turns));
    Some(old)
  }

  /// Called as the window begins drawing: what it uses from here on isn't forgotten before the next time, however many
  /// photos that is. Otherwise a big window would forget and read the same ones forever.
  fn begin_frame(&mut self) {
    self.frame = self.uses;
  }

  /// The photo, only if it's already here.
  fn peek(&self, photo: &Photo) -> Option<Arc<RenderImage>> {
    self.entries.get(photo)?.image.clone()
  }

  /// Forgets the photos used longest ago, past the capacity.
  fn evict(&mut self) -> Vec<Arc<RenderImage>> {
    let mut dropped = Vec::new();
    while self.entries.len() > self.capacity {
      let Some(oldest) = self
        .entries
        .iter()
        .filter(|(_, entry)| entry.used <= self.frame)
        .min_by_key(|(_, entry)| entry.used)
        .map(|(photo, _)| photo.clone())
      else {
        break;
      };
      dropped.extend(self.entries.remove(&oldest).and_then(|entry| entry.image));
    }
    dropped
  }
}

#[cfg(test)]
mod tests {
  use gpui_kit::AppContext as _;

  use super::*;

  #[::gpui::test]
  fn photos_are_kept_at_each_size_until_they_change(cx: &mut ::gpui::TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let photo = PhotoPath::from(directory.path().join("a.png").to_str().unwrap());
    let cache = cx.new(|_| PhotoCache::new());
    let get = |size, cx: &mut ::gpui::TestAppContext| {
      cache.update(cx, |cache, cx| {
        cache.image(&photo, size, Turns::Zero, |cache| cache, cx)
      });
      cx.run_until_parked();
      cache.read_with(cx, |cache, _| {
        let size = cache.peek(&photo, size)?.size(0);
        Some((size.width.0, size.height.0))
      })
    };
    let save = |width, height| image::RgbaImage::new(width, height).save(&photo).unwrap();
    // It isn't there, which isn't tried again before it's asked for.
    assert_eq!(get(Size::Small, cx), None);
    save(1200, 600);
    assert_eq!(get(Size::Small, cx), None);
    cache.update(cx, |cache, _| cache.retry());
    assert_eq!(get(Size::Small, cx), Some((480, 240)));
    assert_eq!(cache.read_with(cx, |cache, _| cache.peek(&photo, Size::Large)), None);
    assert_eq!(get(Size::Large, cx), Some((960, 480)));
    assert_eq!(cache.update(cx, |cache, _| cache.turn(&photo, Turns::Once)).len(), 2);
    assert_eq!(get(Size::Large, cx), Some((480, 960)));
    assert_eq!(cache.read_with(cx, |cache, _| cache.versions().count()), 2);

    save(100, 200);
    assert_eq!(get(Size::Small, cx), Some((240, 480)));
    let edited = HashSet::from([photo.clone()]);
    assert_eq!(cache.update(cx, |cache, _| cache.forget_images(&edited)).len(), 2);
    assert_eq!(get(Size::Small, cx), Some((100, 200)));
  }

  #[test]
  fn a_photo_is_measured_once_until_its_tried_again() {
    let mut cache = PhotoCache::new();
    let photos = ["/a", "/b"].map(PhotoPath::from);
    assert_eq!(cache.start_measuring(&photos[..1]), ["/a"]);
    assert_eq!(cache.start_measuring(&photos), ["/b"]);
    let version = Version {
      modified_at: 1,
      size: 1,
    };
    let shape = Shape {
      width: 3,
      height: 2,
      version,
    };
    cache.add_shapes(vec![(photos[0].clone(), shape)]);
    cache.retry();
    assert_eq!(cache.start_measuring(&photos), ["/b"]);
    assert_eq!(cache.shape(&photos[0]), Some(shape));
  }
}
