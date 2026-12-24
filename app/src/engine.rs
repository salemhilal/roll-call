//! What the app and the indexer share: where the data is, and opening the index and the models.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use rclip::db::{Db, VectorCacheReset};
use rclip::model::download::ModelFiles;
use rclip::model::{Model, TextQueries, VECTOR_SIZE};
use rclip::search::Search;
use rclip::walk::PathFilter;

use crate::collections::Gallery;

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

/// Whether the models have been downloaded.
pub fn has_models(datadir: &Path) -> bool {
  let files = ModelFiles::new(datadir);
  files.textual().is_file() && (files.visual_coreml().is_dir() || files.visual().is_file())
}

pub fn facts_file() -> Result<PathBuf> {
  Ok(datadir()?.join("facts.sqlite3"))
}

/// Where Lightroom catalogs are copied to be read. The copies are removed right after, or if the app was stopped before
/// that, when it next opens.
pub fn scratch() -> Result<PathBuf> {
  Ok(datadir()?.join("scratch"))
}

/// How much words count next to a gallery's photos.
const TEXT_WEIGHT: f64 = 2.0;

/// What to search for: photos that fit the words, photos like a gallery's, or both.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Query {
  pub text: String,
  pub like: Option<Gallery>,
}

impl Query {
  pub fn is_empty(&self) -> bool {
    self.text.trim().is_empty() && self.like.is_none()
  }
}

/// The index and models, kept loaded between searches.
/// The index alone, which has to be there.
pub fn open_index() -> Result<Db> {
  Db::open(&datadir()?.join("db.sqlite3"), VectorCacheReset::Forbid)
}

/// What each photo looks like, as features of length 1, or zeros if it isn't in the index.
pub fn features(db: &Db, photos: &[String]) -> Result<Vec<Vec<f32>>> {
  let features = |photo: &String| -> Result<Vec<f32>> {
    let vector = db.vector(photo)?;
    Ok(vector.map_or(vec![0.0; VECTOR_SIZE], |vector| {
      rclip::vector::decode(&vector).map(|feature| feature as f32).collect()
    }))
  };
  photos.iter().map(features).collect()
}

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

  /// The best matches among the photos that `wanted` accepts, best first, and how well they match, up to 1.
  pub fn search(
    &self,
    query: &Query,
    wanted: &(dyn Fn(&str) -> bool + Sync),
    limit: usize,
  ) -> Result<Vec<(String, f32)>> {
    let mut features = vec![0.0; VECTOR_SIZE];
    if !query.text.trim().is_empty() {
      features = self.model.query_features(std::slice::from_ref(&query.text))?;
    }
    let mut like = HashSet::new();
    if let Some(gallery) = &query.like {
      like = gallery.photos.iter().map(String::as_str).collect();
      for (feature, average) in features.iter_mut().zip(self.average(&like)?) {
        // Photos are far more like each other than like any words, so words need a head start to count at all.
        *feature = *feature * TEXT_WEIGHT + average;
      }
      let length = features.iter().map(|feature| feature * feature).sum::<f64>().sqrt();
      features.iter_mut().for_each(|feature| *feature /= length);
    }
    let search = Search {
      db: &self.db,
      model: &self.model,
      filter: &self.filter,
      directory: "/",
    };
    let wanted = |photo: &str| !like.contains(photo) && wanted(photo);
    let results = search.rank_wanted(&features, &wanted, limit, None)?;
    Ok(
      results
        .into_iter()
        .map(|result| (result.filepath, result.score as f32))
        .collect(),
    )
  }

  /// What the photos have in common, as features of length 1.
  fn average(&self, photos: &HashSet<&str>) -> Result<Vec<f64>> {
    let sums = self.db.scan_vectors(
      "/",
      || vec![0.0; VECTOR_SIZE],
      |sum, photo, vector| {
        if photos.contains(photo) {
          for (total, value) in sum.iter_mut().zip(rclip::vector::decode(vector)) {
            *total += value;
          }
        }
        Ok(())
      },
    )?;
    let mut average = vec![0.0; VECTOR_SIZE];
    for sum in sums {
      for (total, value) in average.iter_mut().zip(sum) {
        *total += value;
      }
    }
    let length = average.iter().map(|value| value * value).sum::<f64>().sqrt();
    if length == 0.0 {
      bail!("None of this gallery's photos have been indexed");
    }
    Ok(average.into_iter().map(|value| value / length).collect())
  }
}
