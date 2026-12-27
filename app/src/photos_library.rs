//! Reading which photos an Apple Photos library holds, and where their files are. Like a Lightroom catalog, only a copy
//! of its database is opened. Nothing in the library is ever changed.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::Connection;

use crate::catalog::Catalog;
use crate::paths::{Photo, PhotoPath, SourcePath};

const DATABASE: &str = "database/Photos.sqlite";
/// Seconds from 1970 to 2001, where the dates in Photos begin.
const EPOCH: i64 = 978_307_200;

pub fn is_library(path: &Path) -> bool {
  path
    .extension()
    .is_some_and(|extension| extension.eq_ignore_ascii_case("photoslibrary"))
}

/// The library that Photos makes unless told otherwise, if there is one.
pub fn usual() -> Option<std::path::PathBuf> {
  let library = std::env::home_dir()?.join("Pictures/Photos Library.photoslibrary");
  library.is_dir().then_some(library)
}

pub fn load(path: &SourcePath, scratch: &Path) -> Result<Catalog> {
  let database = AsRef::<Path>::as_ref(path).join(DATABASE);
  if let Err(error) = std::fs::File::open(&database)
    && error.kind() == std::io::ErrorKind::PermissionDenied
  {
    anyhow::bail!("macOS keeps it private: allow this app in System Settings, Privacy & Security, Full Disk Access");
  }
  let copy = crate::catalog::copy(&database, scratch)?;
  read(path, &Connection::open(copy)?)
}

fn read(path: &SourcePath, database: &Connection) -> Result<Catalog> {
  let columns = "SELECT count(*) FROM pragma_table_info('ZASSET') WHERE name = 'ZBUNDLESCOPE'";
  let has_scope = database.query_row(columns, [], |row| row.get::<_, i64>(0))? > 0;
  // Not videos, what's in the trash or hidden, the other shots of a burst, nor what others shared.
  let own = if has_scope { "AND asset.ZBUNDLESCOPE = 0" } else { "" };
  let mut statement = database
    .prepare(&format!(
      "SELECT asset.ZUUID, asset.ZDIRECTORY, asset.ZFILENAME, asset.ZADJUSTMENTSSTATE > 0, more.ZORIGINALFILENAME,
        strftime('%Y/%m', asset.ZDATECREATED + {EPOCH} + ifnull(more.ZTIMEZONEOFFSET, 0), 'unixepoch')
      FROM ZASSET asset LEFT JOIN ZADDITIONALASSETATTRIBUTES more ON more.ZASSET = asset.Z_PK
      WHERE asset.ZKIND = 0 AND asset.ZTRASHEDSTATE = 0 AND asset.ZHIDDEN = 0 AND asset.ZVISIBILITYSTATE = 0 {own}"
    ))
    .context("its version of Photos isn't one this app can read")?;
  let mut rows = statement.query([])?;
  let (mut names, mut folders) = (HashMap::new(), HashSet::new());
  while let Some(row) = rows.next()? {
    let (Some(id), Some(file)) = (row.get::<_, Option<String>>(0)?, row.get::<_, Option<String>>(2)?) else {
      continue;
    };
    let folder: String = row.get::<_, Option<String>>(1)?.unwrap_or_default();
    let is_edited: bool = row.get::<_, Option<bool>>(3)?.unwrap_or(false);
    let Some((folder, photo)) = find(path, &id, &folder, &file, is_edited) else {
      continue;
    };
    let name: String = row.get::<_, Option<String>>(4)?.unwrap_or(file);
    let month: Option<String> = row.get(5)?;
    // What it was called when it was taken, but as the kind of file it is here.
    let name = name.replace('/', ":");
    let stem = name.rsplit_once('.').map_or(&*name, |(stem, _)| stem);
    let kind = photo.rsplit_once('.').map_or("", |(_, kind)| kind).to_string();
    let month = month.as_deref().unwrap_or("no date");
    names.insert(PhotoPath::from(photo), format!("{path}/{month}/{stem}.{kind}"));
    folders.insert(folder);
  }
  Ok(Catalog::of_library(path, names, folders))
}

/// The file that shows the photo as Photos does, and the folder to index for it. An original that's only in iCloud has
/// a smaller version here.
fn find(library: &SourcePath, id: &str, folder: &str, file: &str, is_edited: bool) -> Option<(String, String)> {
  let first = id.get(..1)?;
  let edits = ["jpeg", "heic"].map(|kind| ("resources/renders", format!("{first}/{id}_1_201_a.{kind}")));
  let smaller = [
    ("resources/derivatives", format!("{first}/{id}_1_105_c.jpeg")),
    ("resources/derivatives", format!("masters/{first}/{id}_4_5005_c.jpeg")),
  ];
  let inside = |(folder, file): (&str, String)| {
    let folder = format!("{library}/{folder}");
    let file = format!("{folder}/{file}");
    (folder, file)
  };
  let original = if folder.starts_with('/') {
    // It was left where it was when it was added to Photos.
    (folder.to_string(), format!("{folder}/{file}"))
  } else {
    inside(("originals", format!("{folder}/{file}")))
  };
  let edits = edits.into_iter().filter(|_| is_edited).map(inside);
  let mut all = edits.chain([original]).chain(smaller.into_iter().map(inside));
  all.find(|(_, file)| Path::new(file).is_file())
}

