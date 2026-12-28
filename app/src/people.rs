//! Who is in the photos: which faces are the same person's, and what the people are called.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::faces::{Area, Face, FaceId};
use crate::paths::{Move, Photo, PhotoPath};

/// How alike the faces of a person are, at least, on average: from there on, two groups of faces are one person. Of the
/// 13,000 faces of "Labeled Faces in the Wild", 99.3% of each group are then the same person's, and 98.5% of each
/// person's are in one group. Lower, there are quickly more strangers in a group, which is harder to put right than
/// giving two groups the same name.
const SAME: f32 = 0.48;
/// People in fewer photos than this are mostly passers-by.
const FEWEST: usize = 2;
/// How many names are suggested.
const SUGGESTIONS: usize = 6;

/// The length of a face's features.
pub const FEATURES: usize = 128;
pub type Features = [f32; FEATURES];

pub fn dot(a: &Features, b: &Features) -> f32 {
  // In lanes, which the compiler makes use of.
  let mut sums = [0.0f32; 64];
  for (a, b) in a.as_chunks::<64>().0.iter().zip(b.as_chunks::<64>().0) {
    for lane in 0..64 {
      sums[lane] = a[lane].mul_add(b[lane], sums[lane]);
    }
  }
  sums.iter().sum()
}

/// Faces that are the same person's, as far as is known.
#[derive(Clone, Debug)]
struct Group {
  /// The sum of their features, each of which are of length 1. That's enough to tell how alike the faces of two groups
  /// are on average.
  sum: Features,
  count: f32,
  /// Who it is, if someone said so, by their place in `Names`.
  name: Option<usize>,
  /// Who it isn't.
  not: Vec<usize>,
  /// It may be like another. Those that aren't new were compared with each other before.
  is_new: bool,
}

impl Group {
  fn new(features: &Features) -> Self {
    Group {
      sum: *features,
      count: 1.0,
      name: None,
      not: Vec::new(),
      is_new: true,
    }
  }

  fn add(&mut self, other: &Group) {
    self
      .sum
      .iter_mut()
      .zip(&other.sum)
      .for_each(|(sum, value)| *sum += value);
    self.count += other.count;
    self.name = self.name.or(other.name);
    self.not.extend(&other.not);
    self.is_new |= other.is_new;
  }

  /// Whether someone said that these are different people.
  fn differs(&self, other: &Group) -> bool {
    let is_not = |a: &Group, b: &Group| a.name.is_some_and(|name| b.not.contains(&name));
    self.name.zip(other.name).is_some_and(|(a, b)| a != b) || is_not(self, other) || is_not(other, self)
  }

  fn likeness(&self, other: &Group) -> f32 {
    dot(&self.sum, &other.sum) / (self.count * other.count)
  }
}

/// Joins groups that are the same person, the most alike first, and returns which of them each ended up in: the first
/// of those joined.
///
/// Follows each new group to the one most like it, and on from there, until two are each other's: those can be joined
/// right away, as nothing that's joined later makes either more like another.
fn join(groups: &mut [Group], same: f32) -> Vec<usize> {
  let mut into: Vec<usize> = (0..groups.len()).collect();
  let mut left = into.clone();
  let mut new: Vec<usize> = left.iter().copied().filter(|&group| groups[group].is_new).collect();
  let mut chain: Vec<usize> = Vec::new();
  loop {
    let Some(&last) = chain.last() else {
      match new.pop() {
        // It may have been joined to an earlier one.
        Some(next) if into[next] == next => chain.push(next),
        Some(_) => {}
        None => break,
      }
      continue;
    };
    let before = chain.len().checked_sub(2).map(|index| chain[index]);
    // What it came from wins if another is just as much like it, or this could go around in circles.
    let mut most = before.map(|before| (groups[last].likeness(&groups[before]), before));
    for &other in &left {
      if other == last || Some(other) == before {
        continue;
      }
      let likeness = groups[last].likeness(&groups[other]);
      let is_most = most.map_or(likeness >= same, |(most, _)| likeness > most);
      if is_most && !groups[last].differs(&groups[other]) {
        most = Some((likeness, other));
      }
    }
    match most {
      Some((_, other)) if Some(other) == before => {
        chain.truncate(chain.len() - 2);
        let (first, second) = (last.min(other), last.max(other));
        let joined = groups[second].clone();
        groups[first].add(&joined);
        into[second] = first;
        left.retain(|group| *group != second);
        // It may be like another now.
        new.push(first);
      }
      Some((_, other)) => chain.push(other),
      // Like no other for now. One that's compared later may still be like it.
      None => {
        chain.pop();
      }
    }
  }
  for index in 0..into.len() {
    // Those before it are done already.
    into[index] = into[into[index]];
  }
  into
}

