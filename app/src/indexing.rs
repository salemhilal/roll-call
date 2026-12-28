//! What there is to do for the index, and what's being done. Only one thing at a time changes the index: the indexer
//! process, or this app.

use std::collections::{HashSet, VecDeque};
use std::io::BufRead;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime};

use futures::channel::mpsc::UnboundedSender;

use crate::folders::Source;
use crate::library::{Settings, Update, report_turns};
use crate::paths::{Move, SourcePath};

/// What to do next.
#[derive(Debug, PartialEq)]
pub enum Step {
  /// Have the index know that a source is somewhere else now.
  Move(Move),
  /// Forget the photos that are in none of these folders.
  ForgetOthers(HashSet<String>),
  /// Forget the photos in these ignored folders.
  ForgetIgnored(Vec<String>),
  /// Check a source for changes.
  Check(SourcePath),
  /// Nothing for now, in Low Power Mode.
  Pause,
  /// Nothing.
  Rest,
}

/// What's being done.
#[derive(Default)]
enum Now {
  #[default]
  Nothing,
  /// By the indexer process. It may have been told to stop.
  Checking(SourcePath, Child),
  /// The app changes the index, and the indexer mustn't run meanwhile.
  Changing,
}

#[derive(Default)]
pub struct Indexing {
  now: Now,
  /// Sources to check for changes.
  queue: VecDeque<SourcePath>,
  /// Sources that are somewhere else now, which the index doesn't know yet.
  moves: VecDeque<Move>,
  /// What's known about the photos of removed sources should be forgotten. The settings say so until it's done.
  is_forgetting_due: bool,
  /// The same for ignored folders, other than those ignored just now.
  is_purge_due: bool,
  is_low_power: bool,
  /// Someone asked for what's in the queue, so nothing pauses it.
  is_asked_for: bool,
  /// When all sources were last checked, or began to be.
  checked: Option<SystemTime>,
}

impl Indexing {
  /// With what an earlier run may have ended before.
  pub fn new(settings: &Settings) -> Self {
    Indexing {
      is_forgetting_due: settings.is_forgetting_due,
      is_purge_due: !settings.ignored.is_empty(),
      ..Default::default()
    }
  }

  /// What to do now, or nothing if something is being done. `end_check` or `end_change` has to be called once that's
  /// over, and `check` to begin a check. Moves come first, so that nothing is taken for gone that's only elsewhere.
  pub fn next(
    &mut self,
    sources: &[Source],
    settings: &Settings,
    is_missing: impl Fn(&SourcePath) -> bool,
  ) -> Option<Step> {
    if !matches!(self.now, Now::Nothing) {
      return None;
    }
    if let Some(change) = self.moves.pop_front() {
      self.now = Now::Changing;
      return Some(Step::Move(change));
    }
    if self.is_forgetting_due
      // Otherwise this waits until all catalogs have been read, so as not to forget their photos.
      && let Some(folders) = sources.iter().map(Source::indexed).collect::<Option<Vec<_>>>()
    {
      self.is_forgetting_due = false;
      self.now = Now::Changing;
      return Some(Step::ForgetOthers(folders.into_iter().flatten().collect()));
    }
    if std::mem::take(&mut self.is_purge_due) {
      let ignored = settings.to_purge();
      if !ignored.is_empty() {
        self.now = Now::Changing;
        return Some(Step::ForgetIgnored(ignored));
      }
    }
    if !self.queue.is_empty() && self.is_paused(settings) {
      return Some(Step::Pause);
    }
    while let Some(source) = self.queue.pop_front() {
      if !is_missing(&source) {
        return Some(Step::Check(source));
      }
    }
    self.is_asked_for = false;
    Some(Step::Rest)
  }

