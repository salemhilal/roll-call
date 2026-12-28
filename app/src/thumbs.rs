//! Thumbnails, read with macOS's ImageIO: any format the system reads, upright, in sRGB. From Sequence's GPUI app.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context as _, Result, ensure};
use gpui_kit::RenderImage;
use objc2_core_foundation::{
  CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType, CFURL, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{
  CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo,
  CGImageByteOrderInfo, kCGColorSpaceSRGB,
};
use objc2_image_io::{
  CGImageDestination, CGImageSource, kCGImageDestinationLossyCompressionQuality, kCGImagePropertyExifDictionary,
  kCGImagePropertyExifExposureTime, kCGImagePropertyOrientation, kCGImagePropertyPixelHeight,
  kCGImagePropertyPixelWidth, kCGImageSourceCreateThumbnailFromImageAlways, kCGImageSourceCreateThumbnailWithTransform,
  kCGImageSourceThumbnailMaxPixelSize,
};

use crate::facts::Version;
use crate::paths::PhotoPath;
use crate::threads;
use crate::turns::Turns;
use crate::upright::Tag;

/// The image, turned.
pub fn turned(image: Arc<RenderImage>, turns: Turns) -> Arc<RenderImage> {
  if turns == Turns::Zero {
    return image;
  }
  let size = image.size(0);
  let (width, height) = (size.width.0 as u32, size.height.0 as u32);
  let pixels = image.as_bytes(0).map(<[u8]>::to_vec);
  match pixels.and_then(|pixels| image::RgbaImage::from_raw(width, height, pixels)) {
    Some(pixels) => Arc::new(RenderImage::new(vec![image::Frame::new(rotated(pixels, turns))])),
    None => image,
  }
}

/// Whether the image has colors. One without may have a slight cast, as scans do, and noise.
pub fn is_color(image: &RenderImage) -> bool {
  /// How far apart a pixel's red, green and blue are if it has a color, out of 255.
  const COLORED: u8 = 24;
  /// About how many pixels to look at, and how many of those have a color at least, if the image does.
  const SAMPLES: usize = 10_000;
  const ENOUGH: usize = SAMPLES / 200;
  let pixels = image.as_bytes(0).unwrap_or_default().as_chunks::<4>().0;
  // Not a round number, which would look at the same few columns of every row.
  let step = (pixels.len() / SAMPLES).max(1) | 1;
  let is_colored = |pixel: &&[u8; 4]| {
    let [blue, green, red, _] = **pixel;
    blue.max(green).max(red) - blue.min(green).min(red) >= COLORED
  };
  let samples = pixels.iter().step_by(step);
  let enough = ENOUGH.min(samples.len() / 200).max(1);
  samples.filter(is_colored).take(enough).count() == enough
}

pub fn rotated(pixels: image::RgbaImage, turns: Turns) -> image::RgbaImage {
  match turns {
    Turns::Zero => pixels,
    Turns::Once => image::imageops::rotate90(&pixels),
    Turns::Twice => image::imageops::rotate180(&pixels),
    Turns::Thrice => image::imageops::rotate270(&pixels),
  }
}

/// The RAW formats rclip indexes.
const RAW: &[&str] = &[
  "3fr", "arw", "cr2", "cr3", "dng", "erf", "iiq", "mos", "mrw", "nef", "nrw", "orf", "pef", "raf", "rw2", "srw",
];
/// A camera's own preview is used from this size up, in pixels on its longest side.
const PREVIEW_ENOUGH: usize = 1000;
const JPEG_QUALITY: f64 = 0.85;

/// A photo at most `max` pixels on its longest side.
///
/// A RAW file is shown as the preview its camera saved in it, which has the look the photo was taken with (such as
/// black and white). macOS's own rendering ignores that look, and takes over ten times as long.
pub fn load(path: &Path, max: usize) -> Option<Arc<RenderImage>> {
  Some(Arc::new(RenderImage::new(vec![image::Frame::new(pixels(path, max)?)])))
}

/// The same, as pixels: blue, green, red, alpha in memory, as GPUI draws them.
pub fn pixels(path: &Path, max: usize) -> Option<image::RgbaImage> {
  read_pixels(path, max, max.min(PREVIEW_ENOUGH))
}

/// Saves the photo as a JPEG at most `max` pixels on its longest side, turned. A smaller
/// photo stays its size. Nothing about the photo is in it but the picture: no place, camera or date.
pub fn save_jpeg(path: &Path, max: Option<usize>, turns: Turns, to: &Path) -> Result<()> {
  let (width, height) = size(path).context("can't be read")?;
  let longest = width.max(height) as usize;
  let max = max.unwrap_or(longest).min(longest);
  // A camera's preview only if it's as big as asked. One of the whole photo can be a little smaller than the RAW.
  let mut pixels = read_pixels(path, max, max.min(longest * 9 / 10)).context("can't be read")?;
  // JPEGs have no transparency: what was see-through becomes white.
  for [blue, green, red, alpha] in pixels.as_chunks_mut::<4>().0 {
    let white = 255 - *alpha;
    for color in [blue, green, red] {
      *color = color.saturating_add(white);
    }
    *alpha = 255;
  }
  let mut pixels = rotated(pixels, turns);
  let image = image(&mut pixels).context("no memory for it")?;
  let url = CFURL::from_file_path(to).context("not a path")?;
  let quality = CFNumber::new_f64(JPEG_QUALITY);
  // SAFETY: the type is a documented one, and the option's key takes a number.
  let saved = unsafe {
    let options =
      CFDictionary::<CFString, CFType>::from_slices(&[kCGImageDestinationLossyCompressionQuality], &[quality.as_ref()]);
    let options: CFRetained<CFDictionary> = CFRetained::cast_unchecked(options);
    let file = CGImageDestination::with_url(&url, &CFString::from_static_str("public.jpeg"), 1, None)
      .context("can't write there")?;
    file.add_image(&image, Some(&options));
    file.finalize()
  };
  ensure!(saved, "can't be saved as a JPEG");
  Ok(())
}

/// A photo's pixels. A RAW file's preview will do if it has `enough` on its longest side.
fn read_pixels(path: &Path, max: usize, enough: usize) -> Option<image::RgbaImage> {
  let url = CFURL::from_file_path(path)?;
  // SAFETY: no options.
  let source = unsafe { CGImageSource::with_url(&url, None) }?;
  let raw = path
    .extension()
    .is_some_and(|extension| RAW.iter().any(|raw| extension.eq_ignore_ascii_case(raw)));
  let preview = if raw { read(&source, max, false) } else { None };
  let image = preview
    .filter(|image| CGImage::width(Some(image)).max(CGImage::height(Some(image))) >= enough)
    .or_else(|| read(&source, max, true))?;
  let (w, h) = (CGImage::width(Some(&image)), CGImage::height(Some(&image)));
  if w == 0 || h == 0 {
    return None;
  }
  let mut pixels = vec![0u8; w * h * 4];
  let context = bitmap(&mut pixels, w, h)?;
  let bounds = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(w as f64, h as f64));
  CGContext::draw_image(Some(&context), bounds, Some(&image));
  drop(context);
  image::RgbaImage::from_raw(w as u32, h as u32, pixels)
}