/// A face, as it can be found again: where its middle is in the photo's file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Spot {
  photo: PhotoPath,
  x: f32,
  y: f32,
}

impl Spot {
  fn is_near(&self, other: &Spot) -> bool {
    /// As a part of the photo.
    const NEAR: f32 = 0.01;
    self.photo == other.photo && (self.x - other.x).abs() < NEAR && (self.y - other.y).abs() < NEAR
  }

  fn is_in(&self, area: &Area) -> bool {
    let [x, y] = area.middle();
    (self.x - x).abs() < area.width / 2.0 && (self.y - y).abs() < area.height / 2.0
  }
}

impl From<&Portrait> for Spot {
  fn from(face: &Portrait) -> Self {
    let [x, y] = face.area.middle();
    Spot {
      photo: face.photo.clone(),
      x,
      y,
    }
  }
}

/// What someone said about a person.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Known {
  name: String,
  /// Their faces when they got the name. Others like these are taken for theirs too.
  faces: Vec<Spot>,
  /// Faces that were taken for theirs, but aren't.
  #[serde(default)]
  not: Vec<Spot>,
}

/// The names that someone gave to faces.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Names(Vec<Known>);

impl Names {
  /// The name as it's written already, if it's one there is.
  fn find(&self, name: &str) -> Option<usize> {
    let name = name.to_lowercase();
    self.0.iter().position(|known| known.name.to_lowercase() == name)
  }

  /// Says who the person is, or that nobody knows if the name is empty. The name may be another person's, who then
  /// has these faces too.
  pub fn name(&mut self, person: &Person, name: &str) {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let old = person.name.as_deref().and_then(|name| self.find(name));
    if name.is_empty() {
      if let Some(old) = old {
        self.0.remove(old);
      }
      return;
    }
    let spots: Vec<Spot> = person.faces.iter().map(Spot::from).collect();
    let new = self.find(&name);
    match (old, new) {
      // Only written differently.
      (Some(old), Some(new)) if old == new => self.0[old].name = name,
      (Some(old), None) => self.0[old].name = name,
      (old, new) => {
        let mut not = Vec::new();
        for known in &mut self.0 {
          known
            .faces
            .retain(|spot| !spots.iter().any(|other| other.is_near(spot)));
        }
        if let Some(old) = old {
          not = std::mem::take(&mut self.0[old].not);
          self.0[old].faces.clear();
        }
        let new = new.unwrap_or_else(|| {
          self.0.push(Known {
            name,
            ..Known::default()
          });
          self.0.len() - 1
        });
        let known = &mut self.0[new];
        known.not.extend(not);
        known.not.retain(|spot| !spots.iter().any(|other| other.is_near(spot)));
        known.faces.extend(spots);
        self.0.retain(|known| !known.faces.is_empty());
      }
    }
  }

  /// Says that the person's faces in these photos are someone else's.
  pub fn deny(&mut self, person: &Person, photos: &HashSet<PhotoPath>) {
    let Some(index) = person.name.as_deref().and_then(|name| self.find(name)) else {
      return;
    };
    let faces = person.faces.iter().filter(|face| photos.contains(&face.photo));
    let spots: Vec<Spot> = faces.map(Spot::from).collect();
    let known = &mut self.0[index];
    known
      .faces
      .retain(|spot| !spots.iter().any(|other| other.is_near(spot)));
    known.not.extend(spots);
    if known.faces.is_empty() {
      self.0.remove(index);
    }
  }

  fn spots(&mut self) -> impl Iterator<Item = &mut Vec<Spot>> {
    self.0.iter_mut().flat_map(|known| [&mut known.faces, &mut known.not])
  }

