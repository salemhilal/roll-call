//! What covers the window while photos are dragged over it. It's made of AppKit's views, over GPUI's, because GPUI
//! can't blur what it has drawn.

use anyhow::{Context, Result};
use objc2::rc::Retained;
use objc2::runtime::NSObjectProtocol;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
  NSAutoresizingMaskOptions, NSColor, NSFont, NSTextField, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
  NSVisualEffectState, NSVisualEffectView, NSWindowStyleMask,
};
use objc2_core_foundation::{CFData, CFRetained};
use objc2_core_text::{CTFont, CTFontManagerCreateFontDescriptorFromData};
use objc2_foundation::{NSNumber, NSObjectNSKeyValueCoding, NSPoint, NSRect, NSSize, NSString};
use objc2_quartz_core::{CALayer, kCACornerCurveContinuous};
use raw_window_handle::HasWindowHandle;

use crate::native;
use crate::style::{BLUE, BLUE_BACK, FONT_FILE, INK};

/// How far the photos are blurred, in points. AppKit's own blur is about 30, which leaves nothing of them.
const BLUR: f64 = 5.0;
/// How much of the blue covers them.
const TINT: f64 = 0.28;
const BORDER: f64 = 2.0;
const TEXT: f64 = 15.0;
/// Around the text.
const PADDING: NSSize = NSSize::new(18.0, 10.0);
/// macOS 27's corners, in case it won't say.
const CORNERS: f64 = 16.0;

define_class!(
  // SAFETY: NSVisualEffectView can be subclassed, and this type has no Drop.
  #[unsafe(super(NSVisualEffectView))]
  #[thread_kind = MainThreadOnly]
  struct Blur;

  impl Blur {
    #[unsafe(method(updateLayer))]
    fn update_layer(&self) {
      // SAFETY: NSVisualEffectView's own.
      let _: () = unsafe { msg_send![super(self), updateLayer] };
      if let Some(layer) = self.layer() {
        only_blur(&layer);
      }
    }
  }
);

/// Leaves out the material's gray, and blurs less than it does. If a later macOS makes it up differently, it just looks
/// more like AppKit's own.
fn only_blur(layer: &CALayer) {
  // SAFETY: its layers aren't changed meanwhile.
  let layers = unsafe { layer.sublayers() };
  for layer in layers.iter().flatten() {
    let filters = layer
      .filters()
      .map(|filters| filters.description().to_string())
      .unwrap_or_default();
    if filters.contains("gaussianBlur") {
      let path = NSString::from_str("filters.gaussianBlur.inputRadius");
      // SAFETY: the filter is there, and takes a number.
      unsafe { layer.setValue_forKeyPath(Some(&NSNumber::new_f64(BLUR)), &path) };
    } else if layer.backgroundColor().is_some() {
      layer.setHidden(true);
    }
    only_blur(&layer);
  }
}

pub struct DropHint {
  /// Everything else is in it.
  cover: Retained<NSView>,
  /// The blue, with the border.
  tint: Retained<NSView>,
  label: Retained<NSView>,
  text: Retained<NSTextField>,
  /// What it says while it's shown.
  shown: Option<String>,
}

