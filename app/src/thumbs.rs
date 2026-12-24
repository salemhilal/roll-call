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
  CGImageSource, kCGImageSourceCreateThumbnailFromImageAlways, kCGImageSourceCreateThumbnailWithTransform,
  kCGImageSourceThumbnailMaxPixelSize,
};

/// Photos read at one size, keeping those used last.
pub struct Images {
  pixels: usize,
  capacity: usize,
  entries: HashMap<String, Entry>,
  uses: u64,
}

struct Entry {
  /// Nothing while it's being read, or if it can't be.
  image: Option<Arc<RenderImage>>,
  used: u64,
}

impl Images {
  pub fn new(pixels: usize, capacity: usize) -> Self {
    Images {
      pixels,
      capacity,
      entries: HashMap::new(),
      uses: 0,
    }
  }

  /// The photo, if it has been read. Otherwise it's read in the background, and the owner is notified once it's
  /// there. `images` finds this cache in its owner.
  pub fn get<T: 'static>(
    &mut self,
    path: &str,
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
        used: self.uses,
      },
    );
    let (path, pixels) = (path.to_string(), self.pixels);
    let file = path.clone();
    let reading = cx
      .background_executor()
      .spawn(async move { load(Path::new(&file), pixels) });
    cx.spawn(async move |owner, cx| {
      let image = reading.await;
      let _ = owner.update(cx, |owner, cx| {
        let cache = images(owner);
        if let Some(entry) = cache.entries.get_mut(&path) {
          entry.image = image;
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

  /// Forgets the photos used longest ago, past the capacity.
  fn evict(&mut self) -> Vec<Arc<RenderImage>> {
    let mut dropped = Vec::new();
    while self.entries.len() > self.capacity {
      let Some(oldest) = self
        .entries
        .iter()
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
  // Alpha first in a little-endian word: blue, green, red, alpha in memory, as GPUI draws it.
  let info = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
  // SAFETY: the buffer holds w × h × 4 bytes and outlives the context, and the color space name is a documented one.
  let context = unsafe {
    let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB))?;
    CGBitmapContextCreate(pixels.as_mut_ptr().cast(), w, h, 8, w * 4, Some(&space), info)
  }?;
  let bounds = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w as f64, h as f64));
  CGContext::draw_image(Some(&context), bounds, Some(&image));
  drop(context);
  let buffer = image::RgbaImage::from_raw(w as u32, h as u32, pixels)?;
  Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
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
}
