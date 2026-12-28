//! What's left out of the sources: folders, and files and folders whose paths fit a pattern, such as `*_framed.*`.

use std::collections::HashSet;
use std::path::Path;

use globset::{Glob, GlobBuilder, GlobSet, GlobSetBuilder};

use crate::photos_library::is_library;

/// Whether this is a pattern, rather than the path of a folder.
pub fn is_pattern(rule: &str) -> bool {
  !rule.starts_with('/') || rule.contains(['*', '?'])
}

/// What someone typed, as it's saved: `~` is the home folder, and folders don't end in a slash.
pub fn tidy(typed: &str) -> String {
  let typed = typed.trim();
  let rule = match (typed.strip_prefix("~/"), std::env::home_dir()) {
    (Some(rest), Some(home)) => home.join(rest).to_string_lossy().into_owned(),
    _ => typed.to_string(),
  };
  match rule.trim_end_matches('/') {
    "" => rule,
    trimmed => trimmed.to_string(),
  }
}

/// What's wrong with a pattern, if anything is.
pub fn problem(pattern: &str) -> Option<String> {
  if pattern.trim_matches(['*', '/', '.']).is_empty() {
    return Some("that would ignore everything".into());
  }
  glob(pattern).err().map(|error| error.kind().to_string())
}

/// A pattern fits anywhere, unless it starts at the root. `*` is anything in a name, and `**` any folders.
fn glob(pattern: &str) -> Result<Glob, globset::Error> {
  let anywhere = if pattern.starts_with('/') || pattern.starts_with("**/") {
    pattern.to_string()
  } else {
    format!("**/{pattern}")
  };
  // Cameras write names like IMG_0001.JPG, which `*.jpg` should fit.
  GlobBuilder::new(&anywhere)
    .literal_separator(true)
    .case_insensitive(true)
    .build()
}

#[derive(Clone, Debug, Default)]
pub struct Ignored {
  folders: HashSet<String>,
  patterns: GlobSet,
}

impl Ignored {
  /// Patterns with something wrong ignore nothing.
  pub fn new(rules: &[String]) -> Self {
    let (patterns, folders): (Vec<&String>, Vec<&String>) = rules.iter().partition(|rule| is_pattern(rule));
    let mut globs = GlobSetBuilder::new();
    for glob in patterns.into_iter().filter_map(|pattern| glob(pattern).ok()) {
      globs.add(glob);
    }
    Ignored {
      folders: folders.into_iter().cloned().collect(),
      patterns: globs.build().unwrap_or_default(),
    }
  }

  /// Whether the file or folder at `path`, or a folder around it, is ignored. Only what's inside the folder `within`
  /// counts: one that was added as a source isn't ignored, whatever it's in or called. Neither is an Apple Photos
  /// library, which is always a source of its own.
  pub fn covers(&self, path: &str, within: &str) -> bool {
    if self.folders.is_empty() && self.patterns.is_empty() {
      return false;
    }
    let around = within.trim_end_matches('/').len().max(1);
    Path::new(path)
      .ancestors()
      .filter_map(Path::to_str)
      .take_while(|path| path.len() > around && !is_library(path.as_ref()))
      .any(|path| self.folders.contains(path) || self.patterns.is_match(path))
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn ignored(rules: &[&str]) -> Ignored {
    Ignored::new(&rules.iter().map(|rule| rule.to_string()).collect::<Vec<_>>())
  }

  #[test]
  fn patterns_fit_files_and_folders_anywhere() {
    for (rule, fits, others) in [
      (
        "**/*_framed.*",
        &["/pics/a_framed.jpg", "/pics/in/B_FRAMED.TIF"][..],
        &["/pics/framed.jpg", "/pics/a_framed/x.jpg"][..],
      ),
      ("*_framed.*", &["/pics/in/a_framed.jpg"], &["/pics/a.jpg"]),
      (
        "exports",
        &["/pics/exports/x.jpg", "/pics/in/Exports/deep/x.jpg"],
        &["/pics/exports 2/x.jpg", "/pics/exports.jpg"],
      ),
      (
        "2019/small",
        &["/pics/2019/small/x.jpg"],
        &["/pics/2019/in/small/x.jpg", "/pics/small/x.jpg"],
      ),
      (
        "/pics/*/small",
        &["/pics/a/small/x.jpg"],
        &["/pics/a/b/small/x.jpg", "/other/pics/a/small/x.jpg"],
      ),
      ("*.{png,gif}", &["/pics/x.PNG", "/pics/x.gif"], &["/pics/x.jpg"]),
    ] {
      let ignored = ignored(&[rule]);
      assert!(is_pattern(rule) && problem(rule).is_none(), "{rule}");
      for path in fits {
        assert!(ignored.covers(path, "/pics"), "{rule} {path}");
      }
      for path in others {
        assert!(!ignored.covers(path, ""), "{rule} {path}");
      }
    }
    for wrong in ["*", "**/*", "*.*", "a[", "{a"] {
      assert!(problem(wrong).is_some(), "{wrong}");
    }
  }

  #[test]
  fn folders_are_taken_literally_and_sources_arent_ignored() {
    let ignored = ignored(&["/pics/[b] {c,d}", "exports"]);
    assert!(ignored.covers("/pics/[b] {c,d}/deep/x.jpg", "/pics"));
    assert!(!ignored.covers("/pics/b c/x.jpg", "/pics") && !ignored.covers("/pics/[b] {c,d} 2/x.jpg", "/pics"));
    assert!(!ignored.covers("/pics/exports/own/x.jpg", "/pics/exports/own"));
    assert!(!ignored.covers("/exports/x.jpg", "/exports") && ignored.covers("/exports/exports/x.jpg", "/exports"));
    assert!(ignored.covers("/exports/x.jpg", "/"));
  }

  #[test]
  fn tidies_what_was_typed() {
    let home = std::env::home_dir().unwrap();
    assert_eq!(tidy(" ~/Pictures/in/ "), home.join("Pictures/in").to_str().unwrap());
    assert_eq!(["exports/", "/", " *.png", ""].map(tidy), ["exports", "/", "*.png", ""]);
  }
}
