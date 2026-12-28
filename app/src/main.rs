//! One binary, run two ways: the app, and (started by the app) the indexer. See PLAN.md.

mod app;
mod bench;
mod catalog;
mod collections;
mod drop_hint;
mod engine;
mod export;
mod faces;
mod facts;
mod folders;
mod group;
mod ignored;
mod indexer;
mod indexing;
mod layout;
mod library;
mod missing;
mod native;
mod newest;
mod numbers;
mod order;
mod paths;
mod people;
mod photo_cache;
mod photos_library;
mod portraits;
mod promises;
mod saliency;
mod status;
mod store;
mod style;
mod threads;
mod thumbs;
mod turns;
mod upkeep;
mod upright;
mod watch;
mod window;

use std::process::ExitCode;

fn main() -> ExitCode {
  let args: Vec<String> = std::env::args().skip(1).collect();
  let args: Vec<&str> = args.iter().map(String::as_str).collect();
  let result = match args[..] {
    ["index", folder, ref options @ ..] => indexer::run(&folder.into(), options),
    ["bench", ref options @ ..] => bench::run(options),
    [] => {
      app::run();
      Ok(())
    }
    _ => Err(anyhow::anyhow!("unknown arguments: {}", args.join(" "))),
  };
  match result {
    Ok(()) => ExitCode::SUCCESS,
    Err(error) => {
      eprintln!("{error:#}");
      ExitCode::FAILURE
    }
  }
}
