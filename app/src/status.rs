//! What the line at the bottom says about the index: what's going on, and apart from that, what has gone wrong. An
//! error stays until the same thing works, whatever else is done in the meantime.

use std::fmt::Display;

use crate::paths::SourcePath;

/// What's going on.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Activity {
  #[default]
  Nothing,
  /// There's something to do, but not in Low Power Mode.
  Paused,
  Busy(String),
}

/// What can go wrong, each on its own.
#[derive(Clone, Debug, PartialEq)]
pub enum About {
  Searching,
  Grouping,
  /// A source.
  Indexing(SourcePath),
  /// A catalog.
  Reading(SourcePath),
  /// A source, from where it was.
  Moving(SourcePath),
  CleaningUp,
  Watching,
  SavingGalleries,
  SavingSettings,
  SavingRotation,
  SavingFolders,
  SavingNames,
  FindingPeople,
  /// Something that was asked for and can't be done.
  Asked,
}

impl About {
  fn explain(&self, error: impl Display) -> String {
    match self {
      // These say it themselves.
      About::Searching | About::Grouping | About::Reading(_) | About::Asked => format!("{error:#}"),
      About::Indexing(source) => format!("Couldn't index {source}: {error:#}"),
      About::Moving(source) => format!("Couldn't change where {source} is: {error:#}"),
      About::CleaningUp => format!("Couldn't clean up the index: {error:#}"),
      About::Watching => format!("Couldn't watch folders: {error:#}"),
      About::SavingGalleries => format!("Couldn't save your galleries: {error:#}"),
      About::SavingSettings => format!("Couldn't save the settings: {error:#}"),
      About::SavingRotation => format!("Couldn't save the rotation: {error:#}"),
      About::SavingFolders => format!("Couldn't save the folders: {error:#}"),
      About::SavingNames => format!("Couldn't save the names: {error:#}"),
      About::FindingPeople => format!("Couldn't tell who's in the photos: {error:#}"),
    }
  }
}

#[derive(Debug, Default)]
pub struct Status {
  pub activity: Activity,
  /// The latest first.
  problems: Vec<(About, String)>,
}

impl Status {
  pub fn fail(&mut self, about: About, error: impl Display) {
    let problem = about.explain(error);
    self.settle(&about);
    self.problems.insert(0, (about, problem));
  }

  /// That's no longer a problem.
  pub fn settle(&mut self, about: &About) {
    self.problems.retain(|(other, _)| other != about);
  }

  /// Fails or settles it, by how it went.
  pub fn note<E: Display>(&mut self, about: About, result: Result<(), E>) {
    match result {
      Ok(()) => self.settle(&about),
      Err(error) => self.fail(about, error),
    }
  }

  /// Settles what's about sources that aren't these.
  pub fn keep_sources(&mut self, sources: &[SourcePath]) {
    self.problems.retain(|(about, _)| match about {
      About::Indexing(source) | About::Reading(source) | About::Moving(source) => sources.contains(source),
      _ => true,
    });
  }

  /// The source isn't there, which the sidebar shows, and explains that it can't be read.
  pub fn miss(&mut self, source: &SourcePath) {
    self.settle(&About::Indexing(source.clone()));
    self.settle(&About::Reading(source.clone()));
  }

  pub fn problem(&self, about: &About) -> Option<&str> {
    let mut problems = self.problems.iter();
    problems.find_map(|(other, problem)| (other == about).then_some(problem.as_str()))
  }

  /// Nothing if the index is up to date and nothing is wrong.
  pub fn text(&self) -> Option<String> {
    let activity = match &self.activity {
      Activity::Nothing => None,
      Activity::Paused => Some("paused in low power mode"),
      Activity::Busy(doing) => Some(doing.as_str()),
    };
    let problems = self.problems.iter().map(|(_, problem)| problem.as_str());
    let all: Vec<&str> = activity.into_iter().chain(problems).collect();
    (!all.is_empty()).then(|| all.join(" · "))
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn an_error_stays_until_the_same_thing_works() {
    let mut status = Status::default();
    assert_eq!(status.text(), None);
    let indexing = |source: &str| About::Indexing(source.into());
    status.fail(indexing("/a"), "it stopped");
    status.fail(About::Searching, "no such photo");
    status.activity = Activity::Busy("indexing 3/10".into());
    let both = "indexing 3/10 · no such photo · Couldn't index /a: it stopped";
    assert_eq!(status.text().as_deref(), Some(both));
    // Others don't change that.
    status.activity = Activity::Nothing;
    status.settle(&indexing("/b"));
    status.note(About::Searching, Ok::<_, String>(()));
    assert_eq!(status.text().as_deref(), Some("Couldn't index /a: it stopped"));
    // It's only said once.
    status.fail(indexing("/a"), "it stopped again");
    assert_eq!(status.text().as_deref(), Some("Couldn't index /a: it stopped again"));
    status.keep_sources(&["/b".into()]);
    assert_eq!(status.text(), None);
  }
}