  /// Changes the photos' paths after a source moved.
  pub fn move_photos(&mut self, change: &Move) {
    for spot in self.spots().flatten() {
      if let Some(now) = change.moved(spot.photo.as_str()) {
        spot.photo = now.into();
      }
    }
  }

  /// Has other files in place of some, for the same photos.
  pub fn replace(&mut self, now: &HashMap<PhotoPath, PhotoPath>) {
    for spot in self.spots().flatten() {
      if let Some(now) = now.get(&spot.photo) {
        spot.photo.clone_from(now);
      }
    }
  }

  /// The photos that names were given in.
  pub fn photos(&self) -> impl Iterator<Item = &PhotoPath> {
    self.0.iter().flat_map(|known| &known.faces).map(|spot| &spot.photo)
  }
}

/// One of a person's faces.
#[derive(Clone, Debug, PartialEq)]
pub struct Portrait {
  pub id: FaceId,
  pub photo: PhotoPath,
  pub area: Area,
  quality: f32,
}

/// Someone who's in photos.
#[derive(Clone, Debug)]
pub struct Person {
  pub name: Option<String>,
  /// The clearest one first.
  pub faces: Vec<Portrait>,
  /// The photos with those, in the order of their paths.
  pub photos: Vec<PhotoPath>,
  /// What they look like: several ways, if groups of faces that aren't alike have the same name.
  looks: Vec<Group>,
}

impl Person {
  /// Their clearest face.
  pub fn face(&self) -> &Portrait {
    &self.faces[0]
  }

  /// How much they look like the other person at the most.
  fn likeness(&self, other: &Person) -> f32 {
    let pairs = self
      .looks
      .iter()
      .flat_map(|look| other.looks.iter().map(move |other| look.likeness(other)));
    pairs.fold(f32::MIN, f32::max)
  }
}

/// The people in the photos.
#[derive(Clone, Debug, Default)]
pub struct People {
  /// Those with names first, and among those with and without, the ones in the most photos.
  people: Vec<Person>,
  /// Who each face belongs to.
  by_face: HashMap<FaceId, usize>,
}

impl People {
  /// Those worth showing: people without a name have to be in a few photos.
  pub fn shown(&self) -> impl Iterator<Item = &Person> {
    let is_shown = |person: &&Person| person.name.is_some() || person.photos.len() >= FEWEST;
    self.people.iter().filter(is_shown)
  }

  /// Whose face this is.
  pub fn of(&self, face: FaceId) -> Option<&Person> {
    self.people.get(*self.by_face.get(&face)?)
  }

  /// The names of others that the person may have, given what was typed of it: those that have a word beginning like
  /// that, or any. The people that look the most like this one come first.
  pub fn suggest(&self, face: FaceId, typed: &str) -> Vec<&Person> {
    let Some(person) = self.of(face) else {
      return Vec::new();
    };
    let typed = typed.trim().to_lowercase();
    let fits = |name: &str| {
      let name = name.to_lowercase();
      name.starts_with(&typed) || name.split_whitespace().any(|word| word.starts_with(&typed))
    };
    let others = self.people.iter().filter_map(|other| {
      let name = other.name.as_deref()?;
      (Some(name) != person.name.as_deref() && fits(name)).then(|| (person.likeness(other), other))
    });
    let mut others: Vec<_> = others.collect();
    others.sort_by(|a, b| b.0.total_cmp(&a.0));
    others.into_iter().take(SUGGESTIONS).map(|(_, person)| person).collect()
  }
}

