//! What outlives the window: the folders, the collections, the results, and the search thread and indexer process.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, mpsc};

use futures::StreamExt;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::collections::{Collections, Gallery};
use crate::engine::{self, Engine};
use crate::indexer::Message;
use crate::thumbs::{self, Images};
use crate::{export, store};

const RESULTS: usize = 500;
/// About how many photos a window shows at first. Their shapes are read before showing any results.
const FIRST_SHOWN: usize = 60;
/// Twice the size they're drawn at, for Retina screens.
const THUMB_PIXELS: usize = 480;
const LARGE_PIXELS: usize = 960;
const FULL_PIXELS: usize = 3000;

/// Photos in the grid are drawn this tall, in points.
pub const ROW_HEIGHTS: std::ops::RangeInclusive<f32> = 80.0..=320.0;
/// Up to this height the smaller size is sharp.
const THUMB_HEIGHT: f32 = 160.0;
/// The shape of a photo that hasn't been measured, or can't be.
const USUAL_ASPECT: f32 = 1.5;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
  pub row_height: f32,
  /// The added folders that searches skip.
  pub unchecked: Vec<String>,
}

impl Default for Settings {
  fn default() -> Self {
    Settings {
      row_height: 150.0,
      unchecked: Vec::new(),
    }
  }
}

/// A search for the search thread to run.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
  text: String,
  folders: Vec<String>,
  /// Added folders to leave out, which may be inside those.
  skipped: Vec<String>,
}

/// What the search thread and the indexer process report.
pub enum Update {
  Ready,
  Failed(String),
  Results(Request, Result<Vec<String>, String>),
  /// Width over height, for photos measured since the last ones.
  Aspects(Vec<(String, f32)>),
  Exporting(String),
  Index(Message),
  /// The indexer process ended.
  IndexerExited,
}

/// The state that outlives the window.
pub struct Library {
  pub folders: Vec<String>,
  queue: VecDeque<String>,
  indexing: Option<(String, Child)>,
  pub index_status: String,
  pub engine_status: Option<String>,
  pub query: String,
  pub results: Vec<String>,
  /// The search that found them.
  pub results_query: String,
  pub collections: Collections,
  collections_file: PathBuf,
  folders_file: PathBuf,
  settings: Settings,
  settings_file: PathBuf,
  pub export_status: String,
  aspects: HashMap<String, f32>,
  /// Photos being measured, or that can't be.
  measuring: HashSet<String>,
  /// Photos at the grid's two sizes, and at the window's.
  pub thumbs: Images,
  pub large: Images,
  pub full: Images,
  searches: mpsc::Sender<Request>,
  updates: UnboundedSender<Update>,
}

/// Keeps the models loaded, and runs the newest search asked for.
fn search_thread(searches: mpsc::Receiver<Request>, updates: UnboundedSender<Update>) {
  let engine = match Engine::open().and_then(|engine| engine.model.load_text().map(|()| engine)) {
    Ok(engine) => engine,
    Err(error) => {
      let _ = updates.unbounded_send(Update::Failed(format!("{error:#}")));
      return;
    }
  };
  let _ = updates.unbounded_send(Update::Ready);
  let mut measured = HashSet::new();
  let mut newer = None;
  while let Some(mut request) = newer.take().or_else(|| searches.recv().ok()) {
    while let Ok(newer) = searches.try_recv() {
      request = newer;
    }
    let results = engine
      .search(&request.text, &request.folders, &request.skipped, RESULTS)
      .map(|results| results.into_iter().map(|result| result.filepath).collect::<Vec<_>>())
      .map_err(|error| error.to_string());
    let mut measure = |photos: &[String]| {
      let new: Vec<String> = photos
        .iter()
        .filter(|photo| !measured.contains(*photo))
        .cloned()
        .collect();
      measured.extend(new.iter().cloned());
      updates.unbounded_send(Update::Aspects(thumbs::aspects(&new)))
    };
    // The shapes come first, so that what's on screen doesn't shift once it's there.
    let photos = results.clone().unwrap_or_default();
    let (first, rest) = photos.split_at(photos.len().min(FIRST_SHOWN));
    if measure(first).is_err() || updates.unbounded_send(Update::Results(request, results)).is_err() {
      return;
    }
    for photos in rest.chunks(FIRST_SHOWN) {
      newer = searches.try_recv().ok();
      if newer.is_some() {
        break;
      }
      let _ = measure(photos);
    }
  }
}

