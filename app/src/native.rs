//! What GPUI doesn't cover, from AppKit: the app's icon, the clipboard and showing files in Finder.

use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, anyhow, bail};
use block2::RcBlock;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Imp, ProtocolObject, Sel};
use objc2::{AnyThread, MainThreadMarker, sel};
use objc2_app_kit::{
  NSAlert, NSAlertSecondButtonReturn, NSAlertStyle, NSApplication, NSApplicationTerminateReply, NSImage, NSPasteboard,
  NSPasteboardItem, NSPasteboardWriting, NSView, NSWorkspace, NSWorkspaceDidMountNotification,
  NSWorkspaceDidRenameVolumeNotification, NSWorkspaceDidUnmountNotification,
};
use objc2_foundation::{
  NSArray, NSData, NSNotification, NSNotificationCenter, NSProcessInfo, NSProcessInfoPowerStateDidChangeNotification,
  NSString, NSURL,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// The window's view, which GPUI draws in.
pub fn view(window: &impl HasWindowHandle) -> Result<Retained<NSView>> {
  let handle = window
    .window_handle()
    .map_err(|error| anyhow!("the window has no handle: {error}"))?;
  let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
    bail!("not an AppKit window");
  };
  // SAFETY: the handle has the window's view, which is there as long as the window is.
  unsafe { Retained::retain(handle.ns_view.as_ptr().cast()) }.context("the window has no view")
}

/// Gives the app its icon, in the Dock and when switching apps. Only a bundle would have it from its files.
pub fn set_icon() -> Result<()> {
  let mtm = MainThreadMarker::new().context("the icon needs the main thread")?;
  let data = NSData::with_bytes(include_bytes!("../icon/AppIcon.icns"));
  let icon = NSImage::initWithData(NSImage::alloc(), &data).context("the icon can't be read")?;
  // SAFETY: it's an image, and this is the main thread.
  unsafe { NSApplication::sharedApplication(mtm).setApplicationIconImage(Some(&icon)) };
  Ok(())
}

/// Shows the version and the credits, which macOS takes from the bundle.
pub fn show_about() {
  let Some(mtm) = MainThreadMarker::new() else { return };
  NSApplication::sharedApplication(mtm).orderFrontStandardAboutPanel(None);
}

/// Says why the app can't open, and waits until that's been read. It can also show the file that it's about in Finder.
/// The app mustn't be borrowed, because it goes on meanwhile.
pub fn explain_quitting(why: &str, file: Option<&Path>) {
  let Some(mtm) = MainThreadMarker::new() else { return };
  let alert = NSAlert::new(mtm);
  alert.setAlertStyle(NSAlertStyle::Critical);
  alert.setMessageText(&NSString::from_str("Photo search can't open"));
  alert.setInformativeText(&NSString::from_str(why));
  alert.addButtonWithTitle(&NSString::from_str("Quit"));
  if file.is_some() {
    alert.addButtonWithTitle(&NSString::from_str("Show in Finder"));
  }
  if alert.runModal() == NSAlertSecondButtonReturn
    && let Some(file) = file
  {
    reveal(&[file.to_string_lossy().into_owned()]);
  }
}

/// Whether the app shouldn't quit just now.
static IS_QUITTING_HELD: AtomicBool = AtomicBool::new(false);
/// Told when it's asked to anyway.
static HELD: OnceLock<UnboundedSender<()>> = OnceLock::new();

pub fn hold_quitting(is_held: bool) {
  IS_QUITTING_HELD.store(is_held, Ordering::Relaxed);
}

/// Tells when the app was asked to quit while that's held, by whatever does: the menu, the Dock, or logging out. GPUI
/// has no such thing, so this adds what AppKit asks to GPUI's delegate.
pub fn held_quits() -> Result<UnboundedReceiver<()>> {
  extern "C-unwind" fn should_terminate(_: &AnyObject, _: Sel, _: *mut AnyObject) -> NSApplicationTerminateReply {
    if !IS_QUITTING_HELD.load(Ordering::Relaxed) {
      return NSApplicationTerminateReply::TerminateNow;
    }
    if let Some(held) = HELD.get() {
      let _ = held.unbounded_send(());
    }
    NSApplicationTerminateReply::TerminateCancel
  }
  let mtm = MainThreadMarker::new().context("quitting needs the main thread")?;
  let delegate = NSApplication::sharedApplication(mtm)
    .delegate()
    .context("the app has no delegate")?;
  let delegate: &AnyObject = (*delegate).as_ref();
  let class: *const AnyClass = delegate.class();
  // SAFETY: the function has the arguments and the result that the types say, an NSUInteger from an object, a selector
  // and an object, which is what AppKit calls it with. If the class had one already, this would leave it.
  let is_added = unsafe {
    let should_terminate: Imp = std::mem::transmute::<
      extern "C-unwind" fn(&AnyObject, Sel, *mut AnyObject) -> NSApplicationTerminateReply,
      Imp,
    >(should_terminate);
    objc2::ffi::class_addMethod(
      class.cast_mut(),
      sel!(applicationShouldTerminate:),
      should_terminate,
      c"Q@:@".as_ptr(),
    )
  };
  if !is_added.as_bool() {
    bail!("GPUI has its own way to hold quitting now");
  }
  let (held, received) = unbounded();
  HELD.set(held).ok().context("someone else is told already")?;
  Ok(received)
}

