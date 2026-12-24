//! One binary, run two ways: the app, and (started by the app) the indexer. See PLAN.md.

mod bench;
mod engine;
mod indexer;

use std::process::ExitCode;

fn main() -> ExitCode {
  let args: Vec<String> = std::env::args().skip(1).collect();
  let args: Vec<&str> = args.iter().map(String::as_str).collect();
  let result = match args[..] {
    ["index", folder, ref options @ ..] => indexer::run(folder, options),
    ["bench", ref options @ ..] => bench::run(options),
    _ => Err(anyhow::anyhow!("the app isn't built yet")),
  };
  match result {
    Ok(()) => ExitCode::SUCCESS,
    Err(error) => {
      eprintln!("{error:#}");
      ExitCode::FAILURE
    }
  }
}
