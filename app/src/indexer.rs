//! The indexer process: indexes one folder and reports in JSON lines on stdout. The app starts it at a lower
//! priority than its own.
//!
//! It stops when its stdin closes, so it never outlives the app.

use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Result, bail};
use rclip::imaging;
use rclip::index::{self, Encoder, Event, Hooks, IndexOptions};
use rclip::search::Cancelled;
use rclip::walk::PathFilter;
use serde::{Deserialize, Serialize};

use crate::engine::Engine;

/// What the indexer tells the app.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Message {
  Progress {
    scanned: u64,
    indexed: u64,
    total: Option<u64>,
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

/// `options`: `--workers=N` sets the decoding threads.
pub fn run(folder: &str, options: &[&str]) -> Result<()> {
  let mut workers = 4;
  for option in options {
    match option.split_once('=') {
      Some(("--workers", count)) => workers = count.parse()?,
      _ => bail!("unknown option {option}"),
    }
  }
  // An unplugged drive's folder is missing: its images stay in the index.
  if !std::path::Path::new(folder).is_dir() {
    bail!("{folder} isn't available");
  }

  let cancel = Arc::new(AtomicBool::new(false));
  let stop = Arc::clone(&cancel);
  std::thread::spawn(move || {
    let _ = std::io::stdin().read_to_end(&mut Vec::new());
    stop.store(true, Ordering::Relaxed);
  });

  let engine = Engine::open()?;
  let on_event = |event: Event<'_>| match event {
    Event::Progress {
      scanned,
      indexed,
      total,
    } => send(&Message::Progress {
      scanned,
      indexed,
      total,
    }),
    Event::Warning(message) => send(&Message::Warning {
      message: message.to_string(),
    }),
  };
  let options = IndexOptions {
    batch_size: 8,
    max_pixels: Some(imaging::default_max_image_pixels(workers)),
    workers,
    hooks: Hooks {
      cancel: Some(cancel),
      on_event: Some(Box::new(on_event)),
      ..Hooks::default()
    },
  };
  let encoder = || -> Result<Encoder> {
    let encoder = engine.model.index_encoder()?;
    Ok(Box::new(move |batch| encoder.encode(batch)))
  };
  match index::ensure_index(&engine.db, encoder, &PathFilter::new(&[])?, folder, &options) {
    Ok(()) => send(&Message::Done),
    Err(error) if error.is::<Cancelled>() => send(&Message::Cancelled),
    Err(error) => return Err(error),
  }
  Ok(())
}
