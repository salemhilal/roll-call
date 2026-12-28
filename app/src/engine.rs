//! What the app and the indexer share: where the data is, and opening the index and the models.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result, bail};
use rclip::db::{Db, VectorCacheReset};
use rclip::imaging::{preprocess, read_image};
use rclip::model::download::ModelFiles;
use rclip::model::{Model, TextQueries, VECTOR_SIZE};
use rclip::search::Search;
use rclip::walk::PathFilter;

use crate::collections::Named;
use crate::paths::{Photo, PhotoPath};
use crate::threads;

/// The app's own data directory, apart from the rclip command's. `ROLL_CALL_DATADIR` overrides it for tests.
pub fn datadir() -> Result<PathBuf> {
  let datadir = match std::env::var_os("ROLL_CALL_DATADIR") {
    Some(datadir) => PathBuf::from(datadir),
    None if cfg!(test) => bail!("tests don't use the app's own data: set ROLL_CALL_DATADIR"),
    None => {
      let support = std::env::home_dir()
        .context("no home directory")?
        .join("Library/Application Support");
      renamed(&support.join("io.salem.rclip-mac"), support.join("io.salem.roll-call"))?
    }
  };
  std::fs::create_dir_all(&datadir).with_context(|| format!("cannot create {}", datadir.display()))?;
  Ok(datadir)
}

/// The data directory, which had another name before the app was called Roll Call.
fn renamed(old: &Path, new: PathBuf) -> Result<PathBuf> {
  if old.is_dir() && !new.exists() {
    std::fs::rename(old, &new).with_context(|| format!("cannot rename {}", old.display()))?;
  }
  Ok(new)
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

/// Photos read at once when they aren't in the index: as many as the model takes.
const READ_AT_ONCE: usize = 8;

/// What to search for: photos that fit the words, photos like a gallery's or like dropped ones, or both.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Query {
  pub text: String,
  pub like: Option<Named>,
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
pub fn features(db: &Db, photos: &[PhotoPath]) -> Result<Vec<Vec<f32>>> {
  let features = |photo: &PhotoPath| -> Result<Vec<f32>> {
    let vector = db.vector(photo.as_str())?;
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
  /// The photos of the last search that aren't in the index, so that words can be added without reading them again.
  read: RefCell<HashMap<PhotoPath, Read>>,
}

/// A photo that isn't in the index.
struct Read {
  modified: Option<SystemTime>,
  /// None if it can't be read.
  features: Option<Vec<f32>>,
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
      read: RefCell::default(),
    })
  }

  /// The best matches among the photos that `wanted` accepts, best first, and how well they match, up to 1.
  pub fn search(
    &self,
    query: &Query,
    wanted: &(dyn Fn(&Photo) -> bool + Sync),
    limit: usize,
  ) -> Result<Vec<(PhotoPath, f32)>> {
    let mut features = vec![0.0; VECTOR_SIZE];
    if !query.text.trim().is_empty() {
      features = self.model.query_features(std::slice::from_ref(&query.text))?;
    }
    let mut like = HashSet::new();
    if let Some(examples) = &query.like {
      like = examples.photos.iter().map(PhotoPath::deref).collect();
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
    let wanted = |photo: &str| !like.contains(Photo::new(photo)) && wanted(Photo::new(photo));
    let results = search.rank_wanted(&features, &wanted, limit, None)?;
    Ok(
      results
        .into_iter()
        .map(|result| (result.filepath.into(), result.score as f32))
        .collect(),
    )
  }

  /// What the photos have in common, as features of length 1. Those that aren't in the index are read.
  fn average(&self, photos: &HashSet<&Photo>) -> Result<Vec<f64>> {
    let mut average = vec![0.0; VECTOR_SIZE];
    let mut others = Vec::new();
    for &photo in photos {
      match self.db.vector(photo.as_str())? {
        Some(vector) => add(&mut average, rclip::vector::decode(&vector)),
        None => others.push(photo),
      }
    }
    self.read(&others)?;
    for features in self.read.borrow().values().filter_map(|read| read.features.as_ref()) {
      add(&mut average, features.iter().map(|&value| f64::from(value)));
    }
    let length = average.iter().map(|value| value * value).sum::<f64>().sqrt();
    if length == 0.0 {
      bail!("Couldn't read the photos to find others like them");
    }
    Ok(average.into_iter().map(|value| value / length).collect())
  }

  /// Has exactly these photos in `read`.
  fn read(&self, photos: &[&Photo]) -> Result<()> {
    let modified = |photo: &Photo| std::fs::metadata(photo).and_then(|metadata| metadata.modified()).ok();
    let mut read = self.read.borrow_mut();
    let wanted: HashSet<&Photo> = photos.iter().copied().collect();
    read.retain(|photo, read| wanted.contains(&**photo) && read.modified == modified(photo));
    let new: Vec<&Photo> = photos
      .iter()
      .copied()
      .filter(|photo| !read.contains_key(*photo))
      .collect();
    if new.is_empty() {
      return Ok(());
    }
    // The indexer's, so that the features are like those in the index. It's only kept while it's needed.
    let encoder = self.model.index_encoder()?;
    for photos in new.chunks(READ_AT_ONCE) {
      let inputs = threads::read(photos, photos.len(), |photo| input(photo));
      let batch: Vec<f32> = inputs.iter().flatten().flatten().copied().collect();
      let features = if batch.is_empty() {
        Vec::new()
      } else {
        encoder.encode(&batch)?
      };
      let mut features = features.chunks(VECTOR_SIZE).map(<[f32]>::to_vec);
      for (photo, input) in photos.iter().zip(&inputs) {
        let features = input.as_ref().and_then(|_| features.next());
        let modified = modified(photo);
        read.insert((*photo).to_owned(), Read { modified, features });
      }
    }
    Ok(())
  }
}

