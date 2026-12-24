//! What the app and the indexer share: where the data is, and opening the index and the models.

use std::path::PathBuf;

use anyhow::{Context, Result};
use rclip::db::{Db, VectorCacheReset};
use rclip::model::download::ModelFiles;
use rclip::model::{Model, TextQueries};
use rclip::search::{Query, Search, SearchError, SearchResult};
use rclip::walk::PathFilter;

use crate::folders::contains;

/// The app's own data directory, apart from the rclip command's. `RCLIP_MAC_DATADIR` overrides it for tests.
pub fn datadir() -> Result<PathBuf> {
  let datadir = match std::env::var_os("RCLIP_MAC_DATADIR") {
    Some(datadir) => PathBuf::from(datadir),
    None => std::env::home_dir()
      .context("no home directory")?
      .join("Library/Application Support/io.salem.rclip-mac"),
  };
  std::fs::create_dir_all(&datadir).with_context(|| format!("cannot create {}", datadir.display()))?;
  Ok(datadir)
}

/// Whether the innermost of these folders around the photo is one to search.
fn wanted(photo: &str, folders: &[String], skipped: &[String]) -> bool {
  let innermost = |folders: &[String]| {
    folders
      .iter()
      .filter(|folder| contains(folder, photo))
      .map(String::len)
      .max()
  };
  innermost(folders) > innermost(skipped)
}

/// The index and models, kept loaded between searches.
pub struct Engine {
  pub db: Db,
  pub model: Model,
  filter: PathFilter,
}

impl Engine {
  /// Downloads the models first if they're missing.
  pub fn open() -> Result<Self> {
    let datadir = datadir()?;
    let db = Db::open(&datadir.join("db.sqlite3"), VectorCacheReset::Allow)?;
    let files = ModelFiles::new(&datadir);
    files.ensure_downloaded()?;
    Ok(Engine {
      db,
      model: Model::new(files, TextQueries::Many),
      filter: PathFilter::new(&[])?,
    })
  }

  /// The best matches in these folders, best first. The index is the app's own, so "/" is everything wanted.
  /// `skipped` folders inside them are left out, except for any of the `folders` inside those.
  pub fn search(
    &self,
    text: &str,
    folders: &[String],
    skipped: &[String],
    limit: usize,
  ) -> Result<Vec<SearchResult>, SearchError> {
    let mut results = Vec::new();
    for folder in folders {
      // Enough to have the limit left without the skipped ones.
      let mut enough = limit;
      for inside in skipped.iter().filter(|inside| contains(folder, inside)) {
        enough += self.db.filepaths(inside)?.len();
      }
      results.extend(self.search_folder(text, folder, enough)?);
    }
    results.retain(|result| wanted(&result.filepath, folders, skipped));
    results.sort();
    // A folder and one inside it both find the same photo, with the same score.
    results.dedup();
    results.truncate(limit);
    Ok(results)
  }

  fn search_folder(&self, text: &str, directory: &str, limit: usize) -> Result<Vec<SearchResult>, SearchError> {
    let search = Search {
      db: &self.db,
      model: &self.model,
      filter: &self.filter,
      directory,
    };
    search.search(
      &Query {
        query: text,
        add: &[],
        subtract: &[],
      },
      limit,
      None,
    )
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn an_unchecked_folder_is_left_out_of_a_checked_one_around_it() {
    let strings = |strings: &[&str]| strings.iter().map(|string| string.to_string()).collect::<Vec<_>>();
    let (folders, skipped) = (strings(&["/a", "/a/b/c"]), strings(&["/a/b"]));
    assert!(wanted("/a/1.jpg", &folders, &skipped));
    assert!(!wanted("/a/b/1.jpg", &folders, &skipped));
    assert!(wanted("/a/b/c/1.jpg", &folders, &skipped));
    assert!(wanted("/a/1.jpg", &strings(&["/"]), &[]));
  }
}
