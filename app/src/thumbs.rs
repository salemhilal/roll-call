//! Thumbnails, read with macOS's ImageIO: any format the system reads, upright, in sRGB. From Sequence's GPUI app.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use gpui_kit::{Context, RenderImage};
use objc2_core_foundation::{
  CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CFURL, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{
  CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo, kCGColorSpaceSRGB,
};
use objc2_image_io::{
  CGImageSource, kCGImagePropertyOrientation, kCGImagePropertyPixelHeight, kCGImagePropertyPixelWidth,
  kCGImageSourceCreateThumbnailFromImageAlways, kCGImageSourceCreateThumbnailWithTransform,
  kCGImageSourceThumbnailMaxPixelSize,
};

/// Photos read at one size, keeping those used last.
pub struct Images {
  pixels: usize,
  capacity: usize,
  entries: HashMap<String, Entry>,
  uses: u64,
  /// `uses` when the window last began drawing.
  frame: u64,
}

struct Entry {
  /// Nothing while it's being read, or if it can't be.
  image: Option<Arc<RenderImage>>,
  /// Quarter turns clockwise it's shown at.
  turns: u8,
  used: u64,
}

impl Images {
  pub fn new(pixels: usize, capacity: usize) -> Self {
    Images {
      pixels,
      capacity,
      entries: HashMap::new(),
      frame: 0,
      uses: 0,
    }
  }

  /// The photo, if it has been read. Otherwise it's read in the background, and the owner is notified once it's
  /// there. `images` finds this cache in its owner.
  pub fn get<T: 'static>(
    &mut self,
    path: &str,
    turns: u8,
    images: fn(&mut T) -> &mut Images,
    cx: &mut Context<T>,
  ) -> Option<Arc<RenderImage>> {
    self.uses += 1;
    if let Some(entry) = self.entries.get_mut(path) {
      entry.used = self.uses;
      return entry.image.clone();
    }
    self.entries.insert(
      path.to_string(),
      Entry {
        image: None,
        turns,
        used: self.uses,
      },
    );
    let (path, pixels) = (path.to_string(), self.pixels);
    let file = path.clone();
    let reading = cx
      .background_executor()
      .spawn(async move { Some(turned(load(Path::new(&file), pixels)?, turns)) });
    cx.spawn(async move |owner, cx| {
      let image = reading.await;
      let _ = owner.update(cx, |owner, cx| {
        let cache = images(owner);
        if let Some(entry) = cache.entries.get_mut(&path) {
          // It may have been turned further in the meantime.
          entry.image = image.map(|image| turned(image, (entry.turns + 4 - turns) % 4));
        }
        // The window keeps its own copy of what it has drawn until told otherwise.
        for image in cache.evict() {
          cx.drop_image(image, None);
        }
        cx.notify();
      });
    })
    .detach();
    None
  }

  /// Turns the photo, if it's here, and returns the image that is no longer drawn.
  pub fn turn(&mut self, path: &str, turns: u8) -> Option<Arc<RenderImage>> {
    let entry = self.entries.get_mut(path)?;
    entry.turns = (entry.turns + turns) % 4;
    let old = entry.image.take()?;
    entry.image = Some(turned(old.clone(), turns));
    Some(old)
  }

  /// Called as the window begins drawing: what it uses from here on isn't forgotten before the next time, however many
  /// photos that is. Otherwise a big window would forget and read the same ones forever.
  pub fn begin_frame(&mut self) {
    self.frame = self.uses;
  }

  /// The photo, only if it's already here.
  pub fn peek(&self, path: &str) -> Option<Arc<RenderImage>> {
    self.entries.get(path)?.image.clone()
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
        .map(|(path, _)| path.clone())
      else {
        break;
      };
      dropped.extend(self.entries.remove(&oldest).and_then(|entry| entry.image));
    }
    dropped
  }
}

/// The image after this many quarter turns clockwise.
fn turned(image: Arc<RenderImage>, turns: u8) -> Arc<RenderImage> {
  let size = image.size(0);
  let (width, height) = (size.width.0 as u32, size.height.0 as u32);
  let pixels = || image::RgbaImage::from_raw(width, height, image.as_bytes(0)?.to_vec());
  let turned = match turns % 4 {
    1 => pixels().map(|pixels| image::imageops::rotate90(&pixels)),
    2 => pixels().map(|pixels| image::imageops::rotate180(&pixels)),
    3 => pixels().map(|pixels| image::imageops::rotate270(&pixels)),
    _ => None,
  };
  match turned {
    Some(pixels) => Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])),
    None => image,
  }
}

/// The RAW formats rclip indexes.
const RAW: &[&str] = &[
  "3fr", "arw", "cr2", "cr3", "dng", "erf", "iiq", "mos", "mrw", "nef", "nrw", "orf", "pef", "raf", "rw2", "srw",
];
/// A camera's own preview is used from this size up, in pixels on its longest side.
const PREVIEW_ENOUGH: usize = 1000;

/// A photo at most `max` pixels on its longest side.
///
/// A RAW file is shown as the preview its camera saved in it, which has the look the photo was taken with (such as
/// black and white). macOS's own rendering ignores that look, and takes over ten times as long.
pub fn load(path: &Path, max: usize) -> Option<Arc<RenderImage>> {
  Some(Arc::new(RenderImage::new(vec![image::Frame::new(pixels(path, max)?)])))
}

