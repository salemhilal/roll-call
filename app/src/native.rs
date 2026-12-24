//! What GPUI doesn't cover, from AppKit: the menu bar item and Quick Look.

use std::cell::RefCell;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use futures::channel::mpsc::UnboundedSender;
use gpui_kit::Window;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, NSObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
  NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem, NSVariableStatusItemLength, NSView, NSWorkspace,
};
use objc2_foundation::{NSArray, NSString, NSURL};
use objc2_quick_look_ui::QLPreviewPanel;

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

/// Shows the file in Finder.
pub fn reveal(path: &str) {
  let url = NSURL::fileURLWithPath(&NSString::from_str(path));
  NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
}

define_class!(
  // SAFETY: NSObject has no subclassing requirements, and this type has no Drop.
  #[unsafe(super(NSObject))]
  #[thread_kind = MainThreadOnly]
  #[ivars = RefCell<Vec<PathBuf>>]
  struct Previews;

  impl Previews {
    #[unsafe(method(numberOfPreviewItemsInPreviewPanel:))]
    fn count(&self, _: Option<&AnyObject>) -> isize {
      self.ivars().borrow().len() as isize
    }

    #[unsafe(method_id(previewPanel:previewItemAtIndex:))]
    fn item(&self, _: Option<&AnyObject>, index: isize) -> Option<Retained<NSURL>> {
      let paths = self.ivars().borrow();
      let path = usize::try_from(index).ok().and_then(|index| paths.get(index));
      path.map(|path| NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy())))
    }
  }
);

thread_local! {
  static PREVIEWS: RefCell<Option<Retained<Previews>>> = const { RefCell::new(None) };
}

/// The panel asks the front window's responder chain for a controller. GPUI owns that window's class, so
/// [`prepare_window`] adds these three methods to it.
extern "C-unwind" fn accepts(_: &AnyObject, _: Sel, _: Option<&AnyObject>) -> Bool {
  Bool::YES
}

extern "C-unwind" fn begin(_: &AnyObject, _: Sel, panel: &AnyObject) {
  PREVIEWS.with_borrow(|previews| {
    // SAFETY: the panel takes any object with the data source's methods, which `Previews` has.
    let () = unsafe { msg_send![panel, setDataSource: previews.as_deref()] };
  });
}

extern "C-unwind" fn end(_: &AnyObject, _: Sel, panel: &AnyObject) {
  // SAFETY: the data source may be nil.
  let () = unsafe { msg_send![panel, setDataSource: None::<&AnyObject>] };
}

/// Lets this window control Quick Look. Doing it again is harmless.
pub fn prepare_window(window: &Window) -> Result<()> {
  use raw_window_handle::{HasWindowHandle, RawWindowHandle};
  let handle = HasWindowHandle::window_handle(window).map_err(|error| anyhow::anyhow!("{error}"))?;
  let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
    bail!("not an AppKit window")
  };
  // SAFETY: GPUI's view is alive while its window is, and this runs on the main thread. The functions' signatures
  // match the type encodings.
  unsafe {
    let view: &NSView = handle.ns_view.cast().as_ref();
    let native = view.window().context("the view has no window")?;
    let class = std::ptr::from_ref::<AnyClass>(AsRef::<AnyObject>::as_ref(&*native).class()).cast_mut();
    objc2::ffi::class_addMethod(
      class,
      sel!(acceptsPreviewPanelControl:),
      std::mem::transmute::<extern "C-unwind" fn(&AnyObject, Sel, Option<&AnyObject>) -> Bool, Imp>(accepts),
      c"B@:@".as_ptr(),
    );
    objc2::ffi::class_addMethod(
      class,
      sel!(beginPreviewPanelControl:),
      std::mem::transmute::<extern "C-unwind" fn(&AnyObject, Sel, &AnyObject), Imp>(begin),
      c"v@:@".as_ptr(),
    );
    objc2::ffi::class_addMethod(
      class,
      sel!(endPreviewPanelControl:),
      std::mem::transmute::<extern "C-unwind" fn(&AnyObject, Sel, &AnyObject), Imp>(end),
      c"v@:@".as_ptr(),
    );
  }
  Ok(())
}

/// Opens Quick Look on `paths` at `index`, or closes it if it's open.
pub fn toggle_quick_look(paths: Vec<PathBuf>, index: usize) {
  let Some(mtm) = MainThreadMarker::new() else { return };
  let previews = Previews::alloc(mtm).set_ivars(RefCell::new(paths));
  // SAFETY: NSObject's init.
  let previews: Retained<Previews> = unsafe { msg_send![super(previews), init] };
  PREVIEWS.set(Some(previews));
  // SAFETY: plain calls on the main thread.
  unsafe {
    let Some(panel) = QLPreviewPanel::sharedPreviewPanel(mtm) else {
      return;
    };
    if panel.isVisible() {
      panel.orderOut(None);
      return;
    }
    panel.makeKeyAndOrderFront(None);
    panel.updateController();
    panel.setCurrentPreviewItemIndex(index as isize);
  }
}
