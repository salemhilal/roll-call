//! What outlives the window: the folders, the collections, the results, and the search thread and indexer process.

use std::collections::VecDeque;
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;

use anyhow::Context as _;
use futures::StreamExt;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use gpui_kit::*;
use rclip::search::SearchResult;

use crate::collections::Collections;
use crate::engine::{self, Engine};
use crate::indexer::Message;
use crate::thumbs::Images;

const RESULTS: usize = 100;
/// Twice the size they're drawn at, for Retina screens.
const THUMB_PIXELS: usize = 480;
const FULL_PIXELS: usize = 3000;

/// What the search thread and the indexer process report.
pub enum Update {
  Ready,
  Failed(String),
  Results(String, Result<Vec<SearchResult>, String>),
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
  pub collections: Collections,
  collections_file: PathBuf,
  folders_file: PathBuf,
  /// Grid-size and window-size photos.
  pub thumbs: Images,
  pub full: Images,
  searches: mpsc::Sender<String>,
  updates: UnboundedSender<Update>,
}

/// Keeps the models loaded, and runs the newest search asked for.
fn search_thread(searches: mpsc::Receiver<String>, updates: UnboundedSender<Update>) {
  let engine = match Engine::open().and_then(|engine| engine.model.load_text().map(|()| engine)) {
    Ok(engine) => engine,
    Err(error) => {
      let _ = updates.unbounded_send(Update::Failed(format!("{error:#}")));
      return;
    }
  };
  let _ = updates.unbounded_send(Update::Ready);
  while let Ok(mut query) = searches.recv() {
    while let Ok(newer) = searches.try_recv() {
      query = newer;
    }
    let results = engine.search(&query, RESULTS).map_err(|error| error.to_string());
    if updates.unbounded_send(Update::Results(query, results)).is_err() {
      return;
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
    searches: mpsc::Sender<String>,
    updates: UnboundedSender<Update>,
  ) -> anyhow::Result<Self> {
    let folders_file = datadir.join("folders.json");
    let folders = match std::fs::read(&folders_file) {
      Ok(data) => serde_json::from_slice(&data).with_context(|| format!("cannot read {}", folders_file.display()))?,
      Err(_) => Vec::new(),
    };
    let collections_file = datadir.join("collections.json");
    Ok(Library {
      folders,
      queue: VecDeque::new(),
      indexing: None,
      index_status: String::new(),
      engine_status: Some("Getting ready… (the first time, this downloads about 1 GB)".into()),
      query: String::new(),
      results: Vec::new(),
      collections: Collections::load(&collections_file)?,
      collections_file,
      folders_file,
      thumbs: Images::new(THUMB_PIXELS, 600),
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
    if let Err(error) = self.collections.save(&self.collections_file) {
      self.index_status = format!("Couldn't save your galleries: {error:#}");
    }
    cx.notify();
    result
  }

  fn apply(&mut self, update: Update, cx: &mut Context<Self>) {
    match update {
      Update::Ready => {
        self.engine_status = None;
        self.reindex();
        self.search(self.query.clone(), cx);
      }
      Update::Failed(error) => self.engine_status = Some(error),
      Update::Results(query, results) => {
        // An older search may finish after the query has changed.
        if query == self.query {
          match results {
            Ok(results) => self.results = results.into_iter().map(|result| result.filepath).collect(),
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

  pub fn search(&mut self, query: String, cx: &mut Context<Self>) {
    self.query = query;
    if self.query.trim().is_empty() {
      self.results.clear();
    } else {
      let _ = self.searches.send(self.query.clone());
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
    let saved = serde_json::to_vec(&self.folders)
      .map_err(anyhow::Error::from)
      .and_then(|folders| Ok(std::fs::write(&self.folders_file, folders)?));
    if let Err(error) = saved {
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
