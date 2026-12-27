//! Which of the added folders and catalogs aren't there, such as those on a drive that isn't plugged in.

use std::collections::{BTreeSet, HashMap};
use std::os::macos::fs::MetadataExt;
use std::path::Path;

use crate::folders::Source;
use crate::paths::SourcePath;

/// What isn't there of a source.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Missing {
  /// None of it can be used.
  pub is_all: bool,
  /// The drives to plug in, by name.
  pub drives: BTreeSet<String>,
  /// The missing folders. Photos in them can't be shown.
  pub folders: Vec<String>,
}

impl Missing {
  /// Whether it's worth telling. A Lightroom catalog can list folders that were deleted long ago, which isn't.
  pub fn is_notable(&self) -> bool {
    self.is_all || !self.drives.is_empty()
  }

  pub fn explain(&self) -> String {
    let drives: Vec<String> = self.drives.iter().map(|drive| format!("“{drive}”")).collect();
    let back = if self.is_all {
      "Its photos are hidden until it's back."
    } else {
      "The photos on it are hidden until it's back."
    };
    match drives.as_slice() {
      [] => format!("Couldn't find {}. {back}", self.folders.join(", ")),
      [drive] => format!("Couldn't find the drive {drive}. {back}"),
      drives => format!(
        "Couldn't find the drives {}. {}",
        drives.join(", "),
        back
          .replace("on it are", "on them are")
          .replace("it's back", "they're back")
      ),
    }
  }
}

/// The name of the drive that the path is on, if that isn't plugged in.
fn missing_drive(path: &str, volumes: &Path) -> Option<String> {
  let name = Path::new(path).strip_prefix(volumes).ok()?.iter().next()?;
  let drive = volumes.join(name);
  let is_there = match (std::fs::metadata(&drive), std::fs::metadata(volumes)) {
    // An empty folder can stay behind where a drive was. A drive is a file system of its own.
    (Ok(drive), Ok(volumes)) => drive.st_dev() != volumes.st_dev(),
    (Err(error), _) => error.kind() == std::io::ErrorKind::PermissionDenied,
    _ => true,
  };
  (!is_there).then(|| name.to_string_lossy().into_owned())
}

fn is_there(path: &str) -> bool {
  match std::fs::metadata(path) {
    Ok(_) => true,
    // It's there, only not for this app.
    Err(error) => error.kind() == std::io::ErrorKind::PermissionDenied,
  }
}

/// Whether the file or folder isn't there, such as because its drive isn't.
pub fn is_missing(path: &str) -> bool {
  missing_drive(path, Path::new("/Volumes")).is_some() || !is_there(path)
}

/// What's missing of each source, by its path. This can take long, if a drive is slow to answer.
pub fn missing(sources: &[Source]) -> HashMap<SourcePath, Missing> {
  let find = |source: &Source| find(source, Path::new("/Volumes"));
  sources
    .iter()
    .filter_map(|source| Some((source.path().clone(), find(source)?)))
    .collect()
}

fn find(source: &Source, volumes: &Path) -> Option<Missing> {
  let mut missing = Missing::default();
  let mut check = |path: &str| {
    let drive = missing_drive(path, volumes);
    let is_missing = drive.is_some() || !is_there(path);
    if is_missing {
      missing.drives.extend(drive);
      missing.folders.push(path.to_string());
    }
    is_missing
  };
  let is_all = match source {
    Source::Folder(path) | Source::Unread(path) => check(path.as_str()),
    Source::Catalog(catalog) => {
      let is_gone = check(catalog.path.as_str());
      let roots = catalog.roots.iter().filter(|root| check(&root.path)).count();
      is_gone || (roots > 0 && roots == catalog.roots.len())
    }
  };
  missing.is_all = is_all;
  (!missing.folders.is_empty()).then_some(missing)
}

#[cfg(test)]
mod tests {
  use std::collections::HashSet;

  use super::*;
  use crate::catalog::{Catalog, Root};

  #[test]
  fn tells_drives_from_folders() {
    let directory = tempfile::tempdir().unwrap();
    let volumes = directory.path().join("Volumes");
    std::fs::create_dir_all(volumes.join("Left/photos")).unwrap();
    let path = |path: &str| volumes.join(path).to_string_lossy().into_owned();
    let folder = |path: String| find(&Source::Folder(path.into()), &volumes);

    let gone = folder(path("Archive/2019")).unwrap();
    assert!(gone.is_all);
    assert_eq!(gone.drives.iter().collect::<Vec<_>>(), ["Archive"]);
    assert_eq!(gone.folders, [path("Archive/2019")]);
    assert!(gone.explain().contains("the drive “Archive”"));
    // Only a folder where a drive was.
    assert!(folder(path("Left/photos")).is_some());

    let here = directory.path().to_string_lossy().into_owned();
    assert_eq!(folder(here.clone()), None);
    let deleted = folder(format!("{here}/deleted")).unwrap();
    assert!(deleted.is_all && deleted.drives.is_empty());
    assert!(deleted.explain().contains("/deleted"));
  }

  #[test]
  fn a_catalog_can_miss_some_of_its_folders() {
    let directory = tempfile::tempdir().unwrap();
    let here = directory.path().to_string_lossy().into_owned();
    let volumes = directory.path().join("Volumes");
    let catalog = |roots: &[&str]| {
      let mut catalog = Catalog::of_library(&here.as_str().into(), HashMap::new(), HashSet::new());
      catalog.roots = roots
        .iter()
        .map(|root| Root {
          name: "x".into(),
          path: root.to_string(),
        })
        .collect();
      find(&Source::Catalog(catalog.into()), &volumes)
    };
    let drive = format!("{here}/Volumes/Archive/a");
    let deleted = format!("{here}/deleted");
    std::fs::create_dir(&volumes).unwrap();
    assert_eq!(catalog(&[&here]), None);
    assert_eq!(catalog(&[]), None);
    let some = catalog(&[&here, &drive]).unwrap();
    assert!(!some.is_all && some.is_notable());
    assert!(!catalog(&[&here, &deleted]).unwrap().is_notable());
    assert!(catalog(&[&drive]).unwrap().is_all);
  }
}
