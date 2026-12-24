//! What was added to search, folders and Lightroom catalogs, and the sidebar's tree of them.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use crate::catalog::Catalog;

#[derive(Clone, Debug)]
pub enum Source {
  Folder(String),
  Catalog(Arc<Catalog>),
}

impl Source {
  pub fn path(&self) -> &str {
    match self {
      Source::Folder(path) => path,
      Source::Catalog(catalog) => &catalog.path,
    }
  }

  fn contains(&self, photo: &str) -> bool {
    match self {
      Source::Folder(path) => contains(path, photo),
      Source::Catalog(catalog) => catalog.contains(photo),
    }
  }

  /// The photo's path from the folder it was found through, if it's in this.
  pub fn shorten<'a>(&self, photo: &'a str) -> Option<&'a str> {
    if !self.contains(photo) {
      return None;
    }
    self.roots().into_iter().find_map(|(_, root)| relative(photo, root))
  }

  /// The folders right under it in the tree that it begins at, and their names. An added folder begins at itself.
  fn roots(&self) -> Vec<(Option<&str>, &str)> {
    match self {
      Source::Folder(path) => vec![(None, path)],
      Source::Catalog(catalog) => catalog
        .roots
        .iter()
        .map(|root| (Some(&*root.name), &*root.path))
        .collect(),
    }
  }
}

/// A folder in the tree. The same folder can be there twice: in an added folder, and in a catalog.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Place {
  pub source: String,
  /// The same as the source for the whole of it.
  pub folder: String,
}

impl Place {
  pub fn contains(&self, sources: &[Source], photo: &str) -> bool {
    (self.folder == self.source || contains(&self.folder, photo))
      && sources
        .iter()
        .any(|source| source.path() == self.source && source.contains(photo))
  }
}

/// A line of the tree.
#[derive(Debug, PartialEq)]
pub struct Row {
  pub place: Place,
  pub name: String,
  /// 0 for what the user added.
  pub depth: usize,
  /// Results in it and in the folders inside it.
  pub count: usize,
  pub has_children: bool,
}

#[derive(Default)]
struct Node {
  count: usize,
  /// By name and path: a catalog's folders can share a name.
  children: BTreeMap<(String, String), Node>,
}

/// The photo's path from the folder, if it's in the folder or in one inside it.
fn relative<'a>(photo: &'a str, folder: &str) -> Option<&'a str> {
  photo.strip_prefix(folder.trim_end_matches('/'))?.strip_prefix('/')
}

pub fn contains(folder: &str, photo: &str) -> bool {
  relative(photo, folder).is_some()
}

/// Everything added, with the folders inside that hold results, except in those that are collapsed. What's `unchecked`
/// has none, though a photo in it may be a result because something else has it too.
pub fn tree(sources: &[Source], unchecked: &[String], results: &[String], collapsed: &HashSet<Place>) -> Vec<Row> {
  let mut rows = Vec::new();
  for source in sources {
    let mut top = Node::default();
    let roots = source.roots();
    let checked = !unchecked.iter().any(|path| path == source.path());
    for photo in results.iter().filter(|photo| checked && source.contains(photo)) {
      top.count += 1;
      let inside = roots
        .iter()
        .filter_map(|(name, root)| Some((name, root, relative(photo, root)?)));
      let Some((name, root, rest)) = inside.max_by_key(|(_, root, _)| root.len()) else {
        continue;
      };
      let mut node = &mut top;
      let mut path = root.trim_end_matches('/').to_string();
      if let Some(name) = name {
        node = node.children.entry((name.to_string(), path.clone())).or_default();
        node.count += 1;
      }
      let folders = rest.rsplit_once('/').map_or("", |(folders, _)| folders);
      for name in folders.split('/').filter(|name| !name.is_empty()) {
        path = format!("{path}/{name}");
        node = node.children.entry((name.to_string(), path.clone())).or_default();
        node.count += 1;
      }
    }
    let path = source.path().to_string();
    let name = Path::new(&path)
      .file_name()
      .map_or(path.clone(), |name| name.to_string_lossy().into_owned());
    add_rows(
      &top,
      Place {
        source: path.clone(),
        folder: path,
      },
      name,
      0,
      collapsed,
      &mut rows,
    );
  }
  rows
}

fn add_rows(node: &Node, place: Place, name: String, depth: usize, collapsed: &HashSet<Place>, rows: &mut Vec<Row>) {
  let open = !collapsed.contains(&place);
  let source = place.source.clone();
  rows.push(Row {
    place,
    name,
    depth,
    count: node.count,
    has_children: !node.children.is_empty(),
  });
  if open {
    for ((name, folder), child) in &node.children {
      let place = Place {
        source: source.clone(),
        folder: folder.clone(),
      };
      add_rows(child, place, name.clone(), depth + 1, collapsed, rows);
    }
  }
}

/// The nearest folder to the place, itself or one around it, that the tree still shows.
/// Nothing if its source isn't there.
pub fn nearest_shown(place: &Place, sources: &[Source], results: &[String]) -> Option<Place> {
  let source = sources.iter().find(|source| source.path() == place.source)?;
  let mut place = place.clone();
  while place.folder != place.source {
    if !source
      .roots()
      .iter()
      .any(|(_, root)| *root == place.folder || contains(root, &place.folder))
    {
      place.folder = place.source.clone();
    } else if results
      .iter()
      .any(|photo| contains(&place.folder, photo) && source.contains(photo))
    {
      break;
    } else {
      place.folder = place.folder.rsplit_once('/')?.0.to_string();
    }
  }
  Some(place)
}

