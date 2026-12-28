//! What was added to search, folders and Lightroom catalogs, and the sidebar's tree of them.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use crate::catalog::{Catalog, is_catalog};
use crate::ignored::Ignored;
use crate::paths::{Photo, PhotoPath, SourcePath};
use crate::photos_library::is_library;

#[derive(Clone, Debug)]
pub enum Source {
  Folder(SourcePath),
  /// The path of a catalog that hasn't been read yet: which photos it has isn't known.
  Unread(SourcePath),
  Catalog(Arc<Catalog>),
}

impl Source {
  /// What was added at this path, before anything is read.
  pub fn added(path: &SourcePath) -> Self {
    if is_catalog(path.as_str()) {
      Source::Unread(path.clone())
    } else {
      Source::Folder(path.clone())
    }
  }

  pub fn path(&self) -> &SourcePath {
    match self {
      Source::Folder(path) | Source::Unread(path) => path,
      Source::Catalog(catalog) => &catalog.path,
    }
  }

  /// Whether it has the photo, as far as is known.
  pub fn contains(&self, photo: &Photo) -> bool {
    match self {
      Source::Folder(path) => holds(path.as_str(), photo),
      Source::Unread(_) => false,
      Source::Catalog(catalog) => catalog.contains(photo),
    }
  }

  /// The folders its photos are in, or nothing if that isn't known yet.
  pub fn indexed(&self) -> Option<Vec<String>> {
    match self {
      Source::Folder(path) => Some(vec![path.to_string()]),
      Source::Unread(_) => None,
      Source::Catalog(catalog) => Some(catalog.folders().to_vec()),
    }
  }

  /// Whether this folder is somewhere inside it, as far as is known.
  pub fn has_folder(&self, folder: &str) -> bool {
    match self {
      Source::Folder(path) => contains(path.as_str(), folder),
      Source::Unread(_) => false,
      Source::Catalog(catalog) => catalog
        .roots
        .iter()
        .any(|root| root.path == folder || contains(&root.path, folder)),
    }
  }

  /// Where the photo is shown, which is where it is, but for those of an Apple Photos library.
  pub fn shown<'a>(&'a self, photo: &'a Photo) -> &'a str {
    match self {
      Source::Catalog(catalog) => catalog.shown(photo).unwrap_or(photo.as_str()),
      Source::Folder(_) | Source::Unread(_) => photo.as_str(),
    }
  }

  /// The photo's path from the folder it was found through, if it's in this.
  pub fn shorten<'a>(&'a self, photo: &'a Photo) -> Option<&'a str> {
    if !self.contains(photo) {
      return None;
    }
    let photo = self.shown(photo);
    self.roots().into_iter().find_map(|(_, root)| relative(photo, root))
  }