/// Finds out who the faces belong to: new ones are compared with all others, and names are given to those they're for.
/// Returns the people, by their faces in photos that can be shown, and which faces are now in another group than what's
/// kept of them says, and in which.
pub fn sort_out(faces: &[Face], names: &Names, is_shown: impl Fn(&Photo) -> bool) -> (People, Vec<(FaceId, FaceId)>) {
  let (named, denied) = find_named(faces, names);
  // Who each group is, as most of its named faces have it.
  let mut votes: HashMap<FaceId, BTreeMap<usize, usize>> = HashMap::new();
  for (index, name) in named.iter().enumerate() {
    if let (Some(name), Some(group)) = (name, faces[index].group) {
      *votes.entry(group).or_default().entry(*name).or_default() += 1;
    }
  }
  let names_of: HashMap<FaceId, usize> = votes
    .into_iter()
    .filter_map(|(group, votes)| {
      let (name, _) = votes
        .into_iter()
        .max_by_key(|(name, count)| (*count, usize::MAX - *name))?;
      Some((group, name))
    })
    .collect();

  // The groups as they were, apart from faces that someone said are, or aren't, another person's.
  let mut groups: Vec<Group> = Vec::new();
  let mut kept: HashMap<(FaceId, Option<usize>), usize> = HashMap::new();
  let mut group_of = Vec::with_capacity(faces.len());
  for (index, face) in faces.iter().enumerate() {
    let mut group = Group::new(&face.features);
    let of_group = face.group.and_then(|id| names_of.get(&id).copied());
    group.name = named[index];
    group.not.clone_from(&denied[index]);
    let is_out = of_group.is_some_and(|name| denied[index].contains(&name));
    let key = match face.group {
      Some(id) if !is_out => {
        group.name = group.name.or(of_group);
        // One that got another name isn't among those it was with, and those are where they were.
        group.is_new = group.name != of_group;
        (id, group.name)
      }
      _ => {
        group_of.push(groups.len());
        groups.push(group);
        continue;
      }
    };
    match kept.get(&key) {
      Some(&with) => {
        groups[with].add(&group);
        group_of.push(with);
      }
      None => {
        kept.insert(key, groups.len());
        group_of.push(groups.len());
        groups.push(group);
      }
    }
  }
  let into = join(&mut groups, SAME);
  let group_of: Vec<usize> = group_of.into_iter().map(|group| into[group]).collect();

  let mut first: HashMap<usize, FaceId> = HashMap::new();
  for (face, group) in faces.iter().zip(&group_of) {
    let first = first.entry(*group).or_insert(face.id);
    *first = face.id.min(*first);
  }
  let changes = faces.iter().zip(&group_of).filter_map(|(face, group)| {
    let now = first[group];
    (face.group != Some(now)).then_some((face.id, now))
  });
  let changes = changes.collect();
  (gather(faces, &group_of, &groups, names, is_shown), changes)
}

/// The name that someone gave to each face, and those they said it doesn't have.
fn find_named(faces: &[Face], names: &Names) -> (Vec<Option<usize>>, Vec<Vec<usize>>) {
  let (mut named, mut denied) = (vec![None; faces.len()], vec![Vec::new(); faces.len()]);
  let mut by_photo: HashMap<&Photo, Vec<usize>> = HashMap::new();
  if !names.0.is_empty() {
    for (index, face) in faces.iter().enumerate() {
      by_photo.entry(&face.photo).or_default().push(index);
    }
  }
  let find = |spot: &Spot| {
    let inside = by_photo.get(&*spot.photo)?.iter().copied();
    let off = |index: &usize| {
      let [x, y] = faces[*index].area.middle();
      (x - spot.x).powi(2) + (y - spot.y).powi(2)
    };
    inside
      .filter(|index| spot.is_in(&faces[*index].area))
      .min_by(|a, b| off(a).total_cmp(&off(b)))
  };
  for (name, known) in names.0.iter().enumerate() {
    for index in known.faces.iter().filter_map(find) {
      named[index] = Some(name);
    }
    for index in known.not.iter().filter_map(find) {
      denied[index].push(name);
    }
  }
  (named, denied)
}

