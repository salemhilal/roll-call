//! What GPUI doesn't cover, from AppKit: the app's icon, the menu bar item and showing files in Finder.

use std::path::{Path, PathBuf};
use std::ptr::NonNull;

use anyhow::{Context, Result, anyhow, bail};
use block2::RcBlock;
use futures::channel::mpsc::UnboundedSender;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
  NSApplication, NSImage, NSMenu, NSMenuItem, NSPasteboard, NSPasteboardItem, NSPasteboardWriting, NSStatusBar,
  NSStatusItem, NSVariableStatusItemLength, NSView, NSWorkspace, NSWorkspaceDidMountNotification,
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

/// What the menu bar item asks for.
#[derive(Clone, Copy, Debug)]
pub enum MenuCommand {
  Search,
  Reindex,
  Quit,
}

define_class!(
  // SAFETY: NSObject has no subclassing requirements, and this type has no Drop.
  #[unsafe(super(NSObject))]
  #[thread_kind = MainThreadOnly]
  #[ivars = UnboundedSender<MenuCommand>]
  struct MenuTarget;

  impl MenuTarget {
    #[unsafe(method(search:))]
    fn search(&self, _: Option<&AnyObject>) {
      self.send(MenuCommand::Search);
    }

    #[unsafe(method(reindex:))]
    fn reindex(&self, _: Option<&AnyObject>) {
      self.send(MenuCommand::Reindex);
    }

    #[unsafe(method(quit:))]
    fn quit(&self, _: Option<&AnyObject>) {
      self.send(MenuCommand::Quit);
    }
  }
);

impl MenuTarget {
  fn send(&self, command: MenuCommand) {
    // Handled on GPUI's own turn: the menu may be open while GPUI is in the middle of an update.
    let _ = self.ivars().unbounded_send(command);
  }
}

/// The menu bar item. It stays while this lives.
pub struct MenuBarItem {
  item: Retained<NSStatusItem>,
  /// Menu items don't keep their target alive.
  _target: Retained<MenuTarget>,
}

impl MenuBarItem {
  pub fn new(commands: UnboundedSender<MenuCommand>) -> Result<Self> {
    let mtm = MainThreadMarker::new().context("the menu bar item needs the main thread")?;
    let target = MenuTarget::alloc(mtm).set_ivars(commands);
    // SAFETY: NSObject's init.
    let target: Retained<MenuTarget> = unsafe { msg_send![super(target), init] };
    let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    if let Some(button) = item.button(mtm) {
      let name = NSString::from_str("photo.stack");
      let label = NSString::from_str("Search photos");
      match NSImage::imageWithSystemSymbolName_accessibilityDescription(&name, Some(&label)) {
        Some(image) => button.setImage(Some(&image)),
        None => button.setTitle(&label),
      }
    }
    let menu = NSMenu::new(mtm);
    for (title, action) in [
      ("Search Photos…", sel!(search:)),
      ("Update Index Now", sel!(reindex:)),
      ("Quit", sel!(quit:)),
    ] {
      // SAFETY: the target implements each action.
      let entry = unsafe {
        let entry = NSMenuItem::initWithTitle_action_keyEquivalent(
          NSMenuItem::alloc(mtm),
          &NSString::from_str(title),
          Some(action),
          &NSString::new(),
        );
        entry.setTarget(Some(&target));
        entry
      };
      menu.addItem(&entry);
    }
    item.setMenu(Some(&menu));
    Ok(MenuBarItem { item, _target: target })
  }

  /// Where it is on screen (x, y, width, height, from the bottom left), or nothing if macOS isn't showing it.
  pub fn frame(&self) -> Option<(f64, f64, f64, f64)> {
    let window = self.item.button(MainThreadMarker::new()?)?.window()?;
    let frame = window.frame();
    let shown = self.item.isVisible() && window.isVisible();
    shown.then_some((frame.origin.x, frame.origin.y, frame.size.width, frame.size.height))
  }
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

/// Shows the files in Finder.
pub fn reveal(paths: &[String]) {
  let url = |path: &String| NSURL::fileURLWithPath(&NSString::from_str(path));
  let urls: Vec<_> = paths.iter().map(url).collect();
  NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&urls));
}

/// Shows what's in the folder in Finder, or where it is if it's a file.
pub fn open_folder(path: &str) {
  if Path::new(path).is_dir() {
    // Unlike opening its URL, this never launches anything, even if the folder is an app or a library.
    NSWorkspace::sharedWorkspace().selectFile_inFileViewerRootedAtPath(None, &NSString::from_str(path));
  } else {
    reveal(&[path.to_string()]);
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
