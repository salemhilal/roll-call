//! Measurements for the spike: `bench [--seconds=N] [query…]` times searches, for N seconds if given,
//! which shows how they do while an indexer runs.

use std::time::{Duration, Instant};

use anyhow::Result;

use crate::engine::{Engine, Query};

/// This process's memory in MB, as Activity Monitor counts it.
fn footprint_mb() -> u64 {
  // SAFETY: the buffer is the struct the flavor asks for.
  unsafe {
    let mut usage: libc::rusage_info_v4 = std::mem::zeroed();
    libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V4, (&raw mut usage).cast());
    usage.ri_phys_footprint / 1_000_000
  }
}

fn query(text: &str) -> Query {
  Query {
    text: text.to_string(),
    like: None,
  }
}

pub fn run(options: &[&str]) -> Result<()> {
  let (flags, mut queries): (Vec<&str>, Vec<&str>) = options.iter().partition(|option| option.starts_with("--"));
  let seconds: Option<u64> = flags
    .iter()
    .find_map(|flag| flag.strip_prefix("--seconds="))
    .and_then(|n| n.parse().ok());
  if queries.is_empty() {
    queries = vec!["a yellow taxi", "a flower", "people dancing", "a reflection in water"];
  }
  let start = Instant::now();
  let engine = Engine::open()?;
  println!("open: {:?}, {} MB", start.elapsed(), footprint_mb());
  let start = Instant::now();
  engine.model.load_text()?;
  println!("load the text model: {:?}, {} MB", start.elapsed(), footprint_mb());

  if let Some(seconds) = seconds {
    let (mut times, mut errors, mut counts) = (Vec::new(), 0, Vec::new());
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(seconds) {
      let searched = Instant::now();
      if engine
        .search(&query(queries[times.len() % queries.len()]), &|_| true, 100)
        .is_err()
      {
        errors += 1;
      }
      times.push(searched.elapsed());
      counts.push(engine.db.filepaths("/")?.len());
      std::thread::sleep(Duration::from_millis(100));
    }
    times.sort();
    let at = |share: f64| times[((times.len() - 1) as f64 * share) as usize];
    println!(
      "{} searches, {errors} errors; median {:?}, p95 {:?}, max {:?}; images {:?} -> {:?}",
      times.len(),
      at(0.5),
      at(0.95),
      at(1.0),
      counts.first(),
      counts.last()
    );
    return Ok(());
  }
  println!("{} images indexed", engine.db.filepaths("/")?.len());
  for text in queries {
    let start = Instant::now();
    let results = engine.search(&query(text), &|_| true, 100)?;
    println!("{text:?}: {:?}, {} MB", start.elapsed(), footprint_mb());
    for result in results.iter().take(3) {
      println!("  {:.3} {}", result.1, result.0);
    }
  }
  Ok(())
}