  /// Starts the indexer on a source. What it says goes to `updates`.
  pub fn check(
    &mut self,
    source: &SourcePath,
    settings: &Settings,
    updates: UnboundedSender<Update>,
  ) -> anyhow::Result<()> {
    // At "utility" priority it uses an idle Mac fully but gives way to apps. "Background" is over ten times slower.
    let mut child = Command::new("/usr/sbin/taskpolicy")
      .args(["-c", "utility"])
      .arg(std::env::current_exe()?)
      .args(["index", source.as_str(), "--upright", "--faces"])
      .args(settings.needs_facts().then_some("--facts"))
      .args(settings.ignored.iter().map(|ignored| format!("--ignore={ignored}")))
      // It stops once this closes, which happens when the app quits, however it quits.
      .stdin(Stdio::piped())
      .stdout(Stdio::piped())
      .spawn()?;
    if let Some(stdout) = child.stdout.take() {
      std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout).lines().map_while(Result::ok) {
          if let Ok(message) = serde_json::from_str(&line) {
            let _ = updates.unbounded_send(Update::Index(message));
          }
        }
        report_turns(&updates);
        let _ = updates.unbounded_send(Update::IndexerExited);
      });
    }
    self.now = Now::Checking(source.clone(), child);
    Ok(())
  }

  /// The source that's being checked.
  pub fn checking(&self) -> Option<&SourcePath> {
    match &self.now {
      Now::Checking(source, _) => Some(source),
      Now::Nothing | Now::Changing => None,
    }
  }

  /// Called once the indexer has ended. Returns the source it was on, and how that went.
  pub fn end_check(&mut self) -> Option<(SourcePath, anyhow::Result<()>)> {
    match std::mem::take(&mut self.now) {
      Now::Checking(source, mut child) => Some((source, succeeded(child.wait()))),
      other => {
        self.now = other;
        None
      }
    }
  }

  /// Called once the app is done with what it changed in the index.
  pub fn end_change(&mut self) {
    if matches!(self.now, Now::Changing) {
      self.now = Now::Nothing;
    }
  }

  /// Stops the indexer, and has it go on later. What it has done so far is kept.
  pub fn interrupt(&mut self) {
    if let Now::Checking(source, child) = &mut self.now
      // It stops once this closes.
      && child.stdin.take().is_some()
      && !self.queue.contains(source)
    {
      self.queue.push_front(source.clone());
    }
  }

  fn is_paused(&self, settings: &Settings) -> bool {
    self.is_low_power && settings.pause_in_low_power && !self.is_asked_for
  }

  /// Stops the indexer if it should pause now.
  pub fn pause_if_due(&mut self, settings: &Settings) {
    if self.is_paused(settings) {
      self.interrupt();
    }
  }

  pub fn set_low_power(&mut self, is_low_power: bool) {
    self.is_low_power = is_low_power;
  }

  /// Someone asked for what's in the queue, or will be in a moment.
  pub fn ask(&mut self) {
    self.is_asked_for = true;
  }

  /// Has a source checked, after any others that are waiting.
  pub fn add(&mut self, source: SourcePath) {
    if !self.queue.contains(&source) {
      self.queue.push_back(source);
    }
  }

  /// Has all sources checked.
  pub fn add_all(&mut self, sources: &[SourcePath]) {
    self.checked = Some(SystemTime::now());
    self.queue = sources.iter().cloned().collect();
  }

  /// When all sources were last checked, or began to be.
  pub fn checked(&self) -> Option<SystemTime> {
    self.checked
  }

  /// Whether it's time to check all sources again.
  pub fn is_check_due(&self, settings: &Settings, now: SystemTime) -> bool {
    let (Some(hours), Some(checked)) = (settings.check_hours, self.checked) else {
      return false;
    };
    let is_idle = self.checking().is_none() && self.queue.is_empty();
    let every = Duration::from_secs(3600) * hours.max(1);
    is_idle && now.duration_since(checked).is_ok_and(|time| time >= every)
  }

  /// Whether the index doesn't know yet that this source is somewhere else now.
  pub fn is_to_move(&self, source: &SourcePath) -> bool {
    self.moves.iter().any(|change| change.from == *source)
  }

  /// Has the index changed for a source that's somewhere else now, before anything else.
  pub fn relocate(&mut self, change: Move) {
    self.moves.push_back(change);
    self.interrupt();
  }

  /// Leaves out a source that was removed, and has its photos forgotten.
  pub fn remove(&mut self, source: &SourcePath) {
    self.interrupt();
    self.queue.retain(|other| other != source);
    self.moves.retain(|change| change.from != *source);
    self.is_forgetting_due = true;
    // It may have been in an ignored folder.
    self.is_purge_due = true;
  }

  /// Whether removed sources are still to be forgotten.
  pub fn is_forgetting_due(&self) -> bool {
    self.is_forgetting_due
  }

  /// Has the photos in ignored folders forgotten, if it's too late to undo that.
  pub fn purge(&mut self) {
    self.is_purge_due = true;
    self.interrupt();
  }

  /// Checks only sources that are among these.
  pub fn keep_sources(&mut self, sources: &[SourcePath]) {
    self.queue.retain(|source| sources.contains(source));
  }
}

/// What went wrong with a process, if anything did.
fn succeeded(ended: std::io::Result<std::process::ExitStatus>) -> anyhow::Result<()> {
  let ended = ended?;
  anyhow::ensure!(ended.success(), "it ended early, with {ended}");
  Ok(())
}

/// For tests.
#[cfg(test)]
impl Indexing {
  pub fn queue(&self) -> Vec<&str> {
    self.queue.iter().map(SourcePath::as_str).collect()
  }

  /// Runs a program in place of the indexer. "/bin/cat" ends when its stdin closes, as the indexer does.
  pub fn pretend_to_check(&mut self, source: &str, program: &str) {
    let child = Command::new(program).stdin(Stdio::piped()).spawn().unwrap();
    self.now = Now::Checking(source.into(), child);
  }

  pub fn is_purge_due(&self) -> bool {
    self.is_purge_due
  }

  /// As if everything was done.
  pub fn clear(&mut self) {
    *self = Indexing::default();
  }
}

#[cfg(test)]
mod tests {
  use std::collections::HashMap;

  use super::*;
  use crate::catalog::Catalog;