impl Library {
  /// Reads the saved state and starts the search thread.
  pub fn open(cx: &mut App) -> anyhow::Result<Entity<Self>> {
    let (updates, received) = unbounded();
    let (searches, searches_rx) = mpsc::channel();
    let library = Self::load(&engine::datadir()?, searches, updates.clone())?;
    std::thread::spawn(move || search_thread(searches_rx, updates));
    Ok(cx.new(|cx| {
      Self::listen(received, cx);
      library
    }))
  }

  /// The saved folders and collections, without starting anything.
  pub fn load(
    datadir: &Path,
    searches: mpsc::Sender<Request>,
    updates: UnboundedSender<Update>,
  ) -> anyhow::Result<Self> {
    let folders_file = datadir.join("folders.json");
    let settings_file = datadir.join("settings.json");
    let collections_file = datadir.join("collections.json");
    // Not worth refusing to open for.
    let mut settings: Settings = store::load(&settings_file).unwrap_or_else(|error| {
      eprintln!("using the default settings: {error:#}");
      let _ = std::fs::rename(&settings_file, settings_file.with_extension("damaged"));
      Settings::default()
    });
    settings.row_height = settings.row_height.clamp(*ROW_HEIGHTS.start(), *ROW_HEIGHTS.end());
    Ok(Library {
      folders: store::load(&folders_file)?,
      queue: VecDeque::new(),
      indexing: None,
      index_status: String::new(),
      engine_status: Some("Getting ready… (the first time, this downloads about 1 GB)".into()),
      query: String::new(),
      results: Vec::new(),
      results_query: String::new(),
      collections: store::load(&collections_file)?,
      collections_file,
      folders_file,
      settings,
      settings_file,
      export_status: String::new(),
      aspects: HashMap::new(),
      measuring: HashSet::new(),
      thumbs: Images::new(THUMB_PIXELS, 600),
      large: Images::new(LARGE_PIXELS, 120),
      // The photo on screen, its neighbors, and one more, at up to about 25 MB each.
      full: Images::new(FULL_PIXELS, 4),
      searches,
      updates,
    })
  }

  fn listen(mut received: UnboundedReceiver<Update>, cx: &mut Context<Self>) {
    cx.spawn(async move |this, cx| {
      while let Some(update) = received.next().await {
        if this.update(cx, |this, cx| this.apply(update, cx)).is_err() {
          break;
        }
      }
    })
    .detach();
  }

  /// Changes the collections and saves them.
  pub fn edit_collections<R>(&mut self, cx: &mut Context<Self>, edit: impl FnOnce(&mut Collections) -> R) -> R {
    let result = edit(&mut self.collections);
    if let Err(error) = store::save(&self.collections, &self.collections_file) {
      self.index_status = format!("Couldn't save your galleries: {error:#}");
    }
    cx.notify();
    result
  }

  pub fn settings(&self) -> &Settings {
    &self.settings
  }

  pub fn save_settings(&mut self) {
    if let Err(error) = store::save(&self.settings, &self.settings_file) {
      self.index_status = format!("Couldn't save the settings: {error:#}");
    }
  }

  /// Without saving it: the slider passes through many heights.
  pub fn set_row_height(&mut self, height: f32, cx: &mut Context<Self>) {
    self.settings.row_height = height;
    cx.notify();
  }

  pub fn is_checked(&self, folder: &str) -> bool {
    !self.settings.unchecked.iter().any(|other| other == folder)
  }