/// A copy of these pixels as macOS has images.
pub fn image(pixels: &mut image::RgbaImage) -> Option<CFRetained<CGImage>> {
  let (width, height) = pixels.dimensions();
  let context = bitmap(pixels, width as usize, height as usize)?;
  CGBitmapContextCreateImage(Some(&context))
}

/// For drawing into these pixels, which have to outlive it.
fn bitmap(pixels: &mut [u8], w: usize, h: usize) -> Option<CFRetained<CGContext>> {
  assert_eq!(pixels.len(), w * h * 4);
  // Alpha first in a little-endian word.
  let info = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
  // SAFETY: the buffer holds w × h × 4 bytes and the callers keep it, and the color space name is a documented one.
  unsafe {
    let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB))?;
    CGBitmapContextCreate(pixels.as_mut_ptr().cast(), w, h, 8, w * 4, Some(&space), info)
  }
}

fn properties(path: &Path) -> Option<CFRetained<CFDictionary<CFString, CFType>>> {
  let url = CFURL::from_file_path(path)?;
  // SAFETY: no options, and index 0 is the first image.
  let properties = unsafe { CGImageSource::with_url(&url, None)?.properties_at_index(0, None) }?;
  // SAFETY: image properties are keyed by strings.
  Some(unsafe { CFRetained::cast_unchecked(properties) })
}