  fn sources(paths: &[&str]) -> Vec<Source> {
    paths.iter().map(|path| Source::added(&(*path).into())).collect()
  }

  #[test]
  fn the_index_is_changed_by_one_thing_at_a_time() {
    let mut settings = Settings {
      ignored: vec!["/b/x".into()],
      ..Default::default()
    };
    let mut indexing = Indexing::new(&settings);
    let mut all = sources(&["/a", "/b", "/c.lrcat"]);
    let next = |indexing: &mut Indexing, all: &[Source]| indexing.next(all, &settings, |source| *source == *"/b");
    let change = Move {
      from: "/a".into(),
      to: "/new".into(),
    };
    indexing.add_all(&["/b", "/c.lrcat"].map(SourcePath::from));
    indexing.pretend_to_check("/a", "/bin/cat");
    indexing.remove(&"/gone".into());
    indexing.relocate(change.clone());
    // The indexer has been told to stop, but nothing else begins before it has.
    assert_eq!(next(&mut indexing, &all), None);
    let (source, ended) = indexing.end_check().unwrap();
    assert!(source == *"/a" && ended.is_ok() && indexing.checking().is_none());
    assert_eq!(next(&mut indexing, &all), Some(Step::Move(change)));
    // It's no check that ended.
    assert!(indexing.end_check().is_none());
    assert_eq!(next(&mut indexing, &all), None);
    indexing.end_change();
    // What's in the catalog isn't known yet, so nothing is forgotten but what's ignored.
    assert_eq!(
      next(&mut indexing, &all),
      Some(Step::ForgetIgnored(vec!["/b/x".into()]))
    );
    assert_eq!(next(&mut indexing, &all), None);
    indexing.end_change();
    assert_eq!(next(&mut indexing, &all), Some(Step::Check("/a".into())));
    let empty = Catalog::of_library(&"/c.lrcat".into(), HashMap::new(), HashSet::new());
    all[2] = Source::Catalog(empty.into());
    assert!(indexing.is_forgetting_due());
    assert_eq!(
      next(&mut indexing, &all),
      Some(Step::ForgetOthers(["/a", "/b"].map(String::from).into()))
    );
    assert!(!indexing.is_forgetting_due());
    indexing.end_change();
    // One that's missing is left out.
    assert_eq!(next(&mut indexing, &all), Some(Step::Check("/c.lrcat".into())));
    assert_eq!(next(&mut indexing, &all), Some(Step::Rest));
    // Those ignored just now can still be undone.
    settings.ignored_at.insert("/b/x".into(), SystemTime::now());
    indexing.purge();
    assert_eq!(indexing.next(&all, &settings, |_| false), Some(Step::Rest));
  }

  #[test]
  fn low_power_mode_pauses_indexing_unless_it_was_asked_for() {
    let mut settings = Settings::default();
    let mut indexing = Indexing::new(&settings);
    let next = |indexing: &mut Indexing, settings: &Settings| indexing.next(&[], settings, |_| false);
    indexing.pretend_to_check("/a", "/bin/cat");
    indexing.add("/b".into());
    indexing.pause_if_due(&settings);
    assert_eq!(indexing.queue, ["/b"]);
    indexing.set_low_power(true);
    indexing.pause_if_due(&settings);
    indexing.pause_if_due(&settings);
    assert_eq!(indexing.queue, ["/a", "/b"]);
    assert!(indexing.end_check().unwrap().1.is_ok());
    assert_eq!(next(&mut indexing, &settings), Some(Step::Pause));

    indexing.ask();
    assert_eq!(next(&mut indexing, &settings), Some(Step::Check("/a".into())));
    assert_eq!(next(&mut indexing, &settings), Some(Step::Check("/b".into())));
    // That was all, and what comes next wasn't asked for.
    assert_eq!(next(&mut indexing, &settings), Some(Step::Rest));
    indexing.add("/a".into());
    assert_eq!(next(&mut indexing, &settings), Some(Step::Pause));
    settings.pause_in_low_power = false;
    assert_eq!(next(&mut indexing, &settings), Some(Step::Check("/a".into())));
    // With nothing left to do, there's nothing to pause.
    settings.pause_in_low_power = true;
    assert_eq!(next(&mut indexing, &settings), Some(Step::Rest));
  }

  #[test]
  fn sources_are_checked_again_after_the_hours_that_are_set() {
    let mut settings = Settings::default();
    let mut indexing = Indexing::new(&settings);
    let hours = |hours: u64| SystemTime::now() + Duration::from_secs(3600 * hours);
    // Not before the first time, which is when the app has opened.
    assert!(!indexing.is_check_due(&settings, hours(7)));
    indexing.add_all(&["/a".into()]);
    assert!(!indexing.is_check_due(&settings, hours(7)));
    assert_eq!(indexing.next(&[], &settings, |_| false), Some(Step::Check("/a".into())));
    assert!(!indexing.is_check_due(&settings, hours(5)));
    assert!(indexing.is_check_due(&settings, hours(7)));
    settings.check_hours = None;
    assert!(!indexing.is_check_due(&settings, hours(7)));
  }
}