/// Shows the files in Finder.
pub fn reveal(paths: &[impl AsRef<str>]) {
  let url = |path: &_| NSURL::fileURLWithPath(&NSString::from_str(AsRef::<str>::as_ref(path)));
  let urls: Vec<_> = paths.iter().map(url).collect();
  NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&urls));
}

/// Shows what's in the folder in Finder, or where it is if it's a file.
pub fn open_folder(path: &str) {
  if Path::new(path).is_dir() {
    // Unlike opening its URL, this never launches anything, even if the folder is an app or a library.
    NSWorkspace::sharedWorkspace().selectFile_inFileViewerRootedAtPath(None, &NSString::from_str(path));
  } else {
    reveal(&[path]);
  }
}

/// The clipboard. Tests have their own, so that they leave the user's alone.
pub fn clipboard() -> Retained<NSPasteboard> {
  if cfg!(test) {
    NSPasteboard::pasteboardWithName(&NSString::from_str("io.salem.rclip-mac.test"))
  } else {
    NSPasteboard::generalPasteboard()
  }
}

/// Changes whenever anything is copied, in any app.
pub fn clipboard_count() -> isize {
  clipboard().changeCount()
}

/// Copies JPEG files. For one, `picture` has what's in it, for apps that take pictures but not files.
pub fn copy_jpegs(files: &[PathBuf], picture: Option<&[u8]>) -> bool {
  let items: Vec<_> = files
    .iter()
    .map(|file| {
      let item = NSPasteboardItem::new();
      let url = NSURL::fileURLWithPath(&NSString::from_str(&file.to_string_lossy()));
      if let Some(url) = url.absoluteString() {
        item.setString_forType(&url, &NSString::from_str("public.file-url"));
      }
      if let Some(picture) = picture {
        item.setData_forType(&NSData::with_bytes(picture), &NSString::from_str("public.jpeg"));
      }
      ProtocolObject::<dyn NSPasteboardWriting>::from_retained(item)
    })
    .collect();
  let clipboard = clipboard();
  clipboard.clearContents();
  clipboard.writeObjects(&NSArray::from_retained_slice(&items))
}

pub fn is_low_power() -> bool {
  NSProcessInfo::processInfo().isLowPowerModeEnabled()
}

/// Calls this whenever Low Power Mode is turned on or off, on any thread, for as long as the app runs.
pub fn on_low_power_change(changed: impl Fn() + Send + Sync + 'static) {
  // SAFETY: a constant string.
  let name = unsafe { NSProcessInfoPowerStateDidChangeNotification };
  observe(&NSNotificationCenter::defaultCenter(), name, changed);
}

/// Calls this whenever a drive is plugged in, ejected or renamed, for as long as the app runs.
pub fn on_drives_change(changed: impl Fn() + Send + Sync + Clone + 'static) {
  // SAFETY: constant strings.
  let names = unsafe {
    [
      NSWorkspaceDidMountNotification,
      NSWorkspaceDidUnmountNotification,
      NSWorkspaceDidRenameVolumeNotification,
    ]
  };
  for name in names {
    observe(
      &NSWorkspace::sharedWorkspace().notificationCenter(),
      name,
      changed.clone(),
    );
  }
}

fn observe(center: &NSNotificationCenter, name: &NSString, changed: impl Fn() + Send + Sync + 'static) {
  let block = RcBlock::new(move |_: NonNull<NSNotification>| changed());
  // SAFETY: the block may be called on any thread.
  let observer = unsafe { center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &block) };
  // Dropping it would leave the notification center with it anyway: only removing it ends it.
  drop(observer);
}

/// Whether the Mac is set to move things on screen less.
pub fn reduces_motion() -> bool {
  NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}
