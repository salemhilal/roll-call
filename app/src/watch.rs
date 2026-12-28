//! Notices when photos in the added folders change, through macOS's FSEvents, and when the folders themselves come and
//! go with their drives. It only says which folder to check again: what changed is for the indexer to find out.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use futures::channel::mpsc::UnboundedSender;
use notify::event::{CreateKind, ModifyKind, RemoveKind};
use notify::{Event, EventKind, FsEventWatcher, RecursiveMode, Watcher};
use rclip::walk::{PathFilter, is_image};

use crate::folders::Source;
use crate::ignored::{Ignored, is_pattern};
use crate::library::Update;
use crate::paths::SourcePath;
use crate::photos_library::is_library;
use crate::{missing, native};

/// How long nothing has to happen before a folder is checked, so that copying a card's photos leads to one check.
const QUIET: Duration = Duration::from_secs(10);
/// Longer for a catalog itself, which Lightroom writes to with every change to a photo.
const CATALOG_QUIET: Duration = Duration::from_secs(60);
/// When things keep happening, a folder is checked this long after they began.
const LONGEST: Duration = Duration::from_secs(300);
/// Between two checks of a folder.
const APART: Duration = Duration::from_secs(60);
/// How often to look for folders that came or went. When a drive does, macOS says so.
const LOOK: Duration = Duration::from_secs(30);

enum Message {
  /// What there is from now on, what's ignored, and whether to watch for changes in it.
  Watch(Vec<Source>, Vec<String>, bool),
  /// Look which are there right away.
  Look,
  Event(notify::Result<Event>),
}

/// Watches until it's dropped.
pub struct Watch(mpsc::Sender<Message>);

impl Watch {
  /// `own` is the app's own folder: its files change with every check.
  pub fn start(own: PathBuf, updates: UnboundedSender<Update>) -> Self {
    let (messages, received) = mpsc::channel();
    let events = messages.clone();
    let look = messages.clone();
    native::on_drives_change(move || {
      let _ = look.send(Message::Look);
    });
    std::thread::spawn(move || run(&own, &received, &events, &updates));
    Watch(messages)
  }

  /// Reports which of these are missing from now on and, with `changes`, when photos in them change,
  /// other than of what's ignored.
  pub fn set(&self, sources: Vec<Source>, ignored: Vec<String>, changes: bool) {
    let _ = self.0.send(Message::Watch(sources, ignored, changes));
  }
}

impl Drop for Watch {
  fn drop(&mut self) {
    // The thread's own sender keeps the channel open.
    self.set(Vec::new(), Vec::new(), false);
  }
}

/// A folder to watch, or a catalog.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Watched {
  /// As it was added.
  source: SourcePath,
  /// With no symbolic links in it, as FSEvents has paths.
  path: PathBuf,
  is_catalog: bool,
}

impl Watched {
  /// How long to wait after this event before checking the source, or nothing if it isn't about photos.
  fn quiet_after(&self, kind: EventKind, path: &Path, filter: &PathFilter) -> Option<Duration> {
    // Tags, extended attributes, permissions.
    if matches!(kind, EventKind::Access(_) | EventKind::Modify(ModifyKind::Metadata(_))) {
      return None;
    }
    if self.is_catalog {
      let log = self.path.with_extension("lrcat-wal");
      return (path == self.path || path == log).then_some(CATALOG_QUIET);
    }
    if !path.starts_with(&self.path) {
      return None;
    }
    let is_folder = match kind {
      EventKind::Create(CreateKind::Folder) | EventKind::Remove(RemoveKind::Folder) => true,
      // It doesn't say of what. One that's gone could be either.
      EventKind::Modify(ModifyKind::Name(_)) => path.is_dir() || (path.extension().is_none() && !path.exists()),
      _ => false,
    };
    let photo = if is_folder {
      path.join("x.jpg")
    } else {
      path.to_path_buf()
    };
    let wanted = is_image(photo.file_name()?.to_str()?) && !filter.is_excluded(photo.to_str()?, self.path.to_str()?);
    wanted.then_some(QUIET)
  }
}

/// What there is to watch now. What isn't there, such as an unplugged drive's folder, is left out.
fn places(sources: &[Source], filter: &PathFilter) -> BTreeSet<Watched> {
  let mut places = BTreeSet::new();
  for source in sources {
    let mut add = |path: &str, is_catalog| {
      if let Ok(path) = std::fs::canonicalize(path) {
        places.insert(Watched {
          source: source.path().clone(),
          path,
          is_catalog,
        });
      }
    };
    match source {
      Source::Folder(path) => add(path.as_str(), false),
      // Photos writes to its database all the time, but a new or edited photo is also a new file.
      Source::Unread(path) if !is_library(path.as_ref()) => add(path.as_str(), true),
      Source::Unread(_) => {}
      Source::Catalog(catalog) => {
        if !catalog.is_library() {
          add(catalog.path.as_str(), true);
        }
        for folder in catalog.folders_to_index(filter) {
          add(&folder, false);
        }
      }
    }
  }
  places
}