  /// Sets whether searches look in an added folder, and searches again.
  pub fn set_checked(&mut self, folder: &str, checked: bool, cx: &mut Context<Self>) {
    self.settings.unchecked.retain(|other| other != folder);
    if !checked {
      self.settings.unchecked.push(folder.to_string());
    }
    self.save_settings();
    self.search(self.query.clone(), cx);
  }

  /// The photo at the size the grid draws it, once it has been read.
  pub fn tile_image(&mut self, photo: &str, cx: &mut Context<Self>) -> Option<Arc<RenderImage>> {
    if self.settings.row_height <= THUMB_HEIGHT {
      return self.thumbs.get(photo, |library| &mut library.thumbs, cx);
    }
    self
      .large
      .get(photo, |library| &mut library.large, cx)
      .or_else(|| self.thumbs.peek(photo))
  }

  pub fn begin_frame(&mut self) {
    for images in [&mut self.thumbs, &mut self.large, &mut self.full] {
      images.begin_frame();
    }
  }

  /// Width over height.
  pub fn aspect(&self, photo: &str) -> f32 {
    self.aspects.get(photo).copied().unwrap_or(USUAL_ASPECT)
  }

  /// Reads the shapes that aren't known yet, in the background.
  pub fn measure(&mut self, photos: &[String]) {
    let new = |photo: &&String| !self.aspects.contains_key(*photo) && !self.measuring.contains(*photo);
    let new: Vec<String> = photos.iter().filter(new).cloned().collect();
    if new.is_empty() {
      return;
    }
    self.measuring.extend(new.iter().cloned());
    let updates = self.updates.clone();
    std::thread::spawn(move || updates.unbounded_send(Update::Aspects(thumbs::aspects(&new))));
  }

  /// Copies the gallery's photos to a new folder, in the background.
  pub fn export(&mut self, gallery: Gallery, folder: PathBuf, cx: &mut Context<Self>) {
    let (photos, updates) = (gallery.photos, self.updates.clone());
    self.export_status = "Exporting…".into();
    std::thread::spawn(move || {
      let report = |status| {
        let _ = updates.unbounded_send(Update::Exporting(status));
      };
      let exported = export::export(&photos, &folder, |done| {
        report(format!("Exporting {} of {}…", done + 1, photos.len()));
      });
      report(match exported {
        Ok(exported) => {
          for failure in &exported.failed {
            eprintln!("couldn't export {failure}");
          }
          let folder = exported.folder.display();
          match exported.failed.as_slice() {
            [] => format!("Exported {} to {folder}.", exported.copied),
            failed => format!(
              "Export incomplete: couldn't copy {} of {}, such as {}. The rest are in {folder}.",
              failed.len(),
              photos.len(),
              failed[0]
            ),
          }
        }
        Err(error) => format!("Couldn't export: {error:#}"),
      });
    });
    cx.notify();
  }

  pub fn apply(&mut self, update: Update, cx: &mut Context<Self>) {
    match update {
      Update::Ready => {
        self.engine_status = None;
        self.reindex();
        self.search(self.query.clone(), cx);
      }
      Update::Failed(error) => self.engine_status = Some(error),
      Update::Aspects(aspects) => self.aspects.extend(aspects),
      Update::Exporting(status) => self.export_status = status,
      Update::Results(request, results) => {
        // An older search may finish after the query or the folders have changed.
        if request == self.request() {
          match results {
            Ok(results) => {
              self.results = results;
              self.results_query = request.text;
            }
            Err(error) => self.index_status = error,
          }
        }
      }
      Update::Index(Message::Progress { scanned, total, .. }) => {
        self.index_status = match total {
          Some(total) => format!("Indexing: {scanned} of {total}"),
          None => format!("Indexing: {scanned}"),
        };
      }
      Update::Index(Message::Warning { message }) => eprintln!("{message}"),
      Update::Index(Message::Done) => self.index_status = "Up to date".into(),
      Update::Index(Message::Cancelled) => self.index_status = "Stopped".into(),
      Update::IndexerExited => {
        if let Some((folder, mut child)) = self.indexing.take()
          && !child.wait().is_ok_and(|status| status.success())
        {
          self.index_status = format!("Couldn't index {folder}");
        }
        self.index_next();
        self.search(self.query.clone(), cx);
      }
    }
    cx.notify();
  }