/// What the model takes for a photo, or nothing if it can't be read.
fn input(photo: &Photo) -> Option<Vec<f32>> {
  let image = read_image(photo.as_str(), None, Some(preprocess::IMAGE_SIZE)).ok()?;
  Some(preprocess::preprocess(&image))
}

fn add(sum: &mut [f64], features: impl Iterator<Item = f64>) {
  for (total, value) in sum.iter_mut().zip(features) {
    *total += value;
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn data_from_before_the_app_was_renamed_is_kept() {
    let support = tempfile::tempdir().unwrap();
    let (old, new) = (support.path().join("old"), support.path().join("new"));
    std::fs::create_dir(&old).unwrap();
    std::fs::write(old.join("turns.json"), "{}").unwrap();
    assert_eq!(renamed(&old, new.clone()).unwrap(), new);
    assert!(new.join("turns.json").is_file() && !old.exists());

    // Never over what's there already.
    std::fs::create_dir(&old).unwrap();
    renamed(&old, new.clone()).unwrap();
    assert!(new.join("turns.json").is_file() && old.is_dir());
  }

  /// `ROLL_CALL_DATADIR=… LIKE=<photo> cargo test -- --ignored like_a_file`, with an index that has the photo.
  #[test]
  #[ignore = "needs the models and an index"]
  fn finds_photos_like_a_file_that_isnt_indexed() {
    let photo = std::env::var("LIKE").unwrap();
    let directory = tempfile::tempdir().unwrap();
    let copy = directory.path().join(Path::new(&photo).file_name().unwrap());
    std::fs::copy(&photo, &copy).unwrap();
    let broken = directory.path().join("broken.jpg");
    std::fs::write(&broken, "not a photo").unwrap();
    let engine = Engine::open().unwrap();
    let like = |photos: &[&Path]| {
      let photos = photos.iter().map(|photo| photo.to_str().unwrap().into()).collect();
      let query = Query {
        text: String::new(),
        like: Some(Named {
          name: "dropped".into(),
          photos,
        }),
      };
      let start = std::time::Instant::now();
      let found = engine.search(&query, &|_| true, 10);
      println!("{:?}", start.elapsed());
      found
    };
    for photos in [&[copy.as_path()][..], &[&broken, &copy], &[&copy]] {
      let found = like(photos).unwrap();
      println!("{found:#?}");
      assert_eq!(found[0].0, *photo);
      assert!(found[0].1 > 0.98, "{}", found[0].1);
    }
    assert!(like(&[&broken]).is_err());
    // One that's in the index isn't found as like itself.
    let found = like(&[Path::new(&photo)]).unwrap();
    assert!(found.iter().all(|(other, _)| *other != *photo));
  }
}
