//! Photos dragged from apps that promise files rather than have them, such as Apple Photos: once dropped, they write
//! them where they're told to. GPUI only takes drags of files, so these go to a view of our own over its view.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, anyhow, bail};
use block2::RcBlock;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
  NSAutoresizingMaskOptions, NSDragOperation, NSDraggingInfo, NSFilePromiseReceiver, NSPasteboard, NSView, NSWorkspace,
};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSOperationQueue, NSPoint, NSRect, NSString, NSURL};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use tempfile::TempDir;

use crate::engine;

/// What happens with promised photos.
pub enum Promised {
  /// This many are over the window.
  Over(usize),
  /// They left it.
  Left,
  /// They were dropped, and are being written. Later drops have higher numbers.
  Dropped(u64),
  /// All of that drop were written, or couldn't be.
  Written(u64, Result<Files>),
}

/// The files of one drop, which are there as long as the folder is.
#[derive(Debug)]
pub struct Files {
  pub photos: Vec<String>,
  pub folder: TempDir,
}

struct Target {
  sender: UnboundedSender<Promised>,
  queue: Retained<NSOperationQueue>,
  drops: Cell<u64>,
  /// What the drag that's over the window would do.
  operation: Cell<NSDragOperation>,
}

define_class!(
  // SAFETY: NSView can be subclassed, and this type has no Drop.
  #[unsafe(super(NSView))]
  #[thread_kind = MainThreadOnly]
  #[ivars = Target]
  struct PromiseView;

  impl PromiseView {
    /// Clicks go to what's under it. Drags don't go by this.
    #[unsafe(method(hitTest:))]
    fn hit_test(&self, _: NSPoint) -> *mut NSView {
      std::ptr::null_mut()
    }

    #[unsafe(method(draggingEntered:))]
    fn dragging_entered(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
      let count = promised(&info.draggingPasteboard()).len();
      let operation = if count > 0 { NSDragOperation::Copy } else { NSDragOperation::None };
      self.ivars().operation.set(operation);
      self.send(Promised::Over(count));
      operation
    }

    #[unsafe(method(draggingUpdated:))]
    fn dragging_updated(&self, _: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
      self.ivars().operation.get()
    }

    #[unsafe(method(draggingExited:))]
    fn dragging_exited(&self, _: Option<&ProtocolObject<dyn NSDraggingInfo>>) {
      self.send(Promised::Left);
    }

    #[unsafe(method(performDragOperation:))]
    fn perform_drag_operation(&self, info: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
      let target = self.ivars();
      let drop = target.drops.get() + 1;
      target.drops.set(drop);
      self.send(Promised::Dropped(drop));
      let sender = target.sender.clone();
      let written = move |files| {
        let _ = sender.unbounded_send(Promised::Written(drop, files));
      };
      match folder() {
        Ok(folder) => receive(&info.draggingPasteboard(), folder, &target.queue, written),
        Err(error) => written(Err(error)),
      }
      true
    }
  }
);

impl PromiseView {
  fn send(&self, promised: Promised) {
    // Handled on GPUI's own turn, which may be in the middle of an update.
    let _ = self.ivars().sender.unbounded_send(promised);
  }
}

/// Where a drop's files go. If the app is stopped before it's removed, that happens when it next opens.
fn folder() -> Result<TempDir> {
  let scratch = engine::scratch()?;
  std::fs::create_dir_all(&scratch)?;
  Ok(tempfile::Builder::new().prefix("dropped-").tempdir_in(scratch)?)
}

/// Has the window take promised photos, for as long as it's there.
pub fn accept(window: &impl HasWindowHandle) -> Result<UnboundedReceiver<Promised>> {
  let mtm = MainThreadMarker::new().context("windows need the main thread")?;
  let handle = window
    .window_handle()
    .map_err(|error| anyhow!("the window has no handle: {error}"))?;
  let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
    bail!("not an AppKit window");
  };
  // SAFETY: the handle has the window's view, which is there as long as the window is.
  let under: &NSView = unsafe { handle.ns_view.cast().as_ref() };
  let (sender, received) = unbounded();
  let view = PromiseView::alloc(mtm).set_ivars(Target {
    sender,
    queue: NSOperationQueue::new(),
    drops: Cell::new(0),
    operation: Cell::new(NSDragOperation::None),
  });
  let frame: NSRect = under.bounds();
  // SAFETY: NSView's init.
  let view: Retained<PromiseView> = unsafe { msg_send![super(view), initWithFrame: frame] };
  view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
  view.registerForDraggedTypes(&NSFilePromiseReceiver::readableDraggedTypes());
  under.addSubview(&view);
  Ok(received)
}

/// The promises of images, one for each file.
fn promised(pasteboard: &NSPasteboard) -> Vec<Retained<NSFilePromiseReceiver>> {
  let classes = NSArray::from_slice(&[NSFilePromiseReceiver::class()]);
  // SAFETY: the class can be read from pasteboards.
  let objects = unsafe { pasteboard.readObjectsForClasses_options(&classes, None) };
  let promises = objects.into_iter().flat_map(|objects| objects.to_vec());
  promises
    .filter_map(|object: Retained<AnyObject>| object.downcast::<NSFilePromiseReceiver>().ok())
    .filter(|promise| promise.fileTypes().iter().any(|kind| is_image(&kind)))
    .collect()
}

#[expect(
  deprecated,
  reason = "its replacement is in a framework that nothing else here needs"
)]
fn is_image(kind: &NSString) -> bool {
  NSWorkspace::sharedWorkspace().type_conformsToType(kind, &NSString::from_str("public.image"))
}