/// The people that these groups are. Groups with the same name are one person.
fn gather(
  faces: &[Face],
  group_of: &[usize],
  groups: &[Group],
  names: &Names,
  is_shown: impl Fn(&Photo) -> bool,
) -> People {
  let mut people: HashMap<(Option<usize>, usize), Vec<usize>> = HashMap::new();
  let shown = group_of.iter().enumerate();
  for (index, group) in shown.filter(|(index, _)| is_shown(&faces[*index].photo)) {
    let name = groups[*group].name;
    let key = (name, if name.is_some() { 0 } else { *group });
    people.entry(key).or_default().push(index);
  }
  let mut people: Vec<Person> = people
    .into_iter()
    .map(|((name, _), mut inside)| {
      inside.sort_by(|a, b| faces[*b].quality.total_cmp(&faces[*a].quality).then(a.cmp(b)));
      let mut looks: Vec<usize> = inside.iter().map(|index| group_of[*index]).collect();
      looks.sort_unstable();
      looks.dedup();
      let mut photos: Vec<PhotoPath> = inside.iter().map(|index| faces[*index].photo.clone()).collect();
      photos.sort_unstable();
      photos.dedup();
      let portraits = inside.iter().map(|index| {
        let face = &faces[*index];
        Portrait {
          id: face.id,
          photo: face.photo.clone(),
          area: face.area,
          quality: face.quality,
        }
      });
      Person {
        name: name.map(|name| names.0[name].name.clone()),
        faces: portraits.collect(),
        photos,
        looks: looks.into_iter().map(|group| groups[group].clone()).collect(),
      }
    })
    .collect();
  // In the same order every time.
  people.sort_by_key(|person| {
    let count = usize::MAX - person.photos.len();
    (person.name.is_none(), count, person.name.clone(), person.face().id)
  });
  let by_face = people.iter().enumerate();
  let by_face = by_face.flat_map(|(index, person)| person.faces.iter().map(move |face| (face.id, index)));
  People {
    by_face: by_face.collect(),
    people,
  }
}

#[cfg(test)]
pub mod tests {
  use std::path::{Path, PathBuf};
  use std::time::Instant;

  use super::*;

  /// A face that looks like `who`, or a little like it: what `off` has isn't shared with anyone.
  pub fn face(id: i64, photo: &str, who: usize, off: f32) -> Face {
    let mut features = [0.0; FEATURES];
    features[who] = (1.0 - off * off).sqrt();
    features[FEATURES - 1 - id as usize] = off;
    Face {
      id: FaceId(id),
      photo: photo.into(),
      area: Area {
        x: 0.4,
        y: 0.4,
        width: 0.2,
        height: 0.2,
      },
      quality: 0.5 + id as f32 / 100.0,
      features,
      group: None,
    }
  }

  /// Sorts them out and keeps their groups, as the app does.
  pub fn sorted(faces: &mut [Face], names: &Names) -> People {
    let (people, changes) = sort_out(faces, names, |_| true);
    for (id, group) in changes {
      faces.iter_mut().find(|face| face.id == id).unwrap().group = Some(group);
    }
    people
  }

  /// Each person's name, and the faces they have.
  fn all(people: &People) -> Vec<(Option<&str>, Vec<i64>)> {
    let people = people.people.iter().map(|person| {
      let mut faces: Vec<i64> = person.faces.iter().map(|face| face.id.0).collect();
      faces.sort_unstable();
      (person.name.as_deref(), faces)
    });
    people.collect()
  }

  #[test]
  fn faces_that_are_alike_are_one_person() {
    let mut faces: Vec<Face> = (0..3).map(|id| face(id, &format!("/{id}.jpg"), 1, 0.3)).collect();
    faces.extend((3..5).map(|id| face(id, &format!("/{id}.jpg"), 2, 0.3)));
    faces.push(face(5, "/5.jpg", 3, 0.0));
    let people = sorted(&mut faces, &Names::default());
    assert_eq!(
      all(&people),
      [(None, vec![0, 1, 2]), (None, vec![3, 4]), (None, vec![5])]
    );
    // Someone who's in one photo isn't shown.
    assert_eq!(people.shown().count(), 2);
    assert_eq!(people.of(FaceId(1)).unwrap().face().id, FaceId(2));
    assert_eq!(people.of(FaceId(1)).unwrap().photos, ["/0.jpg", "/1.jpg", "/2.jpg"]);
    // Nothing is left to do, and new faces find their people.
    let (people, changes) = sort_out(&faces, &Names::default(), |photo| *photo != *"/2.jpg");
    assert!(changes.is_empty());
    // What's in a photo that can't be shown is still known.
    assert_eq!(all(&people)[0], (None, vec![0, 1]));
    faces.push(face(6, "/6.jpg", 2, 0.3));
    faces.push(face(7, "/7.jpg", 3, 0.2));
    let people = sorted(&mut faces, &Names::default());
    assert_eq!(
      all(&people),
      [(None, vec![0, 1, 2]), (None, vec![3, 4, 6]), (None, vec![5, 7])]
    );
  }