/// The folders to ask FSEvents about: a catalog's is the one it's in, and none is inside another.
fn roots(places: &BTreeSet<Watched>) -> Vec<PathBuf> {
  let folder = |place: &Watched| -> PathBuf {
    match place.path.parent() {
      Some(parent) if place.is_catalog => parent.to_path_buf(),
      _ => place.path.clone(),
    }
  };
  let all: BTreeSet<PathBuf> = places.iter().map(folder).collect();
  let mut roots: Vec<PathBuf> = Vec::new();
  // In order, a folder comes before what's in it.
  for path in all {
    if !roots.iter().any(|root| path.starts_with(root)) {
      roots.push(path);
    }
  }
  roots
}

fn watcher(places: &BTreeSet<Watched>, events: &mpsc::Sender<Message>) -> notify::Result<Option<FsEventWatcher>> {
  let roots = roots(places);
  if roots.is_empty() {
    return Ok(None);
  }
  let events = events.clone();
  let mut watcher = notify::recommended_watcher(move |event| {
    let _ = events.send(Message::Event(event));
  })?;
  let mut paths = watcher.paths_mut();
  for root in roots {
    paths.add(&root, RecursiveMode::Recursive)?;
  }
  paths.commit()?;
  Ok(Some(watcher))
}

/// The folders that changed and haven't been checked since.
#[derive(Default)]
struct Pending {
  /// When the changes began, and when to check.
  changed: HashMap<SourcePath, (Instant, Instant)>,
  checked: HashMap<SourcePath, Instant>,
}

impl Pending {
  fn add(&mut self, source: &SourcePath, quiet: Duration, now: Instant) {
    let (began, due) = self.changed.entry(source.clone()).or_insert((now, now));
    // A catalog's longer wait doesn't end early because of a photo, nor the other way around.
    *due = (*due).max(now + quiet).min(*began + LONGEST);
    if let Some(checked) = self.checked.get(source) {
      *due = (*due).max(*checked + APART);
    }
  }

  fn next(&self) -> Option<Instant> {
    self.changed.values().map(|(_, due)| *due).min()
  }

  /// Those to check now.
  fn take(&mut self, now: Instant) -> Vec<SourcePath> {
    let due: Vec<SourcePath> = self
      .changed
      .iter()
      .filter(|(_, (_, due))| *due <= now)
      .map(|(source, _)| source.clone())
      .collect();
    for source in &due {
      self.changed.remove(source);
      self.checked.insert(source.clone(), now);
    }
    due
  }
}