  /// The folders right under it in the tree that it begins at, and their names. An added folder begins at itself.
  fn roots(&self) -> Vec<(Option<&str>, &str)> {
    match self {
      Source::Folder(path) => vec![(None, path.as_str())],
      Source::Unread(_) => Vec::new(),
      Source::Catalog(catalog) if catalog.is_library() => vec![(None, catalog.path.as_str())],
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
  pub source: SourcePath,
  /// The same as the source for the whole of it.
  pub folder: String,
}

impl Place {
  /// Whether it's the whole of the source.
  pub fn is_source(&self) -> bool {
    self.folder == self.source.as_str()
  }

  pub fn contains(&self, sources: &[Source], photo: &Photo) -> bool {
    let mut sources = sources.iter().filter(|source| *source.path() == self.source);
    sources.any(|source| (self.is_source() || contains(&self.folder, source.shown(photo))) && source.contains(photo))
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
  /// Selected photos are right in it, or somewhere inside it if it's collapsed.
  pub is_located: bool,
}

#[derive(Default)]
struct Node {
  count: usize,
  /// How many selected photos are in it and in the folders inside it, and right in it.
  selected: usize,
  located: usize,
  /// By name and path: a catalog's folders can share a name.
  children: BTreeMap<(String, String), Node>,
}

/// The photo's path from the folder, if it's in the folder or in one inside it.
fn relative<'a>(photo: &'a str, folder: &str) -> Option<&'a str> {
  photo.strip_prefix(folder.trim_end_matches('/'))?.strip_prefix('/')
}

pub fn contains(folder: &str, path: &(impl AsRef<str> + ?Sized)) -> bool {
  relative(path.as_ref(), folder).is_some()
}

/// The same, unless there's an Apple Photos library between them: its photos are only that's.
pub fn holds(folder: &str, path: &(impl AsRef<str> + ?Sized)) -> bool {
  relative(path.as_ref(), folder).is_some_and(|rest| !Path::new(rest).ancestors().skip(1).any(is_library))
}

impl Node {
  /// Adds a photo that's in these folders inside this one, each with its name and path.
  fn add(&mut self, folders: impl Iterator<Item = (String, String)>, is_selected: bool) {
    let mut node = self;
    let count = |node: &mut Node| {
      if is_selected {
        node.selected += 1;
      } else {
        node.count += 1;
      }
    };
    count(node);
    for folder in folders {
      node = node.children.entry(folder).or_default();
      count(node);
    }
    node.located += usize::from(is_selected);
  }
}

/// Everything added, with the folders inside that hold results or `selected` photos, except in those that are
/// collapsed. Without `collapsed`, only the folders on the way to selected photos. What's `unchecked` has no results,
/// though a photo in it may be one because something else has it too.
pub fn tree(
  sources: &[Source],
  unchecked: &[SourcePath],
  results: &[PhotoPath],
  selected: &[PhotoPath],
  collapsed: Option<&HashSet<Place>>,
) -> Vec<Row> {
  let mut rows = Vec::new();
  for source in sources {
    let mut top = Node::default();
    let roots = source.roots();
    let checked = !unchecked.iter().any(|path| path == source.path());
    let results = results.iter().filter(|_| checked).map(|photo| (photo, false));
    let selected = selected.iter().map(|photo| (photo, true));
    for (photo, is_selected) in results.chain(selected).filter(|(photo, _)| source.contains(photo)) {
      let inside = roots
        .iter()
        .filter_map(|(name, root)| Some((name, root, relative(source.shown(photo), root)?)));
      let Some((name, root, rest)) = inside.max_by_key(|(_, root, _)| root.len()) else {
        top.add(std::iter::empty(), is_selected);
        continue;
      };
      let mut path = root.trim_end_matches('/').to_string();
      let root = name.map(|name| (name.to_string(), path.clone()));
      let folders = rest.rsplit_once('/').map_or("", |(folders, _)| folders);
      let inside = folders.split('/').filter(|name| !name.is_empty()).map(|name| {
        path = format!("{path}/{name}");
        (name.to_string(), path.clone())
      });
      top.add(root.into_iter().chain(inside), is_selected);
    }
    let path = source.path();
    let name: &Path = path.as_ref();
    // Photos doesn't show what its libraries end in either.
    let name = if is_library(name) {
      name.file_stem()
    } else {
      name.file_name()
    };
    let name = name.map_or(path.to_string(), |name| name.to_string_lossy().into_owned());
    add_rows(
      &top,
      Place {
        source: path.clone(),
        folder: path.to_string(),
      },
      name,
      0,
      collapsed,
      &mut rows,
    );
  }
  rows
}

fn add_rows(
  node: &Node,
  place: Place,
  name: String,
  depth: usize,
  collapsed: Option<&HashSet<Place>>,
  rows: &mut Vec<Row>,
) {
  let open = collapsed.is_none_or(|collapsed| !collapsed.contains(&place));
  let source = place.source.clone();
  rows.push(Row {
    place,
    name,
    depth,
    count: node.count,
    // Without, there's nothing to collapse.
    has_children: collapsed.is_some() && !node.children.is_empty(),
    is_located: node.located > 0 || (!open && node.selected > 0),
  });
  if open {
    let shown = |child: &Node| collapsed.is_some() || child.selected > 0;
    for ((name, folder), child) in node.children.iter().filter(|(_, child)| shown(child)) {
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
pub fn nearest_shown(place: &Place, sources: &[Source], results: &[PhotoPath]) -> Option<Place> {
  let source = sources.iter().find(|source| *source.path() == place.source)?;
  let mut place = place.clone();
  while !place.is_source() {
    if !source
      .roots()
      .iter()
      .any(|(_, root)| *root == place.folder || contains(root, &place.folder))
    {
      place.folder = place.source.to_string();
    } else if results
      .iter()
      .any(|photo| contains(&place.folder, source.shown(photo)) && source.contains(photo))
    {
      break;
    } else {
      place.folder = place.folder.rsplit_once('/')?.0.to_string();
    }
  }
  Some(place)
}

/// Whether the photo is ignored. Folders added inside an ignored one aren't.
pub fn is_ignored(photo: &Photo, ignored: &Ignored, sources: &[Source]) -> bool {
  // Few are.
  ignored.covers(photo.as_str(), "") && {
    let folders = sources.iter().filter_map(|source| match source {
      Source::Folder(path) if holds(path.as_str(), photo) => Some(path.as_str()),
      _ => None,
    });
    ignored.covers(
      photo.as_str(),
      folders.max_by_key(|path| path.len()).unwrap_or_default(),
    )
  }
}

/// Whether searches should find the photo: if the innermost added folder around it is checked, or a checked catalog
/// has it.
pub fn is_wanted(photo: &Photo, checked: &[Source], unchecked: &[Source]) -> bool {
  let innermost = |sources: &[Source]| {
    let folders = sources
      .iter()
      .filter(|source| matches!(source, Source::Folder(path) if holds(path.as_str(), photo)));
    folders.map(|source| source.path().as_str().len()).max()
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
  use crate::photos_library;

  fn photos(paths: &[&str]) -> Vec<PhotoPath> {
    paths.iter().map(|path| PhotoPath::from(*path)).collect()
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
  fn folders_added_inside_ignored_ones_count() {
    let ignored = Ignored::new(&["/pics/a", "/pics/a/b/c", "b"].map(String::from));
    let sources = [folder("/pics"), folder("/pics/a/b")];
    let is_ignored = |photo| is_ignored(Photo::new(photo), &ignored, &sources);
    assert!(is_ignored("/pics/a/x.jpg") && is_ignored("/pics/a/b/c/x.jpg"));
    assert!(!is_ignored("/pics/x.jpg") && !is_ignored("/pics/a 2/x.jpg") && !is_ignored("/pics/a/b/x.jpg"));
  }

  #[test]
  fn shows_added_folders_and_only_the_folders_inside_with_results() {
    let added = [folder("/pics"), folder("/empty")];
    // "/pics 2" starts the same but is another folder.
    let results = photos(&[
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
    let rows = tree(&added, &[], &results, &[], Some(&HashSet::new()));
    assert_eq!(lines(&rows), ["pics 4", "-a 1", "-b 2", "--2 1", "empty 0"]);
    assert_eq!(rows[3].place, place("/pics", "/pics/b/2"));
    let rows = tree(
      &added,
      &[],
      &results,
      &[],
      Some(&HashSet::from([place("/pics", "/pics/b")])),
    );
    assert_eq!(lines(&rows), ["pics 4", "-a 1", "-b 2", "empty 0"]);
    assert!(rows[2].has_children && !rows[1].has_children);
  }

  #[test]
  fn locates_the_folders_of_selected_photos() {
    let added = [folder("/pics"), folder("/more")];
    let results = photos(&["/pics/a/1.jpg", "/pics/b/2/x.jpg", "/pics/b/y.jpg"]);
    // The last isn't a result: it's from a gallery.
    let selected = photos(&["/pics/b/2/x.jpg", "/more/c/z.jpg"]);
    let lines = |collapsed: Option<&HashSet<Place>>| -> Vec<String> {
      let mark = |row: &Row| if row.is_located { "*" } else { "" };
      tree(&added, &[], &results, &selected, collapsed)
        .iter()
        .map(|row| format!("{}{} {}{}", "-".repeat(row.depth), row.name, row.count, mark(row)))
        .collect()
    };
    let all = ["pics 3", "-a 1", "-b 2", "--2 1*", "more 0", "-c 0*"];
    assert_eq!(lines(Some(&HashSet::new())), all);
    let collapsed = HashSet::from([place("/pics", "/pics/b"), place("/more", "/more")]);
    assert_eq!(lines(Some(&collapsed)), ["pics 3", "-a 1", "-b 2*", "more 0*"]);
    assert_eq!(lines(None), ["pics 3", "-b 2", "--2 1*", "more 0", "-c 0*"]);
  }

  #[test]
  fn a_catalog_shows_only_its_own_photos_under_its_own_folders() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("Mine.lrcat").to_string_lossy().into_owned();
    drop(catalog::tests::write(Path::new(&file)));
    let added = [
      folder("/lr"),
      Source::Catalog(Catalog::load(&file.as_str().into(), directory.path()).unwrap().into()),
    ];
    let results = photos(&[
      "/lr/2024/DSC_1.JPG",
      "/lr/2024/other.jpg",
      "/scans/v1.2.tif",
      "/scans/v9.tif",
      "/lr/top.jpg",
    ]);
    let rows = tree(&added, &[], &results, &[], Some(&HashSet::new()));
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
    let unchecked = tree(&added, &["/lr".into()], &results, &[], Some(&HashSet::new()));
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
  fn a_photos_library_shows_its_photos_by_month_and_keeps_them_to_itself() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("Mine.photoslibrary");
    photos_library::tests::write(&path);
    let (outside, path) = (directory.path().to_str().unwrap(), path.to_str().unwrap());
    let library = Source::Catalog(Catalog::load(&path.into(), directory.path()).unwrap().into());
    let photo = |letter| {
      let id = photos_library::tests::an_id(letter);
      let kind = if letter == 'A' { "heic" } else { "jpeg" };
      PhotoPath::from(format!("{path}/originals/{letter}/{id}.{kind}"))
    };
    let results = [photo('A')];
    let added = [folder(outside), library.clone()];
    let rows = tree(&added, &[], &results, &[], Some(&HashSet::new()));
    let lines: Vec<_> = rows[1..].iter().map(|row| (row.depth, &*row.name, row.count)).collect();
    assert_eq!(rows[0].count, 0);
    assert_eq!(lines, [(0, "Mine", 1), (1, "2023", 1), (2, "12", 1)]);
    assert!(rows[3].place.contains(&added, &results[0]));
    assert_eq!(library.shorten(&results[0]), Some("2023/12/IMG_1.heic"));
    assert_eq!(
      nearest_shown(&rows[3].place, &added, &results),
      Some(rows[3].place.clone())
    );
    // Whatever the folder around it says.
    let around = std::slice::from_ref(&added[0]);
    assert!(is_wanted(&results[0], std::slice::from_ref(&library), around));
    assert!(!is_wanted(&results[0], around, std::slice::from_ref(&library)));
    // One in the trash isn't anywhere.
    assert!(!is_wanted(&photo('D'), &added, &[]));
    assert!(!is_ignored(&results[0], &Ignored::new(&[outside.into()]), &added));
  }

  #[test]
  fn goes_up_from_a_folder_that_lost_its_results() {
    let added = [folder("/pics")];
    let results = photos(&["/pics/b/y.jpg"]);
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
    let catalog = Source::Catalog(Catalog::load(&file.as_str().into(), directory.path()).unwrap().into());
    let (checked, unchecked) = ([folder("/lr"), folder("/lr/a/b")], [folder("/lr/a"), catalog.clone()]);
    for (photo, wanted) in [
      ("/lr/1.jpg", true),
      ("/lr/a/1.jpg", false),
      ("/lr/a/b/1.jpg", true),
      ("/scans/v1.2.tif", false),
    ] {
      assert_eq!(is_wanted(Photo::new(photo), &checked, &unchecked), wanted, "{photo}");
    }
    // A checked catalog's photos are wanted even if they're in an unchecked folder.
    for (photo, wanted) in [
      ("/lr/top.jpg", true),
      ("/lr/other.jpg", false),
      ("/scans/v1.2.tif", true),
    ] {
      assert_eq!(
        is_wanted(Photo::new(photo), std::slice::from_ref(&catalog), &[folder("/lr")]),
        wanted,
        "{photo}"
      );
    }
  }
}
