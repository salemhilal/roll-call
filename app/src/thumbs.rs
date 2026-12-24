//! Thumbnails, read with macOS's ImageIO: any format the system reads, upright, in sRGB. From Sequence's GPUI app.

use std::path::Path;
use std::sync::Arc;

use gpui_kit::RenderImage;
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

/// A photo at most `max` pixels on its longest side.
pub fn load(path: &Path, max: f64) -> Option<Arc<RenderImage>> {
  let url = CFURL::from_file_path(path)?;
  // SAFETY: no options.
  let source = unsafe { CGImageSource::with_url(&url, None) }?;
  let (size, yes) = (CFNumber::new_f64(max), CFBoolean::new(true));
  // SAFETY: the documented option keys, with the value types they take; index 0 is the first image.
  let image = unsafe {
    let options = CFDictionary::<CFString, CFType>::from_slices(
      &[
        kCGImageSourceCreateThumbnailFromImageAlways,
        kCGImageSourceCreateThumbnailWithTransform,
        kCGImageSourceThumbnailMaxPixelSize,
      ],
      &[yes.as_ref(), yes.as_ref(), size.as_ref()],
    );
    let options: CFRetained<CFDictionary> = CFRetained::cast_unchecked(options);
    source.thumbnail_at_index(0, Some(&options))
  }?;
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
