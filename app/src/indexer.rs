//! The indexer process: indexes one folder or Lightroom catalog and reports in JSON lines on stdout. The app starts it at a lower
//! priority than its own.
//!
//! It stops when its stdin closes, so it never outlives the app.

use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use anyhow::{Result, bail};
use rclip::imaging;
use rclip::index::{self, Encoder, Event, Hooks, IndexOptions};
use rclip::search::Cancelled;
use rclip::walk::PathFilter;
use serde::{Deserialize, Serialize};

use crate::catalog::{Catalog, is_catalog};
use crate::engine::{self, Engine};
use crate::facts::{Enough, FactsDb};
use crate::folders::contains;
use crate::ignored::Ignored;
use crate::missing::is_missing;
use crate::paths::{Photo, SourcePath, photos};
use crate::{faces, store, upkeep, upright};

/// What the indexer tells the app.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Message {
  Progress {
    scanned: u64,
    indexed: u64,
    total: Option<u64>,
  },
  /// How many photos the filters know about.
  Facts {
    done: usize,
    total: usize,
  },
  /// How many new photos have been looked at to see which way up they are.
  Rotations {
    done: usize,
    total: usize,
  },
  /// How many new photos have been looked at to find faces.
  Faces {
    done: usize,
    total: usize,
  },
  Warning {
    message: String,
  },
  Done,
  Cancelled,
}

fn send(message: &Message) {
  let mut stdout = std::io::stdout().lock();
  // The app may be gone; its closed stdin stops the indexing.
  if let Ok(line) = serde_json::to_string(message) {
    let _ = writeln!(stdout, "{line}").and_then(|()| stdout.flush());
  }
}

/// What to skip in the folder: what rclip always does, and what's ignored in it.
fn without(folder: &str, ignored: &Arc<Ignored>) -> Result<PathFilter> {
  let (folder, ignored) = (folder.to_string(), Arc::clone(ignored));
  let also = move |path: &Path| {
    let path = Path::new(&folder).join(path);
    path.to_str().is_some_and(|path| ignored.covers(path, &folder))
  };
  Ok(PathFilter::new(&[])?.and(Arc::new(also)))
}