fn run(
  own: &Path,
  messages: &mpsc::Receiver<Message>,
  events: &mpsc::Sender<Message>,
  updates: &UnboundedSender<Update>,
) {
  let Ok(filter) = PathFilter::new(&[]) else { return };
  let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
  let own = real(own);
  let mut ignored = Ignored::default();
  let (mut sources, mut changes, mut watched) = (Vec::new(), false, BTreeSet::new());
  let mut missed = None;
  // It works for as long as it's kept.
  let mut _watcher = None;
  let mut pending = Pending::default();
  let mut look = Instant::now() + LOOK;
  loop {
    let next = pending.next().map_or(look, |due| due.min(look));
    match messages.recv_timeout(next.saturating_duration_since(Instant::now())) {
      Ok(Message::Watch(new, new_ignored, new_changes)) => {
        let as_events_have_it = |rule: &String| {
          if is_pattern(rule) {
            rule.clone()
          } else {
            real(Path::new(rule)).to_string_lossy().into_owned()
          }
        };
        let rules: Vec<String> = new_ignored.iter().map(as_events_have_it).collect();
        ignored = Ignored::new(&rules);
        (sources, changes) = (new, new_changes);
        look = Instant::now();
      }
      Ok(Message::Look) => look = Instant::now(),
      Ok(Message::Event(Ok(event))) => {
        let now = Instant::now();
        for place in &watched {
          let place: &Watched = place;
          let quiet = if event.need_rescan() {
            // Some events were lost.
            Some(QUIET)
          } else {
            let is_ignored = |path: &Path| {
              let place = path.starts_with(&place.path).then(|| place.path.to_str()).flatten();
              place.is_some_and(|place| path.to_str().is_some_and(|path| ignored.covers(path, place)))
            };
            let paths = event.paths.iter();
            let paths = paths.filter(|path| !path.starts_with(&own) && !is_ignored(path));
            paths
              .filter_map(|path| place.quiet_after(event.kind, path, &filter))
              .max()
          };
          if let Some(quiet) = quiet {
            pending.add(&place.source, quiet, now);
          }
        }
      }
      Ok(Message::Event(Err(error))) => eprintln!("watching folders: {error}"),
      Err(RecvTimeoutError::Timeout) => {}
      Err(RecvTimeoutError::Disconnected) => return,
    }
    if look <= Instant::now() {
      look = Instant::now() + LOOK;
      let missing = missing::missing(&sources);
      if missed.as_ref() != Some(&missing) {
        let _ = updates.unbounded_send(Update::Missing(missing.clone()));
        missed = Some(missing);
      }
      let now = if changes {
        places(&sources, &filter)
      } else {
        BTreeSet::new()
      };
      if now != watched {
        let started = watcher(&now, events);
        let failure = started.as_ref().err().map(ToString::to_string);
        let _ = updates.unbounded_send(Update::Watching(failure.map_or(Ok(()), Err)));
        _watcher = started.ok().flatten();
        watched = now;
        pending
          .changed
          .retain(|source, _| changes && sources.iter().any(|other| other.path() == source));
      }
    }
    for source in pending.take(Instant::now()) {
      if updates.unbounded_send(Update::Changed(source)).is_err() {
        return;
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  const SECOND: Duration = Duration::from_secs(1);

  #[test]
  fn waits_until_changes_stop_but_not_forever() {
    let start = Instant::now();
    let mut pending = Pending::default();
    pending.add(&"a".into(), QUIET, start);
    pending.add(&"a".into(), QUIET, start + 5 * SECOND);
    assert!(pending.take(start + 14 * SECOND).is_empty());
    assert_eq!(pending.take(start + 15 * SECOND), ["a"]);
    assert_eq!(pending.next(), None);
    // Not again right away.
    pending.add(&"a".into(), QUIET, start + 16 * SECOND);
    assert_eq!(pending.next(), Some(start + 75 * SECOND));
    pending.take(start + 75 * SECOND);
    // Changes that never stop.
    let start = start + 1000 * SECOND;
    for second in 0..400 {
      pending.add(&"a".into(), QUIET, start + second * SECOND);
      if !pending.take(start + second * SECOND).is_empty() {
        assert_eq!(second * SECOND, LONGEST);
        return;
      }
    }
    panic!("never checked");
  }

  #[test]
  fn only_photos_and_folders_matter() {
    let filter = PathFilter::new(&[]).unwrap();
    let folder = Watched {
      source: "/link".into(),
      path: "/photos".into(),
      is_catalog: false,
    };
    let created = EventKind::Create(CreateKind::File);
    let matters = |place: &Watched, kind, path: &str| place.quiet_after(kind, Path::new(path), &filter).is_some();
    assert!(matters(&folder, created, "/photos/a/1.JPG"));
    assert!(matters(&folder, EventKind::Remove(RemoveKind::Folder), "/photos/a"));
    assert!(!matters(&folder, created, "/photos/a/1.txt"));
    assert!(!matters(&folder, created, "/photos/.hidden/1.jpg"));
    assert!(!matters(&folder, created, "/photos/x.photoslibrary/1.jpg"));
    assert!(!matters(&folder, created, "/photos 2/1.jpg"));
    let tagged = EventKind::Modify(ModifyKind::Metadata(notify::event::MetadataKind::Extended));
    assert!(!matters(&folder, tagged, "/photos/1.jpg"));
    let catalog = Watched {
      path: "/photos/x.lrcat".into(),
      is_catalog: true,
      ..folder
    };
    assert!(matters(&catalog, created, "/photos/x.lrcat-wal"));
    assert!(!matters(&catalog, created, "/photos/1.jpg"));
  }

  #[test]
  fn asks_about_no_folder_inside_another() {
    let place = |path: &str, is_catalog| Watched {
      source: "".into(),
      path: path.into(),
      is_catalog,
    };
    let places = [
      place("/a/b", false),
      place("/a", false),
      place("/a b", false),
      place("/c/d/x.lrcat", true),
      place("/c/d/e", false),
    ];
    let places = places.into_iter().collect();
    assert_eq!(roots(&places), ["/a", "/a b", "/c/d"].map(PathBuf::from));
  }

  /// With macOS itself, through a symbolic link.
  #[test]
  fn hears_of_a_new_photo() {
    let directory = tempfile::tempdir().unwrap();
    let (real, link) = (directory.path().join("real"), directory.path().join("link"));
    std::fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let filter = PathFilter::new(&[]).unwrap();
    let places = places(&[Source::Folder(link.to_str().unwrap().into())], &filter);
    let place = places.first().unwrap();
    let (events, received) = mpsc::channel();
    let _watcher = watcher(&places, &events).unwrap();
    let deadline = Instant::now() + 20 * SECOND;
    // FSEvents may take a moment to begin.
    for number in 0.. {
      std::fs::write(real.join(format!("{number}.jpg")), "x").unwrap();
      while let Ok(Message::Event(Ok(event))) = received.recv_timeout(SECOND / 2) {
        if event
          .paths
          .iter()
          .any(|path| place.quiet_after(event.kind, path, &filter).is_some())
        {
          return;
        }
      }
      assert!(Instant::now() < deadline, "nothing heard");
    }
  }
}