/// What Photos calls the photo, whichever file shows it.
pub fn id(photo: &Photo) -> Option<&str> {
  let (folder, name) = photo.as_str().rsplit_once('/')?;
  let is_inside = Path::new(folder).ancestors().any(is_library);
  name.get(..36).filter(|_| is_inside)
}

#[cfg(test)]
pub mod tests {
  use super::*;

  /// An id that begins with this letter.
  pub fn an_id(letter: char) -> String {
    format!("{letter}0000000-0000-0000-0000-000000000000")
  }

  /// A library of six photos, of which one was edited, one has no original here, one is hidden and one in the trash.
  pub fn write(library: &Path) {
    let files = [
      "originals/A/A.heic",
      "originals/B/B.jpeg",
      "resources/renders/B/B_1_201_a.jpeg",
      "resources/derivatives/C/C_1_105_c.jpeg",
      "resources/derivatives/A/A_1_105_c.jpeg",
      "originals/D/D.jpeg",
      "originals/E/E.jpeg",
    ];
    for file in files {
      let (folder, name) = file.rsplit_once('/').unwrap();
      std::fs::create_dir_all(library.join(folder)).unwrap();
      let id = an_id(name.chars().next().unwrap());
      std::fs::write(library.join(folder).join(format!("{id}{}", &name[1..])), "x").unwrap();
    }
    std::fs::create_dir_all(library.join("database")).unwrap();
    let database = Connection::open(library.join(DATABASE)).unwrap();
    database
      .execute_batch(
        "CREATE TABLE ZASSET (Z_PK, ZUUID, ZDIRECTORY, ZFILENAME, ZADJUSTMENTSSTATE, ZDATECREATED, ZKIND, ZTRASHEDSTATE,
          ZHIDDEN, ZVISIBILITYSTATE, ZBUNDLESCOPE);
        CREATE TABLE ZADDITIONALASSETATTRIBUTES (ZASSET, ZORIGINALFILENAME, ZTIMEZONEOFFSET);",
      )
      .unwrap();
    // The last hour of 2023 in New York.
    let date = 1_704_085_200 - EPOCH - 60;
    for (number, letter, kind, is_edited, is_trashed, is_hidden) in [
      (1, 'A', "heic", 0, 0, 0),
      (2, 'B', "jpeg", 1, 0, 0),
      (3, 'C', "jpeg", 0, 0, 0),
      (4, 'D', "jpeg", 0, 1, 0),
      (5, 'E', "jpeg", 0, 0, 1),
      // Not here at all.
      (6, 'F', "jpeg", 0, 0, 0),
    ] {
      let id = an_id(letter);
      database
        .execute(
          &format!(
            "INSERT INTO ZASSET VALUES ({number}, '{id}', '{letter}', '{id}.{kind}', {is_edited}, {date}, 0,
              {is_trashed}, {is_hidden}, 0, 0)"
          ),
          [],
        )
        .unwrap();
      let more = format!("INSERT INTO ZADDITIONALASSETATTRIBUTES VALUES ({number}, 'IMG_{number}.PNG', -18000)");
      database.execute(&more, []).unwrap();
    }
  }

  #[test]
  fn finds_the_file_of_each_photo_and_when_it_was_taken() {
    let directory = tempfile::tempdir().unwrap();
    let library = directory.path().join("Mine.photoslibrary");
    write(&library);
    let path = library.to_str().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let catalog = Catalog::load(&path.into(), scratch.path()).unwrap();
    assert_eq!(std::fs::read_dir(scratch.path()).unwrap().count(), 0);
    assert_eq!(catalog.len(), 3);
    let shown = |file: String| {
      catalog
        .shown(Photo::new(&format!("{path}/{file}")))
        .map(|shown| shown[path.len()..].to_string())
    };
    let (a, b, c) = (an_id('A'), an_id('B'), an_id('C'));
    assert_eq!(shown(format!("originals/A/{a}.heic")).unwrap(), "/2023/12/IMG_1.heic");
    let edited = format!("resources/renders/B/{b}_1_201_a.jpeg");
    assert_eq!(shown(edited.clone()).unwrap(), "/2023/12/IMG_2.jpeg");
    assert_eq!(
      shown(format!("resources/derivatives/C/{c}_1_105_c.jpeg")).unwrap(),
      "/2023/12/IMG_3.jpeg"
    );
    for other in [
      format!("originals/B/{b}.jpeg"),
      format!("resources/derivatives/A/{a}_1_105_c.jpeg"),
      format!("originals/D/{}.jpeg", an_id('D')),
      format!("originals/E/{}.jpeg", an_id('E')),
    ] {
      assert_eq!(shown(other), None);
    }
    // A photo in a gallery from before it was edited.
    let before = PhotoPath::from(format!("{path}/originals/B/{b}.jpeg"));
    assert_eq!(
      catalog.now(std::slice::from_ref(&before)),
      HashMap::from([(before, format!("{path}/{edited}").into())])
    );
    assert_eq!(
      catalog.folders(),
      ["originals", "resources/derivatives", "resources/renders"].map(|folder| format!("{path}/{folder}"))
    );
  }
}