  fn request(&self) -> Request {
    let (checked, skipped): (Vec<String>, Vec<String>) =
      self.folders.iter().cloned().partition(|folder| self.is_checked(folder));
    // One search is faster than one for each folder.
    let folders = if skipped.is_empty() && !checked.is_empty() {
      vec!["/".into()]
    } else {
      checked
    };
    Request {
      text: self.query.clone(),
      folders,
      skipped,
    }
  }

  pub fn search(&mut self, query: String, cx: &mut Context<Self>) {
    self.query = query;
    let request = self.request();
    if request.text.trim().is_empty() || request.folders.is_empty() {
      self.results.clear();
      self.results_query = request.text;
    } else {
      let _ = self.searches.send(request);
    }
    cx.notify();
  }

  pub fn add_folders(&mut self, folders: Vec<PathBuf>, cx: &mut Context<Self>) {
    for folder in folders {
      let folder = folder.to_string_lossy().into_owned();
      if !self.folders.contains(&folder) {
        self.folders.push(folder.clone());
        self.queue.push_back(folder);
      }
    }
    if let Err(error) = store::save(&self.folders, &self.folders_file) {
      self.index_status = format!("Couldn't save the folders: {error:#}");
    }
    self.index_next();
    cx.notify();
  }

  pub fn reindex(&mut self) {
    self.queue = self.folders.iter().cloned().collect();
    self.index_next();
  }

  /// Starts the indexer on the next folder, unless it's running.
  fn index_next(&mut self) {
    if self.indexing.is_some() || self.engine_status.is_some() {
      return;
    }
    let Some(folder) = self.queue.pop_front() else { return };
    match self.spawn_indexer(&folder) {
      Ok(child) => {
        self.index_status = "Checking for changes…".into();
        self.indexing = Some((folder, child));
      }
      Err(error) => self.index_status = format!("Couldn't index {folder}: {error:#}"),
    }
  }

  fn spawn_indexer(&self, folder: &str) -> anyhow::Result<Child> {
    // At "utility" priority it uses an idle Mac fully but gives way to apps. "Background" is over ten times slower.
    let mut child = Command::new("/usr/sbin/taskpolicy")
      .args(["-c", "utility"])
      .arg(std::env::current_exe()?)
      .args(["index", folder])
      // It stops once this closes, which happens when the app quits, however it quits.
      .stdin(Stdio::piped())
      .stdout(Stdio::piped())
      .spawn()?;
    if let Some(stdout) = child.stdout.take() {
      let updates = self.updates.clone();
      std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout).lines().map_while(Result::ok) {
          if let Ok(message) = serde_json::from_str(&line) {
            let _ = updates.unbounded_send(Update::Index(message));
          }
        }
        let _ = updates.unbounded_send(Update::IndexerExited);
      });
    }
    Ok(child)
  }
}

#[cfg(test)]
mod tests {
  // GPUI's glob import would otherwise replace it.
  use core::prelude::v1::test;

  use super::*;

  #[test]
  fn searches_everywhere_or_only_in_the_checked_folders() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("folders.json"), r#"["/a", "/b"]"#).unwrap();
    let load = || Library::load(directory.path(), mpsc::channel().0, unbounded().0).unwrap();
    let mut library = load();
    assert_eq!(library.request().folders, ["/"]);
    library.settings.unchecked.push("/a".into());
    library.save_settings();
    let mut library = load();
    assert_eq!(library.request().folders, ["/b"]);
    library.settings.unchecked.push("/b".into());
    assert!(library.request().folders.is_empty());
  }

  #[test]
  fn opens_with_damaged_settings_and_keeps_them() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("settings.json"), "{").unwrap();
    let library = Library::load(directory.path(), mpsc::channel().0, unbounded().0).unwrap();
    assert_eq!(library.settings, Settings::default());
    assert_eq!(std::fs::read(directory.path().join("settings.damaged")).unwrap(), b"{");
  }
}
