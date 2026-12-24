//! What GPUI doesn't cover, from AppKit: the menu bar item and showing files in Finder.

use anyhow::{Context, Result};
use futures::channel::mpsc::UnboundedSender;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem, NSVariableStatusItemLength, NSWorkspace};
use objc2_foundation::{NSArray, NSString, NSURL};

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

/// Shows the files in Finder.
pub fn reveal(paths: &[String]) {
  let url = |path: &String| NSURL::fileURLWithPath(&NSString::from_str(path));
  let urls: Vec<_> = paths.iter().map(url).collect();
  NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&urls));
}

/// Whether the Mac is set to move things on screen less.
pub fn reduces_motion() -> bool {
  NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}
