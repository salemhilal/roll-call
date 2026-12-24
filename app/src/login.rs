//! Opening the app at login, without its window. A launch agent does it: macOS's newer way needs the app to be in a
//! signed bundle, which it isn't yet.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

const LABEL: &str = "io.salem.rclip-mac";
/// What the app is started with at login.
pub const BACKGROUND: &str = "--background";

/// The launch agent. While its file is there, macOS starts the app at login.
pub struct LoginItem {
  file: PathBuf,
}

impl LoginItem {
  /// The user's own.
  pub fn new() -> Result<Self> {
    let home = std::env::home_dir().context("no home directory")?;
    Ok(Self::at(&home.join("Library/LaunchAgents")))
  }

  fn at(folder: &Path) -> Self {
    LoginItem {
      file: folder.join(format!("{LABEL}.plist")),
    }
  }

  pub fn is_on(&self) -> bool {
    self.file.is_file()
  }

  /// From the next login on: this neither starts nor stops anything now.
  pub fn set(&self, on: bool) -> Result<()> {
    if on {
      return self.write(&std::env::current_exe()?);
    }
    match std::fs::remove_file(&self.file) {
      Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
      _ => Ok(()),
    }
  }

  /// If the app has moved, has macOS start it where it is now.
  pub fn follow(&self, app: &Path) -> Result<()> {
    let Ok(agent) = std::fs::read_to_string(&self.file) else {
      return Ok(());
    };
    let started = agent
      .split_once("<array>\n    <string>")
      .and_then(|(_, rest)| rest.split_once("</string>"));
    match started {
      Some((path, _)) if Path::new(&unescaped(path)).exists() => Ok(()),
      _ => self.write(app),
    }
  }

  fn write(&self, app: &Path) -> Result<()> {
    let folder = self.file.parent().context("no folder")?;
    std::fs::create_dir_all(folder)?;
    let app = escaped(app.to_str().context("the app's path isn't text")?);
    let agent = format!(
      r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{app}</string>
    <string>{BACKGROUND}</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>LimitLoadToSessionType</key>
  <string>Aqua</string>
  <key>ProcessType</key>
  <string>Interactive</string>
</dict>
</plist>
"#
    );
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    std::io::Write::write_all(&mut file, agent.as_bytes())?;
    file.persist(&self.file)?;
    Ok(())
  }
}

fn escaped(text: &str) -> String {
  text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn unescaped(text: &str) -> String {
  text.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn turns_on_and_off_and_follows_the_app() {
    let directory = tempfile::tempdir().unwrap();
    let item = LoginItem::at(&directory.path().join("LaunchAgents"));
    let app = directory.path().join("this & <that>");
    // Off stays off.
    item.follow(&app).unwrap();
    item.set(false).unwrap();
    assert!(!item.is_on());

    item.set(true).unwrap();
    assert!(item.is_on());
    let before = std::fs::read(&item.file).unwrap();
    // This test's own program is still where it was.
    item.follow(&app).unwrap();
    assert_eq!(std::fs::read(&item.file).unwrap(), before);

    std::fs::write(&app, "").unwrap();
    item.write(&directory.path().join("gone")).unwrap();
    item.follow(&app).unwrap();
    // macOS's own reader, which also says whether the file is right.
    let read = std::process::Command::new("/usr/bin/plutil")
      .args(["-extract", "ProgramArguments.0", "raw"])
      .arg(&item.file)
      .output()
      .unwrap();
    assert!(read.status.success());
    assert_eq!(String::from_utf8(read.stdout).unwrap().trim(), app.to_str().unwrap());

    item.set(false).unwrap();
    assert!(!item.is_on());
  }
}