/// The same, as pixels: blue, green, red, alpha in memory, as GPUI draws them.
pub fn pixels(path: &Path, max: usize) -> Option<image::RgbaImage> {
  let url = CFURL::from_file_path(path)?;
  // SAFETY: no options.
  let source = unsafe { CGImageSource::with_url(&url, None) }?;
  let raw = path
    .extension()
    .is_some_and(|extension| RAW.iter().any(|raw| extension.eq_ignore_ascii_case(raw)));
  let preview = if raw { read(&source, max, false) } else { None };
  let image = preview
    .filter(|image| CGImage::width(Some(image)).max(CGImage::height(Some(image))) >= max.min(PREVIEW_ENOUGH))
    .or_else(|| read(&source, max, true))?;
  let (w, h) = (CGImage::width(Some(&image)), CGImage::height(Some(&image)));
  if w == 0 || h == 0 {
    return None;
  }
  let mut pixels = vec![0u8; w * h * 4];
  // Alpha first in a little-endian word.
  let info = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
  // SAFETY: the buffer holds w × h × 4 bytes and outlives the context, and the color space name is a documented one.
  let context = unsafe {
    let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB))?;
    CGBitmapContextCreate(pixels.as_mut_ptr().cast(), w, h, 8, w * 4, Some(&space), info)
  }?;
  let bounds = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w as f64, h as f64));
  CGContext::draw_image(Some(&context), bounds, Some(&image));
  drop(context);
  image::RgbaImage::from_raw(w as u32, h as u32, pixels)
}

/// Width and height, upright, from the file's header.
pub fn size(path: &Path) -> Option<(u32, u32)> {
  let url = CFURL::from_file_path(path)?;
  // SAFETY: no options, and index 0 is the first image.
  let properties = unsafe { CGImageSource::with_url(&url, None)?.properties_at_index(0, None) }?;
  // SAFETY: image properties are keyed by strings.
  let properties: CFRetained<CFDictionary<CFString, CFType>> = unsafe { CFRetained::cast_unchecked(properties) };
  let number = |key: &CFString| properties.get(key)?.downcast_ref::<CFNumber>()?.as_f64();
  // SAFETY: constant strings.
  let (width, height, orientation) = unsafe {
    (
      number(kCGImagePropertyPixelWidth)?,
      number(kCGImagePropertyPixelHeight)?,
      number(kCGImagePropertyOrientation).unwrap_or(1.0),
    )
  };
  if width < 1.0 || height < 1.0 {
    return None;
  }
  // From 5 up, the photo is stored on its side.
  let (width, height) = if orientation >= 5.0 {
    (height, width)
  } else {
    (width, height)
  };
  Some((width as u32, height as u32))
}

/// The shape of each photo that can be read, on several threads: most of the time goes to waiting for the disk.
pub fn aspects(photos: &[String]) -> Vec<(String, f32)> {
  let measure = |photos: &[String]| -> Vec<(String, f32)> {
    photos
      .iter()
      .filter_map(|photo| {
        let (width, height) = size(Path::new(photo))?;
        Some((photo.clone(), width as f32 / height as f32))
      })
      .collect()
  };
  std::thread::scope(|scope| {
    let threads: Vec<_> = photos
      .chunks(photos.len().div_ceil(8).max(1))
      .map(|photos| scope.spawn(move || measure(photos)))
      .collect();
    threads
      .into_iter()
      .filter_map(|thread| thread.join().ok())
      .flatten()
      .collect()
  })
}

/// The file's first image, upright: rendered from its contents, or else the preview saved in it, if it has one.
fn read(source: &CGImageSource, max: usize, render: bool) -> Option<CFRetained<CGImage>> {
  let (size, yes, render) = (
    CFNumber::new_f64(max as f64),
    CFBoolean::new(true),
    CFBoolean::new(render),
  );
  // SAFETY: the documented option keys, with the value types they take; index 0 is the first image.
  unsafe {
    let options = CFDictionary::<CFString, CFType>::from_slices(
      &[
        kCGImageSourceCreateThumbnailFromImageAlways,
        kCGImageSourceCreateThumbnailWithTransform,
        kCGImageSourceThumbnailMaxPixelSize,
      ],
      &[render.as_ref(), yes.as_ref(), size.as_ref()],
    );
    let options: CFRetained<CFDictionary> = CFRetained::cast_unchecked(options);
    source.thumbnail_at_index(0, Some(&options))
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Prints how colorful a photo is at the grid's and the viewer's sizes: `PHOTO=… cargo test colorfulness -- --ignored`.
  #[test]
  #[ignore = "needs a photo"]
  fn colorfulness() {
    let photo = std::env::var("PHOTO").unwrap();
    for max in [480, 3000] {
      let image = load(Path::new(&photo), max).unwrap();
      let pixels = image.as_bytes(0).unwrap();
      let spread = |p: &[u8; 4]| u64::from(p[..3].iter().max().unwrap() - p[..3].iter().min().unwrap());
      let mean = pixels.as_chunks::<4>().0.iter().map(spread).sum::<u64>() as f64 / (pixels.len() / 4) as f64;
      println!("{max}: {:?}, mean color spread {mean:.2}", image.size(0));
    }
  }

  #[test]
  fn turns_clockwise() {
    let pixels = image::RgbaImage::from_fn(3, 2, |x, y| image::Rgba([x as u8, y as u8, 0, 255]));
    let image = Arc::new(RenderImage::new(vec![image::Frame::new(pixels)]));
    let first = |image: &RenderImage| image.as_bytes(0).unwrap()[..2].to_vec();
    let once = turned(image.clone(), 1);
    assert_eq!((once.size(0).width.0, once.size(0).height.0), (2, 3));
    // What was at the bottom left is now at the top left.
    assert_eq!(first(&once), [0, 1]);
    assert_eq!(first(&turned(image.clone(), 3)), [2, 0]);
    assert_eq!(turned(once, 3).as_bytes(0), image.as_bytes(0));
  }
}