/// A drop that's being written.
struct Writing<F> {
  /// Until all were asked for, how many files there will be isn't known.
  expected: Option<usize>,
  written: usize,
  photos: Vec<PathBuf>,
  error: Option<String>,
  /// Taken once it's done.
  rest: Option<(TempDir, F)>,
}

impl<F: FnOnce(Result<Files>)> Writing<F> {
  fn finish_if_done(&mut self) {
    if self.expected.is_some_and(|expected| self.written >= expected)
      && let Some((folder, done)) = self.rest.take()
    {
      let mut photos: Vec<String> = std::mem::take(&mut self.photos)
        .into_iter()
        .filter_map(|photo| photo.into_os_string().into_string().ok())
        .filter(|photo| rclip::walk::is_image(photo))
        .collect();
      photos.sort();
      done(match (photos.is_empty(), self.error.take()) {
        (false, _) => Ok(Files { photos, folder }),
        (true, Some(error)) => Err(anyhow!(error)),
        (true, None) => Err(anyhow!("there were no photos among them")),
      });
    }
  }
}

/// Has the promised photos written to the folder, and calls `done` when they all are, on any thread.
fn receive(
  pasteboard: &NSPasteboard,
  folder: TempDir,
  queue: &NSOperationQueue,
  done: impl FnOnce(Result<Files>) + Send + 'static,
) {
  let root = folder.path().to_path_buf();
  let writing = Arc::new(Mutex::new(Writing {
    expected: None,
    written: 0,
    photos: Vec::new(),
    error: None,
    rest: Some((folder, done)),
  }));
  let lock = |writing: &Mutex<Writing<_>>, change: &dyn Fn(&mut Writing<_>)| {
    let mut writing = writing.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    change(&mut writing);
    writing.finish_if_done();
  };
  let mut expected = 0;
  for (index, promise) in promised(pasteboard).iter().enumerate() {
    // Each in a folder of its own: two photos can have the same name.
    let folder = root.join(index.to_string());
    if let Err(error) = std::fs::create_dir(&folder) {
      lock(&writing, &|writing| writing.error = Some(error.to_string()));
      continue;
    }
    let to = writing.clone();
    let reader = RcBlock::new(move |url: NonNull<NSURL>, error: *mut NSError| {
      // SAFETY: both are valid during the call, and the error may be null.
      let (url, error) = unsafe { (url.as_ref(), error.as_ref()) };
      let path = url.path().map(|path| PathBuf::from(path.to_string()));
      let error = error.map(|error| error.localizedDescription().to_string());
      lock(&to, &|writing| {
        writing.written += 1;
        match &error {
          Some(error) => writing.error = Some(error.clone()),
          None => writing.photos.extend(path.clone()),
        }
      });
    });
    // SAFETY: there are no options, and the block can be called on any thread.
    unsafe {
      promise.receivePromisedFilesAtDestination_options_operationQueue_reader(
        &url(&folder),
        &NSDictionary::new(),
        queue,
        &reader,
      );
    }
    // Older apps can promise several files at once.
    expected += promise.fileNames().len().max(1);
  }
  lock(&writing, &|writing| writing.expected = Some(expected));
}

fn url(folder: &Path) -> Retained<NSURL> {
  NSURL::fileURLWithPath(&NSString::from_str(&folder.to_string_lossy()))
}

#[cfg(test)]
mod tests {
  use std::sync::mpsc;

  use super::*;

  /// `PROMISES=<pasteboard> cargo test -- --ignored promises_of_images`, while another app promises two images and a
  /// text file there. AppKit only has the files written during a real drag, so that takes trying by hand.
  #[test]
  #[ignore = "needs an app that promises files"]
  fn finds_the_promises_of_images() {
    let name = std::env::var("PROMISES").unwrap();
    let pasteboard = NSPasteboard::pasteboardWithName(&NSString::from_str(&name));
    assert_eq!(promised(&pasteboard).len(), 2);
  }

  #[test]
  fn is_done_once_all_files_are_there() {
    let folder = tempfile::tempdir().unwrap();
    let (sender, received) = mpsc::channel();
    let mut writing = Writing {
      expected: None,
      written: 0,
      photos: Vec::new(),
      error: None,
      rest: Some((folder, move |files| sender.send(files).unwrap())),
    };
    let mut write = |expected: Option<usize>, file: Option<&str>| {
      writing.expected = expected;
      writing.written += 1;
      match file {
        Some(file) => writing.photos.push(file.into()),
        None => writing.error = Some("offline".into()),
      }
      writing.finish_if_done();
    };
    // The first can be there before all were asked for.
    write(None, Some("/1/a.HEIC"));
    // A Live Photo has a video too.
    write(Some(4), Some("/1/a.mov"));
    write(Some(4), None);
    assert!(received.try_recv().is_err());
    write(Some(4), Some("/0/a.HEIC"));
    // Those that are there count, even if others couldn't be had.
    assert_eq!(received.try_recv().unwrap().unwrap().photos, ["/0/a.HEIC", "/1/a.HEIC"]);
  }

  #[test]
  fn nothing_promised_is_an_error() {
    let pasteboard = NSPasteboard::pasteboardWithUniqueName();
    let (sender, received) = mpsc::channel();
    let folder = tempfile::tempdir().unwrap();
    receive(&pasteboard, folder, &NSOperationQueue::new(), move |files| {
      sender.send(files).unwrap()
    });
    assert!(received.try_recv().unwrap().is_err());
  }
}