/// Whether searches should find the photo: if the innermost added folder around it is checked, or a checked catalog
/// has it.
pub fn is_wanted(photo: &str, checked: &[Source], unchecked: &[Source]) -> bool {
  let innermost = |sources: &[Source]| {
    let folders = sources
      .iter()
      .filter(|source| matches!(source, Source::Folder(path) if contains(path, photo)));
    folders.map(|source| source.path().len()).max()
  };
  innermost(checked) > innermost(unchecked)
    || checked
      .iter()
      .any(|source| matches!(source, Source::Catalog(catalog) if catalog.contains(photo)))
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::catalog;

  fn strings(strings: &[&str]) -> Vec<String> {
    strings.iter().map(|string| string.to_string()).collect()
  }

  fn folder(folder: &str) -> Source {
    Source::Folder(folder.into())
  }

  fn place(source: &str, folder: &str) -> Place {
    Place {
      source: source.into(),
      folder: folder.into(),
    }
  }

  #[test]
  fn shows_added_folders_and_only_the_folders_inside_with_results() {
    let added = [folder("/pics"), folder("/empty")];
    // "/pics 2" starts the same but is another folder.
    let results = strings(&[
      "/pics/b/2/x.jpg",
      "/pics/a/x.jpg",
      "/pics/x.jpg",
      "/pics/b/y.jpg",
      "/pics 2/x.jpg",
    ]);
    let lines = |rows: &[Row]| -> Vec<String> {
      rows
        .iter()
        .map(|row| format!("{}{} {}", "-".repeat(row.depth), row.name, row.count))
        .collect()
    };
    let rows = tree(&added, &[], &results, &HashSet::new());
    assert_eq!(lines(&rows), ["pics 4", "-a 1", "-b 2", "--2 1", "empty 0"]);
    assert_eq!(rows[3].place, place("/pics", "/pics/b/2"));
    let rows = tree(&added, &[], &results, &HashSet::from([place("/pics", "/pics/b")]));
    assert_eq!(lines(&rows), ["pics 4", "-a 1", "-b 2", "empty 0"]);
    assert!(rows[2].has_children && !rows[1].has_children);
  }

  #[test]
  fn a_catalog_shows_only_its_own_photos_under_its_own_folders() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("Mine.lrcat").to_string_lossy().into_owned();
    drop(catalog::tests::write(Path::new(&file)));
    let added = [
      folder("/lr"),
      Source::Catalog(Catalog::load(&file, directory.path()).unwrap().into()),
    ];
    let results = strings(&[
      "/lr/2024/DSC_1.JPG",
      "/lr/2024/other.jpg",
      "/scans/v1.2.tif",
      "/scans/v9.tif",
      "/lr/top.jpg",
    ]);
    let rows = tree(&added, &[], &results, &HashSet::new());
    let lines: Vec<_> = rows
      .iter()
      .map(|row| format!("{}{} {}", "-".repeat(row.depth), row.name, row.count))
      .collect();
    assert_eq!(
      lines,
      [
        "lr 3",
        "-2024 2",
        "Mine.lrcat 3",
        "-Lightroom 2",
        "--2024 1",
        "-Scans 1"
      ]
    );
    let unchecked = tree(&added, &["/lr".into()], &results, &HashSet::new());
    assert_eq!((unchecked[0].count, unchecked[1].count), (0, 3));
    let shown = |place: &Place| results.iter().filter(|photo| place.contains(&added, photo)).count();
    assert_eq!(
      rows.iter().map(|row| shown(&row.place)).collect::<Vec<_>>(),
      [3, 2, 3, 2, 1, 1]
    );
    // Its folders aren't those of the added folder at the same place.
    assert_eq!(
      nearest_shown(&place(&file, "/lr/2024"), &added, &results[1..]),
      Some(place(&file, "/lr"))
    );
    assert_eq!(
      nearest_shown(&place(&file, "/lr/2024"), &added, &results[2..3]),
      Some(place(&file, &file))
    );
    assert_eq!(
      nearest_shown(&place("/lr", "/lr/2024"), &added, &results[1..]),
      Some(place("/lr", "/lr/2024"))
    );
  }

  #[test]
  fn goes_up_from_a_folder_that_lost_its_results() {
    let added = [folder("/pics")];
    let results = strings(&["/pics/b/y.jpg"]);
    let nearest = |folder| nearest_shown(&place("/pics", folder), &added, &results).map(|place| place.folder);
    assert_eq!(nearest("/pics/b").as_deref(), Some("/pics/b"));
    assert_eq!(nearest("/pics/b/2").as_deref(), Some("/pics/b"));
    assert_eq!(nearest("/pics/a/1").as_deref(), Some("/pics"));
    assert_eq!(nearest_shown(&place("/other", "/other/a"), &added, &results), None);
  }

  #[test]
  fn searches_what_is_checked() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("Mine.lrcat").to_string_lossy().into_owned();
    drop(catalog::tests::write(Path::new(&file)));
    let catalog = Source::Catalog(Catalog::load(&file, directory.path()).unwrap().into());
    let (checked, unchecked) = ([folder("/lr"), folder("/lr/a/b")], [folder("/lr/a"), catalog.clone()]);
    for (photo, wanted) in [
      ("/lr/1.jpg", true),
      ("/lr/a/1.jpg", false),
      ("/lr/a/b/1.jpg", true),
      ("/scans/v1.2.tif", false),
    ] {
      assert_eq!(is_wanted(photo, &checked, &unchecked), wanted, "{photo}");
    }
    // A checked catalog's photos are wanted even if they're in an unchecked folder.
    for (photo, wanted) in [
      ("/lr/top.jpg", true),
      ("/lr/other.jpg", false),
      ("/scans/v1.2.tif", true),
    ] {
      assert_eq!(
        is_wanted(photo, std::slice::from_ref(&catalog), &[folder("/lr")]),
        wanted,
        "{photo}"
      );
    }
  }
}
