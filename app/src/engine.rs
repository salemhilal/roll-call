//! What the app and the indexer share: where the data is, and opening the index and the models.

use std::path::PathBuf;

use anyhow::{Context, Result};
use rclip::db::{Db, VectorCacheReset};
use rclip::model::download::ModelFiles;
use rclip::model::{Model, TextQueries};
use rclip::search::{Query, Search, SearchError, SearchResult};
use rclip::walk::PathFilter;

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

  /// The best matches in every indexed folder: the index is the app's own, so everything in it is wanted.
  pub fn search(&self, text: &str, limit: usize) -> Result<Vec<SearchResult>, SearchError> {
    let search = Search {
      db: &self.db,
      model: &self.model,
      filter: &self.filter,
      directory: "/",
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
