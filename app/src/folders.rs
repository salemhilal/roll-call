//! The sidebar's tree: the folders added, and the folders inside them that hold results.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

/// A line of the tree.
#[derive(Debug, PartialEq)]
pub struct Row {
  pub path: String,
  pub name: String,
  /// 0 for a folder the user added.
  pub depth: usize,
  /// Results in it and in the folders inside it.
  pub count: usize,
  pub has_children: bool,
}

#[derive(Default)]
struct Node {
  count: usize,
  children: BTreeMap<String, Node>,
}

/// The photo's path from the folder, if it's in the folder or in one inside it.
fn relative<'a>(photo: &'a str, folder: &str) -> Option<&'a str> {
  photo.strip_prefix(folder.trim_end_matches('/'))?.strip_prefix('/')
}

pub fn contains(folder: &str, photo: &str) -> bool {
  relative(photo, folder).is_some()
}

/// Every added folder, with the folders inside that hold results, except in those that are collapsed.
pub fn tree(added: &[String], results: &[String], collapsed: &HashSet<String>) -> Vec<Row> {
  let mut rows = Vec::new();
  for folder in added {
    let mut root = Node::default();
    for photo in results.iter().filter_map(|photo| relative(photo, folder)) {
      let mut node = &mut root;
      node.count += 1;
      let mut names = photo.split('/').collect::<Vec<_>>();
      names.pop();
      for name in names {
        node = node.children.entry(name.to_string()).or_default();
        node.count += 1;
      }
    }
    let name = Path::new(folder)
      .file_name()
      .map_or(folder.clone(), |name| name.to_string_lossy().into_owned());
    add_rows(&root, folder.clone(), name, 0, collapsed, &mut rows);
  }
  rows
}

fn add_rows(node: &Node, path: String, name: String, depth: usize, collapsed: &HashSet<String>, rows: &mut Vec<Row>) {
  let open = !collapsed.contains(&path);
  let inside = path.trim_end_matches('/').to_string();
  rows.push(Row {
    path,
    name,
    depth,
    count: node.count,
    has_children: !node.children.is_empty(),
  });
  if open {
    for (name, child) in &node.children {
      add_rows(
        child,
        format!("{inside}/{name}"),
        name.clone(),
        depth + 1,
        collapsed,
        rows,
      );
    }
  }
}

/// The nearest folder to `folder`, itself or one around it, that the tree still shows.
/// Nothing if it's in none of the added folders.
pub fn nearest_shown(folder: &str, added: &[String], results: &[String]) -> Option<String> {
  let mut folder = folder;
  loop {
    if added.iter().any(|other| other == folder) {
      return Some(folder.to_string());
    }
    if !added.iter().any(|other| contains(other, folder)) {
      return None;
    }
    if results.iter().any(|photo| contains(folder, photo)) {
      return Some(folder.to_string());
    }
    folder = folder.rsplit_once('/')?.0;
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn strings(strings: &[&str]) -> Vec<String> {
    strings.iter().map(|string| string.to_string()).collect()
  }

  fn lines(rows: &[Row]) -> Vec<String> {
    rows
      .iter()
      .map(|row| format!("{}{} {}", "-".repeat(row.depth), row.name, row.count))
      .collect()
  }

  #[test]
  fn shows_added_folders_and_only_the_folders_inside_with_results() {
    let added = strings(&["/pics", "/empty"]);
    // "/pics 2" starts the same but is another folder.
    let results = strings(&[
      "/pics/b/2/x.jpg",
      "/pics/a/x.jpg",
      "/pics/x.jpg",
      "/pics/b/y.jpg",
      "/pics 2/x.jpg",
    ]);
    let rows = tree(&added, &results, &HashSet::new());
    assert_eq!(lines(&rows), ["pics 4", "-a 1", "-b 2", "--2 1", "empty 0"]);
    assert_eq!(rows[3].path, "/pics/b/2");
    let rows = tree(&added, &results, &HashSet::from(["/pics/b".to_string()]));
    assert_eq!(lines(&rows), ["pics 4", "-a 1", "-b 2", "empty 0"]);
    assert!(rows[2].has_children && !rows[1].has_children);
  }

  #[test]
  fn goes_up_from_a_folder_that_lost_its_results() {
    let added = strings(&["/pics"]);
    let results = strings(&["/pics/b/y.jpg"]);
    let nearest = |folder| nearest_shown(folder, &added, &results);
    assert_eq!(nearest("/pics/b").as_deref(), Some("/pics/b"));
    assert_eq!(nearest("/pics/b/2").as_deref(), Some("/pics/b"));
    assert_eq!(nearest("/pics/a/1").as_deref(), Some("/pics"));
    assert_eq!(nearest("/other/a"), None);
  }
}