  #[test]
  fn the_same_name_makes_different_faces_one_person() {
    let mut faces: Vec<Face> = (0..6)
      .map(|id| face(id, &format!("/{id}.jpg"), id as usize / 2, 0.3))
      .collect();
    let mut names = Names::default();
    let people = sorted(&mut faces, &names);
    names.name(people.of(FaceId(0)).unwrap(), " Ann  Lee ");
    names.name(people.of(FaceId(2)).unwrap(), "ann lee");
    names.name(people.of(FaceId(4)).unwrap(), "Bob");
    // It stays as it was written first.
    let people = sorted(&mut faces, &names);
    assert_eq!(
      all(&people),
      [(Some("Ann Lee"), vec![0, 1, 2, 3]), (Some("Bob"), vec![4, 5])]
    );
    // New faces like either are hers.
    faces.push(face(6, "/6.jpg", 0, 0.3));
    faces.push(face(7, "/7.jpg", 1, 0.3));
    let people = sorted(&mut faces, &names);
    assert_eq!(all(&people)[0], (Some("Ann Lee"), vec![0, 1, 2, 3, 6, 7]));

    // Another name for all of them, and then none.
    names.name(people.of(FaceId(7)).unwrap(), "Anna");
    let people = sorted(&mut faces, &names);
    assert_eq!(all(&people)[0], (Some("Anna"), vec![0, 1, 2, 3, 6, 7]));
    names.name(people.of(FaceId(7)).unwrap(), "");
    let people = sorted(&mut faces, &names);
    let expected = [(Some("Bob"), vec![4, 5]), (None, vec![0, 1, 6]), (None, vec![2, 3, 7])];
    assert_eq!(all(&people), expected);
  }