/// What the file says about which way up the photo is. Cameras tell how long they exposed it, and scanners don't.
pub fn tag(path: &Path) -> Tag {
  let Some(properties) = properties(path) else {
    return Tag::None;
  };
  // SAFETY: constant strings.
  let (orientation, exif, exposure) = unsafe {
    (
      kCGImagePropertyOrientation,
      kCGImagePropertyExifDictionary,
      kCGImagePropertyExifExposureTime,
    )
  };
  let orientation = properties
    .get(orientation)
    .and_then(|value| value.downcast_ref::<CFNumber>()?.as_i32());
  let exif = properties
    .get(exif)
    .and_then(|value| value.downcast::<CFDictionary>().ok());
  let is_from_camera = exif.is_some_and(|exif| {
    // SAFETY: it's keyed by strings, as all image properties are.
    let exif: CFRetained<CFDictionary<CFString, CFType>> = unsafe { CFRetained::cast_unchecked(exif) };
    exif.get(exposure).is_some()
  });
  Tag::new(orientation.and_then(|value| u32::try_from(value).ok()), is_from_camera)
}

/// Width and height, upright, and the version of the file that they're from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
  pub width: u32,
  pub height: u32,
  pub version: Version,
}

/// Width and height, upright, from the file's header.
pub fn size(path: &Path) -> Option<(u32, u32)> {
  let properties = properties(path)?;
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
pub fn shapes(photos: &[PhotoPath]) -> Vec<(PhotoPath, Shape)> {
  let shapes = threads::read(photos, 8, |photo| {
    // First, so that a change in the meantime isn't missed.
    let version = Version::at(photo)?;
    let (width, height) = size(photo.as_ref())?;
    Some(Shape { width, height, version })
  });
  let shapes = photos.iter().zip(shapes);
  shapes
    .filter_map(|(photo, shape)| Some((photo.clone(), shape?)))
    .collect()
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
  fn tells_color_from_black_and_white() {
    let is_color = |pixel: fn(u32, u32) -> [u8; 3]| {
      let pixels = image::RgbaImage::from_fn(900, 600, |x, y| {
        let [blue, green, red] = pixel(x, y);
        image::Rgba([blue, green, red, 255])
      });
      is_color(&RenderImage::new(vec![image::Frame::new(pixels)]))
    };
    assert!(!is_color(|x, _| [(x / 4) as u8; 3]));
    // A scan with a cast, and specks of noise.
    assert!(!is_color(|x, y| if x % 60 == 0 && y % 60 == 0 {
      [0, 0, 200]
    } else {
      [90, 98, 104]
    }));
    assert!(is_color(|_, _| [40, 90, 160]));
    // Only a small thing has a color.
    assert!(is_color(|x, y| if x < 90 && y < 60 { [0, 0, 200] } else { [90; 3] }));
  }

  #[test]
  fn turns_clockwise() {
    let pixels = image::RgbaImage::from_fn(3, 2, |x, y| image::Rgba([x as u8, y as u8, 0, 255]));
    let image = Arc::new(RenderImage::new(vec![image::Frame::new(pixels)]));
    let first = |image: &RenderImage| image.as_bytes(0).unwrap()[..2].to_vec();
    let once = turned(image.clone(), Turns::Once);
    assert_eq!((once.size(0).width.0, once.size(0).height.0), (2, 3));
    // What was at the bottom left is now at the top left.
    assert_eq!(first(&once), [0, 1]);
    assert_eq!(first(&turned(image.clone(), Turns::Thrice)), [2, 0]);
    assert_eq!(turned(once, Turns::Thrice).as_bytes(0), image.as_bytes(0));
  }
}
