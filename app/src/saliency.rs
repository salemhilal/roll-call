//! What stands out in a photo, as Apple's Vision framework sees it.

use objc2::AnyThread;
use objc2::rc::{Retained, autoreleasepool};
use objc2_core_graphics::CGImage;
use objc2_core_video::{
  CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight,
  CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
  CVPixelBufferUnlockBaseAddress, kCVPixelFormatType_OneComponent32Float,
};
use objc2_foundation::{NSArray, NSDictionary};
use objc2_vision::{
  VNGenerateAttentionBasedSaliencyImageRequest, VNGenerateObjectnessBasedSaliencyImageRequest, VNImageRequestHandler,
  VNRequest, VNSaliencyImageObservation,
};

/// Vision's maps have 68 cells each way, but they're blurry: a quarter of that tells as much.
pub const CELLS: usize = 17;

/// How much each part of the picture draws the eye, and then how much of a subject is there: row by row from the top,
/// `CELLS` each way, up to 255. The first tells where subjects are, and the second how much space they take up.
pub fn saliency(image: &CGImage) -> Option<Vec<u8>> {
  // Threads other than the main one have no pool of their own.
  autoreleasepool(|_| {
    // SAFETY: there are no options to get wrong, and the requests are used on this thread only.
    let (attention, objects) = unsafe {
      let attention = VNGenerateAttentionBasedSaliencyImageRequest::new();
      let objects = VNGenerateObjectnessBasedSaliencyImageRequest::new();
      let handler =
        VNImageRequestHandler::initWithCGImage_options(VNImageRequestHandler::alloc(), image, &NSDictionary::new());
      let requests: [&VNRequest; 2] = [&attention, &objects];
      handler.performRequests_error(&NSArray::from_slice(&requests)).ok()?;
      (attention.results()?, objects.results()?)
    };
    let mut cells = map(attention.firstObject()?)?;
    cells.extend(map(objects.firstObject()?)?);
    Some(cells)
  })
}

fn map(found: Retained<VNSaliencyImageObservation>) -> Option<Vec<u8>> {
  // SAFETY: the buffer is only read while it's locked, and within its size.
  unsafe {
    let buffer: &CVPixelBuffer = &found.pixelBuffer();
    if CVPixelBufferGetPixelFormatType(buffer) != kCVPixelFormatType_OneComponent32Float
      || CVPixelBufferLockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly) != 0
    {
      return None;
    }
    let (width, height) = (CVPixelBufferGetWidth(buffer), CVPixelBufferGetHeight(buffer));
    let row = CVPixelBufferGetBytesPerRow(buffer);
    let start = CVPixelBufferGetBaseAddress(buffer).cast::<u8>().cast_const();
    let cells = (!start.is_null() && width >= CELLS && height >= CELLS).then(|| {
      shrink(width, height, |x, y| {
        start.add(y * row + x * 4).cast::<f32>().read_unaligned()
      })
    });
    CVPixelBufferUnlockBaseAddress(buffer, CVPixelBufferLockFlags::ReadOnly);
    cells
  }
}

/// The average of each cell. The values are at about 0 to 1.
fn shrink(width: usize, height: usize, value: impl Fn(usize, usize) -> f32) -> Vec<u8> {
  let mut cells = vec![(0.0, 0.0); CELLS * CELLS];
  for y in 0..height {
    for x in 0..width {
      let (sum, count) = &mut cells[y * CELLS / height * CELLS + x * CELLS / width];
      *sum += value(x, y);
      *count += 1.0;
    }
  }
  cells
    .into_iter()
    .map(|(sum, count)| (sum / count * 255.0).round() as u8)
    .collect()
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn averages_cells_and_keeps_them_in_range() {
    let cells = shrink(68, 68, |x, y| {
      if x < 4 && y < 2 {
        1.0
      } else if y >= 64 {
        1.2
      } else {
        -0.2
      }
    });
    assert_eq!((cells[0], cells[1], cells[CELLS]), (102, 0, 0));
    assert!(cells[CELLS * 16..].iter().all(|cell| *cell == 255));
  }
}