  #[test]
  fn people_with_different_names_stay_apart() {
    // Alike enough to be one person.
    let mut faces = vec![
      face(0, "/0.jpg", 1, 0.0),
      face(1, "/1.jpg", 1, 0.8),
      face(2, "/2.jpg", 1, 0.8),
    ];
    let names: Names = serde_json::from_str(
      r#"[{"name": "Ann", "faces": [{"photo": "/0.jpg", "x": 0.5, "y": 0.52}]},
        {"name": "Bob", "faces": [{"photo": "/1.jpg", "x": 0.5, "y": 0.5}, {"photo": "/gone.jpg", "x": 0.5, "y": 0.5}]}]"#,
    )
    .unwrap();
    let people = sorted(&mut faces, &names);
    assert_eq!(all(&people), [(Some("Ann"), vec![0, 2]), (Some("Bob"), vec![1])]);
  }

  #[test]
  fn a_face_that_isnt_theirs_stays_out() {
    let mut faces: Vec<Face> = (0..5).map(|id| face(id, &format!("/{id}.jpg"), 1, 0.3)).collect();
    let mut names = Names::default();
    names.name(sorted(&mut faces, &names).of(FaceId(0)).unwrap(), "Ann");
    let ann = sorted(&mut faces, &names);
    let wrong = HashSet::from(["/3.jpg".into(), "/4.jpg".into()]);
    names.deny(ann.of(FaceId(0)).unwrap(), &wrong);
    for _ in 0..2 {
      let people = sorted(&mut faces, &names);
      assert_eq!(all(&people), [(Some("Ann"), vec![0, 1, 2]), (None, vec![3, 4])]);
    }
    // Unless someone says that it is after all.
    names.name(sorted(&mut faces, &names).of(FaceId(3)).unwrap(), "Ann");
    assert_eq!(all(&sorted(&mut faces, &names)), [(Some("Ann"), vec![0, 1, 2, 3, 4])]);
    // Nobody is left with the name.
    let everywhere = faces.iter().map(|face| face.photo.clone()).collect();
    names.deny(sorted(&mut faces, &names).of(FaceId(3)).unwrap(), &everywhere);
    assert_eq!(names, Names::default());
  }

  #[test]
  fn suggests_names_that_fit_with_the_most_alike_first() {
    let mut faces: Vec<Face> = (0..4)
      .map(|id| face(id, &format!("/{id}.jpg"), id as usize, 0.0))
      .collect();
    // A bit like the third.
    faces[3].features = [0.0; FEATURES];
    (faces[3].features[2], faces[3].features[9]) = (0.4, 0.84f32.sqrt());
    let mut names = Names::default();
    let people = sorted(&mut faces, &names);
    for (id, name) in [(0, "Ann Lee"), (1, "Bob"), (2, "Leo")] {
      names.name(people.of(FaceId(id)).unwrap(), name);
    }
    let people = sorted(&mut faces, &names);
    let suggest = |face, typed| -> Vec<&str> {
      let people = people.suggest(FaceId(face), typed);
      people.iter().filter_map(|person| person.name.as_deref()).collect()
    };
    assert_eq!(suggest(3, "")[0], "Leo");
    assert_eq!(suggest(3, "").len(), 3);
    assert_eq!(suggest(3, "le"), ["Leo", "Ann Lee"]);
    assert_eq!(suggest(3, "ee"), [""; 0]);
    // Not their own.
    assert_eq!(suggest(2, "le"), ["Ann Lee"]);
  }

  #[test]
  fn names_stay_with_photos_that_are_elsewhere_now() {
    let mut faces = [face(0, "/a/0.jpg", 1, 0.0), face(1, "/a/1.jpg", 1, 0.0)];
    let mut names = Names::default();
    names.name(sorted(&mut faces, &names).of(FaceId(0)).unwrap(), "Ann");
    names.move_photos(&Move {
      from: "/a".into(),
      to: "/b".into(),
    });
    names.replace(&HashMap::from([("/b/1.jpg".into(), "/b/2.jpg".into())]));
    assert_eq!(names.photos().collect::<Vec<_>>(), ["/b/2.jpg", "/b/0.jpg"]);
    let saved = serde_json::to_string(&names).unwrap();
    assert_eq!(serde_json::from_str::<Names>(&saved).unwrap(), names);
  }

  /// How well faces are grouped: `LFW=folder MODEL=file cargo test groups_people -- --ignored`. See `faces`.
  #[test]
  #[ignore = "needs the model and labeled faces"]
  fn groups_people() {
    let folder = std::env::var("LFW").unwrap();
    let mut photos: Vec<PathBuf> = std::fs::read_dir(format!("{folder}/lfw"))
      .unwrap()
      .flat_map(|person| std::fs::read_dir(person.unwrap().path()).unwrap())
      .map(|photo| photo.unwrap().path())
      .collect();
    photos.sort();
    let features = crate::faces::tests::features(Path::new(&std::env::var("MODEL").unwrap()), &photos);
    for only_clear in [false, true] {
      let known = photos.iter().zip(&features).filter_map(|(photo, face)| {
        let (face, is_clear) = face.as_ref()?;
        (*is_clear || !only_clear).then(|| (photo.parent().unwrap(), face))
      });
      let (names, faces): (Vec<&Path>, Vec<&Features>) = known.unzip();
      let start = Instant::now();
      let mut groups: Vec<Group> = faces.iter().map(|face| Group::new(face)).collect();
      let into = join(&mut groups, SAME);
      let took = start.elapsed();
      let (mut both, mut by_group, mut by_name) = (HashMap::new(), HashMap::new(), HashMap::new());
      for (group, name) in into.iter().zip(&names) {
        *both.entry((group, name)).or_insert(0.0) += 1.0f64;
        *by_group.entry(group).or_insert(0.0) += 1.0f64;
        *by_name.entry(name).or_insert(0.0) += 1.0f64;
      }
      // For each face, how much of its group is that person, and how much of the person is in its group.
      let sum =
        |of: &dyn Fn(&(&usize, &&Path)) -> f64| both.iter().map(|(key, count)| count * count / of(key)).sum::<f64>();
      let all = names.len() as f64;
      let (pure, whole) = (sum(&|key| by_group[key.0]) / all, sum(&|key| by_name[key.1]) / all);
      println!(
        "only clear ones: {only_clear}, {all} faces: {} groups of {} people, {took:?}",
        by_group.len(),
        by_name.len()
      );
      println!("{pure:.4} of a group are one person, {whole:.4} of a person are in one group");
      assert!(pure > 0.98 && whole > 0.97);
    }
  }
}