impl DropHint {
  /// Hidden until it has something to say.
  pub fn new(window: &impl HasWindowHandle) -> Result<Self> {
    let mtm = MainThreadMarker::new().context("windows need the main thread")?;
    let under = native::view(window)?;
    let bounds = under.bounds();
    let fills = NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable;
    let view = || {
      let view = NSView::initWithFrame(NSView::alloc(mtm), bounds);
      view.setAutoresizingMask(fills);
      view.setWantsLayer(true);
      view
    };
    // SAFETY: NSVisualEffectView's init.
    let blur: Retained<Blur> = unsafe { msg_send![Blur::alloc(mtm), initWithFrame: bounds] };
    blur.setAutoresizingMask(fills);
    blur.setMaterial(NSVisualEffectMaterial::HUDWindow);
    blur.setBlendingMode(NSVisualEffectBlendingMode::WithinWindow);
    blur.setState(NSVisualEffectState::Active);

    let (cover, tint, label) = (view(), view(), view());
    paint(&tint, color(BLUE, TINT), BORDER);
    paint(&label, color(BLUE_BACK, 1.0), 1.0);
    // It stays in the middle.
    label.setAutoresizingMask(
      NSAutoresizingMaskOptions::ViewMinXMargin
        | NSAutoresizingMaskOptions::ViewMaxXMargin
        | NSAutoresizingMaskOptions::ViewMinYMargin
        | NSAutoresizingMaskOptions::ViewMaxYMargin,
    );
    let text = NSTextField::labelWithString(&NSString::new(), mtm);
    text.setFont(font().as_deref());
    text.setTextColor(Some(&color(INK, 1.0)));
    label.addSubview(&text);
    cover.addSubview(&blur);
    cover.addSubview(&tint);
    cover.addSubview(&label);
    cover.setHidden(true);
    under.addSubview(&cover);
    Ok(DropHint {
      cover,
      tint,
      label,
      text,
      shown: None,
    })
  }

  /// Covers the window with this, or nothing.
  pub fn show(&mut self, hint: Option<String>) {
    if hint == self.shown {
      return;
    }
    if let Some(hint) = &hint {
      self.text.setStringValue(&NSString::from_str(hint));
      self.text.sizeToFit();
      let text = self.text.frame().size;
      let size = NSSize::new(
        (text.width + 2.0 * PADDING.width).ceil(),
        (text.height + 2.0 * PADDING.height).ceil(),
      );
      self.text.setFrameOrigin(NSPoint::new(PADDING.width, PADDING.height));
      let around = self.cover.bounds().size;
      let origin = NSPoint::new(
        ((around.width - size.width) / 2.0).round(),
        ((around.height - size.height) / 2.0).round(),
      );
      self.label.setFrame(NSRect::new(origin, size));
      if let Some(layer) = self.tint.layer() {
        layer.setCornerRadius(corners(&self.cover));
        // SAFETY: a constant string.
        layer.setCornerCurve(unsafe { kCACornerCurveContinuous });
      }
    }
    self.cover.setHidden(hint.is_none());
    self.shown = hint;
  }
}

impl Drop for DropHint {
  fn drop(&mut self) {
    self.cover.removeFromSuperview();
  }
}

fn paint(view: &NSView, fill: Retained<NSColor>, border: f64) {
  if let Some(layer) = view.layer() {
    layer.setBackgroundColor(Some(&fill.CGColor()));
    layer.setBorderColor(Some(&color(BLUE, 1.0).CGColor()));
    layer.setBorderWidth(border);
  }
}

fn color(rgb: u32, alpha: f64) -> Retained<NSColor> {
  let part = |shift: u32| f64::from((rgb >> shift) & 0xff) / 255.0;
  NSColor::colorWithSRGBRed_green_blue_alpha(part(16), part(8), part(0), alpha)
}

/// The app's font, which is only known to GPUI otherwise.
fn font() -> Option<Retained<NSFont>> {
  let data = CFData::from_static_bytes(FONT_FILE);
  // SAFETY: there's no matrix.
  let font = unsafe {
    let descriptor = CTFontManagerCreateFontDescriptorFromData(&data)?;
    CTFont::with_font_descriptor(&descriptor, TEXT, std::ptr::null())
  };
  // SAFETY: a CTFont is an NSFont too, and this takes over the reference to it.
  unsafe { Retained::from_raw(CFRetained::into_raw(font).as_ptr().cast()) }
}

/// The radius of the window's corners. There's no public way to ask, and it differs between versions of macOS.
fn corners(view: &NSView) -> f64 {
  let Some(window) = view.window() else { return CORNERS };
  if window.styleMask().contains(NSWindowStyleMask::FullScreen) {
    0.0
  } else if window.respondsToSelector(sel!(_cornerRadius)) {
    // SAFETY: it's there, and returns a CGFloat.
    unsafe { msg_send![&window, _cornerRadius] }
  } else {
    CORNERS
  }
}