/// Indexes a folder, or the photos of a Lightroom catalog. `options`: `--workers=N` sets the decoding threads, and
/// `--facts` also works out what the filters need to know about each photo, so that searches don't have to.
/// `--upright` finds out which way up photos are that don't say so, and `--faces` finds the faces in them.
/// `--ignore=RULE`, any number of times, leaves out a folder inside, or what fits a pattern. What was indexed there
/// before stays in the index.
pub fn run(source: &SourcePath, options: &[&str]) -> Result<()> {
  let (mut workers, mut facts, mut ignored) = (4, false, Vec::new());
  let (mut rotations, mut faces) = (false, false);
  for option in options {
    match option.split_once('=') {
      Some(("--workers", count)) => workers = count.parse()?,
      Some(("--ignore", rule)) => ignored.push(rule.to_string()),
      None if *option == "--facts" => facts = true,
      None if *option == "--upright" => rotations = true,
      None if *option == "--faces" => faces = true,
      _ => bail!("unknown option {option}"),
    }
  }

  let ignored = Arc::new(Ignored::new(&ignored));

  let cancel = Arc::new(AtomicBool::new(false));
  let stop = Arc::clone(&cancel);
  std::thread::spawn(move || {
    let _ = std::io::stdin().read_to_end(&mut Vec::new());
    stop.store(true, Ordering::Relaxed);
  });

  let filter = PathFilter::new(&[])?;
  let catalog = is_catalog(source.as_str())
    .then(|| Catalog::load(source, &engine::scratch()?))
    .transpose()?
    .map(Arc::new);
  let mut folders = match &catalog {
    Some(catalog) => catalog.folders_to_index(&filter),
    None => vec![source.to_string()],
  };
  if catalog.is_some() {
    // A folder that was added itself isn't ignored, whatever it's in.
    folders.retain(|folder| !ignored.covers(folder, ""));
    if folders.is_empty() {
      send(&Message::Done);
      return Ok(());
    }
  }
  // An unplugged drive's folder is missing: its images stay in the index.
  let all = folders.clone();
  folders.retain(|folder| std::path::Path::new(folder).is_dir() && !is_missing(folder));
  if folders.is_empty() {
    bail!("{source} isn't available");
  }

  let engine = Engine::open()?;
  let mut facts_db = FactsDb::open(&engine::facts_file()?)?;
  // Someone may still tell where these are now.
  let added: Vec<SourcePath> = store::load(&engine::datadir()?.join("folders.json"))?;
  let elsewhere: Vec<SourcePath> = added.into_iter().filter(|source| is_missing(source.as_str())).collect();
  // Counted over all of a catalog's folders.
  let catalog_photos = catalog.as_ref().map(|catalog| catalog.len() as u64);
  let before = Arc::new(AtomicU64::new(0));
  let last = Arc::new(AtomicU64::new(0));
  let (earlier, latest) = (Arc::clone(&before), Arc::clone(&last));
  let on_event = move |event: Event<'_>| match event {
    Event::Progress {
      scanned,
      indexed,
      total,
    } => {
      latest.store(scanned, Ordering::Relaxed);
      let scanned = scanned + earlier.load(Ordering::Relaxed);
      let total = catalog_photos.map(|photos| photos.max(scanned)).or(total);
      send(&Message::Progress {
        scanned,
        indexed,
        total,
      });
    }
    Event::Warning(message) => send(&Message::Warning {
      message: message.to_string(),
    }),
  };
  // A Photos library also has the files of hidden and deleted photos, which are nobody's business.
  let library = catalog.clone().filter(|catalog| catalog.is_library());
  let wanted = library
    .clone()
    .map(|library| -> index::Wanted { Box::new(move |photo| library.contains(Photo::new(photo))) });
  let options = IndexOptions {
    batch_size: 8,
    max_pixels: Some(imaging::default_max_image_pixels(workers)),
    workers,
    hooks: Hooks {
      cancel: Some(Arc::clone(&cancel)),
      on_event: Some(Box::new(on_event)),
      wanted,
      ..Hooks::default()
    },
  };
  let mut failed = None;
  for folder in &folders {
    let encoder = || -> Result<Encoder> {
      let encoder = engine.model.index_encoder()?;
      Ok(Box::new(move |batch| encoder.encode(batch)))
    };
    match index::ensure_index(&engine.db, encoder, &without(folder, &ignored)?, folder, &options) {
      Ok(()) => {
        if library.is_some() {
          for photo in engine.db.deleted_filepaths(folder)? {
            engine.db.forget(&photo)?;
          }
          engine.db.commit()?;
        }
        upkeep::drop_gone(&engine.db, &mut facts_db, folder, folder, &elsewhere)?;
      }
      Err(error) if error.is::<Cancelled>() => {
        send(&Message::Cancelled);
        return Ok(());
      }
      // One of a catalog's folders shouldn't keep the others from being indexed.
      Err(error) => failed = Some(error.context(format!("cannot index {folder}"))),
    }
    before.fetch_add(last.swap(0, Ordering::Relaxed), Ordering::Relaxed);
  }

  // A catalog's folders that were deleted.
  if let Some(catalog) = &catalog {
    for folder in all.iter().filter(|folder| !folders.contains(folder)) {
      let mut roots = catalog.roots.iter().map(|root| &root.path);
      if let Some(root) = roots.find(|root| contains(root, folder)) {
        upkeep::drop_gone(&engine.db, &mut facts_db, folder, root, &elsewhere)?;
      }
    }
  }

  if facts || rotations || faces {
    let mut all = Vec::new();
    for folder in &folders {
      let mut inside = photos(engine.db.filepaths(folder)?);
      inside.retain(|photo| !ignored.covers(photo.as_str(), folder));
      all.extend(inside);
    }
    all.retain(|photo| catalog.as_ref().is_none_or(|catalog| catalog.contains(photo)));
    let turned = store::load(&engine::datadir()?.join("turns.json"))?;
    if rotations {
      let progress = |done, total| send(&Message::Rotations { done, total });
      if !upright::find(&engine, &mut facts_db, &all, &turned, workers, &cancel, progress)? {
        send(&Message::Cancelled);
        return Ok(());
      }
    }
    let mut done = 0;
    for some in all.chunks(64).take_while(|_| facts) {
      if cancel.load(Ordering::Relaxed) {
        send(&Message::Cancelled);
        return Ok(());
      }
      facts_db.facts(some, workers, Enough::Everything)?;
      done += some.len();
      send(&Message::Facts { done, total: all.len() });
    }
    if faces {
      // As they're shown.
      let mut turns = facts_db.turns()?;
      turns.extend(turned);
      let progress = |done, total| send(&Message::Faces { done, total });
      match faces::look(&mut facts_db, &all, &turns, workers, &cancel, progress) {
        Ok(true) => {}
        Ok(false) => {
          send(&Message::Cancelled);
          return Ok(());
        }
        // Everything else works without them, such as while there's no connection to download the model.
        Err(error) => send(&Message::Warning {
          message: format!("cannot look for faces: {error:#}"),
        }),
      }
    }
  }
  if let Some(error) = failed {
    return Err(error);
  }
  send(&Message::Done);
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn skips_only_whats_ignored() {
    let names = ["a", "[b] {c,d}", "#1", "!no", "back\\slash", "end "];
    let mut rules: Vec<String> = names.iter().map(|name| format!("/pics/in/{name}")).collect();
    rules.push("*_framed.*".into());
    let ignored = Arc::new(Ignored::new(&rules));
    for root in ["/pics", "/pics/in", "/"] {
      let filter = without(root, &ignored).unwrap();
      for name in names {
        assert!(
          filter.is_excluded(&format!("/pics/in/{name}/deep/x.jpg"), root),
          "{name}"
        );
      }
      assert!(filter.is_excluded("/pics/in/c/x_framed.jpg", root));
      for photo in [
        "/pics/a/x.jpg",
        "/pics/in/x.jpg",
        "/pics/in/b/x.jpg",
        "/pics/in/c/x.jpg",
        "/pics/in/a 2/x.jpg",
      ] {
        assert!(!filter.is_excluded(photo, root), "{photo}");
      }
    }
    // It was added although it's in an ignored folder.
    assert!(
      !without("/pics/in/a/b", &ignored)
        .unwrap()
        .is_excluded("/pics/in/a/b/x.jpg", "/pics/in/a/b")
    );
  }

  #[test]
  fn finds_nothing_ignored_on_disk() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().to_str().unwrap();
    for photo in [
      "1.jpg",
      "1_framed.jpg",
      "exports/2.jpg",
      "in/3.jpg",
      "in/3_FRAMED.JPG",
      "out/4.jpg",
    ] {
      let path = directory.path().join(photo);
      std::fs::create_dir_all(path.parent().unwrap()).unwrap();
      std::fs::write(path, "x").unwrap();
    }
    let rules = ["**/*_framed.*".into(), "exports".into(), format!("{root}/out")];
    let filter = without(root, &Arc::new(Ignored::new(&rules))).unwrap();
    let mut found = Vec::new();
    rclip::walk::walk(root, &filter, |entry| {
      found.push(entry.unwrap().path[root.len()..].to_string());
      true
    });
    found.sort();
    assert_eq!(found, ["/1.jpg", "/in/3.jpg"]);
  }
}
