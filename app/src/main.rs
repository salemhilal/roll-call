//! One binary, run two ways: the app, and (started by the app) the indexer. See PLAN.md.

mod app;
mod bench;
mod catalog;
mod collections;
mod drop_hint;
mod engine;
mod export;
mod facts;
mod folders;
mod group;
mod indexer;
mod layout;
mod library;
mod login;
mod missing;
mod native;
mod order;
mod photos_library;
mod promises;
mod saliency;
mod store;
mod style;
mod thumbs;
mod upkeep;
mod upright;
mod watch;
mod window;

use std::process::ExitCode;

fn main() -> ExitCode {
  let args: Vec<String> = std::env::args().skip(1).collect();
  let args: Vec<&str> = args.iter().map(String::as_str).collect();
  let result = match args[..] {
    ["index", folder, ref options @ ..] => indexer::run(folder, options),
    ["bench", ref options @ ..] => bench::run(options),
    [] => {
      app::run(false);
      Ok(())
    }
    [login::BACKGROUND] => {
      app::run(true);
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
