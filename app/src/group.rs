//! Grouping photos by how alike they are, within a range: at least, and also at most.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::order::dot;
use crate::paths::PhotoPath;

/// What photos are compared by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Likeness {
  /// What the model sees: mostly what's in them, and what they feel like.
  #[default]
  Anything,
  /// Which colors they have, wherever those are.
  Colors,
  /// Where they're light and dark.
  Composition,
}

/// The percentages that ranges can be set to. Photos with nothing in common are at about 40.
pub const PERCENTS: std::ops::RangeInclusive<u8> = 40..=100;

/// A way to group photos. The first one makes stacks of photos, and the second one groups of those.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Layer {
  pub by: Likeness,
  /// How alike every two photos of a group are, in percent.
  pub least: u8,
  pub most: u8,
}

impl Default for Layer {
  fn default() -> Self {
    Layer::new(PRESETS[0])
  }
}

type Preset = (&'static str, u8, u8);

/// Ranges with a name. From looking at what's in them in a library of 14,000 photos.
pub const PRESETS: [Preset; 4] = [
  ("same shot", 90, 100),
  ("same scene", 80, 90),
  ("related", 60, 75),
  ("loosely related", 50, 60),
];

/// The most layers there can be.
pub const LAYERS: usize = 2;

impl Layer {
  pub fn new((_, least, most): Preset) -> Self {
    Layer {
      by: Likeness::default(),
      least,
      most,
    }
  }

  /// What a layer is when it's added after this many others.
  pub fn next(others: usize) -> Self {
    Layer::new(if others == 0 { PRESETS[0] } else { PRESETS[2] })
  }

  /// With its percentages in range and in order, whatever the settings file says.
  pub fn checked(self) -> Self {
    let least = self.least.clamp(*PERCENTS.start(), *PERCENTS.end() - 1);
    Layer {
      least,
      most: self.most.clamp(least + 1, *PERCENTS.end()),
      ..self
    }
  }

  pub fn preset(&self) -> Option<&'static str> {
    let is_this = |(_, least, most): &&Preset| (*least, *most) == (self.least, self.most);
    PRESETS.iter().find(is_this).map(|(name, ..)| *name)
  }

  pub fn name(&self) -> String {
    match self.preset() {
      Some(name) => name.into(),
      None => self.range(),
    }
  }

  pub fn range(&self) -> String {
    format!("{}–{}%", self.least, self.most)
  }

  fn bounds(&self) -> (f32, f32) {
    let most = if self.most >= 100 {
      f32::INFINITY
    } else {
      self.by.product(self.most)
    };
    (self.by.product(self.least), most)
  }
}

/// Dot products of colors and of compositions that are as rare among pairs of photos as the model's at these
/// percentages, so that a percentage means about the same whatever photos are compared by. Measured on 3,500 real photos: see `tests::scale`.
const SCALE: [(f32, f32, f32); 13] = [
  (0.0, 0.0, -1.0),
  (20.0, 0.342, 0.038),
  (30.0, 0.642, 0.239),
  (40.0, 0.806, 0.408),
  (50.0, 0.889, 0.553),
  (60.0, 0.942, 0.688),
  (70.0, 0.981, 0.793),
  (75.0, 0.99, 0.827),
  (80.0, 0.9945, 0.855),
  (85.0, 0.997, 0.877),
  (90.0, 0.9983, 0.9),
  (95.0, 0.9992, 0.937),
  (100.0, 1.0, 1.0),
];

impl Likeness {
  pub const ALL: [(Likeness, &'static str); 3] = [
    (Likeness::Anything, "anything"),
    (Likeness::Colors, "colors"),
    (Likeness::Composition, "composition"),
  ];

  fn on_scale(self, (_, colors, composition): (f32, f32, f32)) -> f32 {
    match self {
      Likeness::Colors => colors,
      _ => composition,
    }
  }

  /// The dot product of two photos' features that's this many percent.
  fn product(self, percent: u8) -> f32 {
    let percent = f32::from(percent);
    if self == Likeness::Anything {
      return percent / 100.0;
    }
    let next = SCALE.partition_point(|step| step.0 < percent).clamp(1, SCALE.len() - 1);
    let (from, to) = (SCALE[next - 1], SCALE[next]);
    let part = (percent - from.0) / (to.0 - from.0);
    self.on_scale(from) + part * (self.on_scale(to) - self.on_scale(from))
  }

  /// The other way around.
  fn percent(self, product: f32) -> f32 {
    if self == Likeness::Anything {
      return product * 100.0;
    }
    let next = SCALE.partition_point(|step| self.on_scale(*step) < product);
    let next = next.clamp(1, SCALE.len() - 1);
    let (from, to) = (SCALE[next - 1], SCALE[next]);
    let part = (product - self.on_scale(from)) / (self.on_scale(to) - self.on_scale(from));
    from.0 + part * (to.0 - from.0)
  }
}

/// What photos are compared by: features of length 1, or none for a photo that nothing is known about.
pub type Features = Vec<Option<Vec<f32>>>;

/// Groups the photos, best match first, as indexes of their features. Every two photos in a group are as alike as the
/// layer says. A photo that fits several groups goes to the one it's most like, and one that fits none is by itself.
/// Gives up once `stop` says so.
pub fn group(features: &Features, layer: Layer, mut stop: impl FnMut() -> bool) -> Option<Vec<Vec<usize>>> {
  let (least, most) = layer.bounds();
  let mut groups: Vec<Vec<usize>> = Vec::new();
  for (index, photo) in features.iter().enumerate() {
    if index % 64 == 0 && stop() {
      return None;
    }
    let fits = |group: &Vec<usize>| {
      let mut sum = 0.0;
      for other in group {
        let product = dot(photo.as_ref()?, features[*other].as_ref()?);
        if product < least || product > most {
          return None;
        }
        sum += product;
      }
      Some(sum / group.len() as f32)
    };
    let mut best = None;
    for (group, photos) in groups.iter().enumerate() {
      if let Some(alike) = fits(photos)
        && best.is_none_or(|(most, _)| alike > most)
      {
        best = Some((alike, group));
      }
    }
    match best {
      Some((_, group)) => groups[group].push(index),
      None => groups.push(vec![index]),
    }
  }
  Some(groups)
}

/// Two photos, and how alike they are in percent.
pub type Example = (u8, usize, usize);

/// This many of the best matches are looked at for examples.
const EXAMPLES_FROM: usize = 200;

/// The two photos that are just alike enough for the layer, and the two that are nearly too alike.
pub fn examples(features: &Features, layer: Layer) -> Option<[Example; 2]> {
  let (least, most) = layer.bounds();
  // Copies of a photo are no example of anything.
  let most = most.min(layer.by.product(99));
  let mut ends: Option<[(f32, usize, usize); 2]> = None;
  let some = &features[..features.len().min(EXAMPLES_FROM)];
  for (index, photo) in some.iter().enumerate() {
    let Some(photo) = photo else { continue };
    for (other, features) in some.iter().enumerate().skip(index + 1) {
      let Some(features) = features else { continue };
      let product = dot(photo, features);
      if product < least || product > most {
        continue;
      }
      let pair = (product, index, other);
      let [low, high] = ends.get_or_insert([pair; 2]);
      if product < low.0 {
        *low = pair;
      }
      if product > high.0 {
        *high = pair;
      }
    }
  }
  let percent = |(product, a, b)| (layer.by.percent(product).round() as u8, a, b);
  ends.map(|ends| ends.map(percent))
}

/// Which stack a photo is in, and which group its stack is in, if there's more than that one in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
  pub stack: u32,
  pub group: Option<u32>,
}

/// Two photos at each end of a layer's range, and how alike they are in percent.
pub type Pairs = [(u8, PhotoPath, PhotoPath); 2];

/// What a search found, or what's in Selects or a gallery, in the order it's shown in.
#[derive(Clone, Debug, PartialEq)]
pub enum Found {
  Plain(Vec<PhotoPath>),
  Grouped(Groups),
}

/// Photos in stacks, and those in groups.
#[derive(Clone, Debug, PartialEq)]
pub struct Groups {
  photos: Vec<PhotoPath>,
  /// Where each photo is. There are as many, which is why both are private. Stacks and groups are together.
  places: Vec<Place>,
  /// For each layer. Nothing if photos came or went since they were grouped.
  examples: Option<Vec<Option<Pairs>>>,
}

impl Default for Found {
  fn default() -> Self {
    Found::Plain(Vec::new())
  }
}

impl From<Vec<PhotoPath>> for Found {
  fn from(photos: Vec<PhotoPath>) -> Self {
    Found::Plain(photos)
  }
}

impl Found {
  /// Photos and the place of each. No photos aren't grouped.
  pub fn grouped(photos: Vec<(PhotoPath, Place)>, examples: Option<Vec<Option<Pairs>>>) -> Self {
    if photos.is_empty() {
      return Found::default();
    }
    let (photos, places) = photos.into_iter().unzip();
    Found::Grouped(Groups {
      photos,
      places,
      examples,
    })
  }

  pub fn photos(&self) -> &[PhotoPath] {
    match self {
      Found::Plain(photos) => photos,
      Found::Grouped(groups) => &groups.photos,
    }
  }

  /// The photos and the place of each, if they're grouped.
  pub fn places(&self) -> Option<(&[PhotoPath], &[Place])> {
    match self {
      Found::Plain(_) => None,
      Found::Grouped(groups) => Some((&groups.photos, &groups.places)),
    }
  }

  /// Two photos at each end of each layer's range.
  pub fn examples(&self) -> &[Option<Pairs>] {
    match self {
      Found::Plain(_) => &[],
      Found::Grouped(groups) => groups.examples.as_deref().unwrap_or_default(),
    }
  }

  /// How many stacks and groups have more than one photo, or stack. Nothing until all photos are grouped.
  pub fn count_groups(&self) -> Option<(usize, usize)> {
    let Found::Grouped(Groups {
      places,
      examples: Some(_),
      ..
    }) = self
    else {
      return None;
    };
    let stacks = places.chunk_by(|a, b| a.stack == b.stack);
    let groups: HashSet<u32> = places.iter().filter_map(|place| place.group).collect();
    Some((stacks.filter(|stack| stack.len() > 1).count(), groups.len()))
  }

  /// The same for these photos: those that are gone leave their places, and new ones are by themselves until all are
  /// grouped again.
  pub fn changed(self, photos: &[PhotoPath]) -> Self {
    let there: HashSet<&PhotoPath> = photos.iter().collect();
    let mut placed: Vec<(PhotoPath, Place)> = match self {
      Found::Plain(_) => Vec::new(),
      Found::Grouped(groups) => groups.photos.into_iter().zip(groups.places).collect(),
    };
    placed.retain(|(photo, _)| there.contains(photo));
    let known: HashSet<&PhotoPath> = placed.iter().map(|(photo, _)| photo).collect();
    let next = placed.iter().map(|(_, place)| place.stack + 1).max().unwrap_or(0);
    let new = photos.iter().filter(|photo| !known.contains(photo));
    let new: Vec<_> = (next..)
      .zip(new)
      .map(|(stack, photo)| (photo.clone(), Place { stack, group: None }))
      .collect();
    placed.extend(new);
    Found::grouped(placed, None)
  }
}

/// Puts the photos of each stack together, and the stacks of each group, with what's in no group at the end.
/// `order` has the stacks' indexes in the order that they're otherwise shown in. Returns the photos and their places.
pub fn arrange(stacks: &[Vec<usize>], groups: &[Vec<usize>], order: &[usize]) -> Vec<(usize, Place)> {
  let mut group_of = vec![None; stacks.len()];
  let mut rank = vec![0; stacks.len()];
  for (place, &stack) in order.iter().enumerate() {
    rank[stack] = place;
  }
  let several = || groups.iter().filter(|group| group.len() > 1).enumerate();
  // Where the first stack of each group is.
  let mut first = Vec::new();
  for (index, group) in several() {
    for &stack in group {
      group_of[stack] = Some(index as u32);
    }
    first.push(group.iter().map(|&stack| rank[stack]).min().unwrap_or(0));
  }
  let mut order = order.to_vec();
  order.sort_by_key(|&stack| match group_of[stack] {
    Some(group) => (first[group as usize], rank[stack]),
    None => (usize::MAX, rank[stack]),
  });
  let place = |stack: usize| Place {
    stack: stack as u32,
    group: group_of[stack],
  };
  let placed = order
    .into_iter()
    .flat_map(|stack| stacks[stack].iter().map(move |&photo| (photo, place(stack))));
  placed.collect()
}

#[cfg(test)]
mod tests {
  use super::*;

  /// A photo this many degrees around a circle: 0° and 60° apart are 100% and 50% alike.
  fn at(degrees: f32) -> Option<Vec<f32>> {
    let mut features = vec![0.0; 16];
    (features[0], features[1]) = (degrees.to_radians().cos(), degrees.to_radians().sin());
    Some(features)
  }

  fn layer(least: u8, most: u8) -> Layer {
    Layer {
      by: Likeness::Anything,
      least,
      most,
    }
  }

  #[test]
  fn groups_are_as_alike_as_asked_and_not_more() {
    let photos = vec![at(0.0), at(50.0), at(4.0), at(54.0), None, at(100.0)];
    let group = |layer| group(&photos, layer, || false).unwrap();
    assert_eq!(group(layer(90, 100)), [vec![0, 2], vec![1, 3], vec![4], vec![5]]);
    // 50° is 64%. The first photo and the third are too alike to be in one group.
    assert_eq!(group(layer(60, 75)), [vec![0, 1], vec![2, 3], vec![4], vec![5]]);
    assert!(super::group(&photos, layer(90, 100), || true).is_none());
  }

  #[test]
  fn examples_are_from_both_ends_of_the_range() {
    let photos = vec![at(0.0), at(50.0), at(4.0), None, at(54.0), at(0.0)];
    assert_eq!(examples(&photos, layer(60, 75)), Some([(64, 0, 1), (69, 1, 2)]));
    // Not the two that are the same.
    assert_eq!(examples(&vec![at(0.0), at(0.0), at(50.0)], layer(90, 100)), None);
  }

  #[test]
  fn groups_come_in_order_with_the_rest_at_the_end() {
    let stacks = [vec![0, 3], vec![1], vec![2], vec![4, 5]];
    let groups = [vec![0], vec![1, 3], vec![2]];
    let place = |stack, group| Place { stack, group };
    let (photos, places): (Vec<_>, Vec<_>) = arrange(&stacks, &groups, &[0, 1, 2, 3]).into_iter().unzip();
    assert_eq!(photos, [1, 4, 5, 0, 3, 2]);
    let grouped = [place(1, Some(0)), place(3, Some(0)), place(3, Some(0))];
    assert_eq!(
      places,
      [&grouped[..], &[place(0, None), place(0, None), place(2, None)]].concat()
    );
    let photos = arrange(&stacks, &[], &[2, 3, 1, 0]).into_iter().map(|(photo, _)| photo);
    assert_eq!(photos.collect::<Vec<_>>(), [2, 4, 5, 1, 0, 3]);
  }

  #[test]
  fn a_grouped_collection_keeps_its_groups_until_its_grouped_again() {
    let place = |stack, group| Place { stack, group };
    let placed = |photos: &[(&str, Place)]| {
      photos
        .iter()
        .map(|(photo, place)| (PhotoPath::from(*photo), *place))
        .collect()
    };
    let found = Found::grouped(
      placed(&[
        ("1", place(0, Some(0))),
        ("4", place(0, Some(0))),
        ("2", place(1, Some(0))),
        ("3", place(2, None)),
      ]),
      Some(vec![None]),
    );
    assert_eq!(found.count_groups(), Some((1, 1)));
    let changed = found.changed(&["5", "2", "3", "4"].map(PhotoPath::from));
    let expected = placed(&[
      ("4", place(0, Some(0))),
      ("2", place(1, Some(0))),
      ("3", place(2, None)),
      ("5", place(3, None)),
    ]);
    assert_eq!(changed, Found::grouped(expected, None));
    // It isn't known until then.
    assert_eq!(changed.count_groups(), None);
    assert_eq!(changed.changed(&[]), Found::default());
  }

  /// Works out `SCALE` from copies of an index and its facts in the folder `RCLIP_MAC_SIM`, reading its photos.
  #[test]
  #[ignore = "measures"]
  fn scale() {
    let folder = std::path::PathBuf::from(std::env::var("RCLIP_MAC_SIM").unwrap());
    let db = rclip::db::Db::open(&folder.join("db.sqlite3"), rclip::db::VectorCacheReset::Forbid).unwrap();
    let mut facts = crate::facts::FactsDb::open(&folder.join("facts.sqlite3")).unwrap();
    let all = db.filepaths("/").unwrap();
    // Runs of neighbors, for the few pairs that are nearly the same.
    let runs = all.chunks(20).step_by((all.len() / 20 / 175).max(1));
    let photos: Vec<PhotoPath> = runs.flatten().map(|photo| photo.as_str().into()).collect();
    let facts = facts.facts(&photos, 8, crate::facts::Enough::Everything).unwrap();
    let anything = photos.iter().map(|photo| {
      let vector = db.vector(photo.as_str()).unwrap()?;
      Some(rclip::vector::decode(&vector).map(|value| value as f32).collect())
    });
    let anything: Features = anything.collect();
    let colors = facts
      .iter()
      .map(|facts| facts.as_ref().map(crate::facts::Facts::colors))
      .collect();
    let composition = facts.iter().map(|facts| facts.as_ref()?.composition()).collect();
    let products = [anything, colors, composition].map(|features: Features| {
      let some: Vec<Vec<f32>> = features.into_iter().flatten().collect();
      let mut products = Vec::new();
      for (index, a) in some.iter().enumerate() {
        products.extend(some[index + 1..].iter().map(|b| dot(a, b)));
      }
      products.sort_unstable_by(f32::total_cmp);
      products
    });
    for percent in [20, 30, 40, 50, 60, 70, 75, 80, 85, 90, 95, 98] {
      let below = products[0].partition_point(|product| *product < percent as f32 / 100.0);
      let rare = below as f64 / products[0].len() as f64;
      let same = |of: &Vec<f32>| of[((rare * of.len() as f64) as usize).min(of.len() - 1)];
      println!(
        "({percent}.0, {:.3}, {:.3}), // {:.6}",
        same(&products[1]),
        same(&products[2]),
        1.0 - rare
      );
    }
  }

  /// With the same copy of an index.
  #[test]
  #[ignore = "measures"]
  fn time() {
    let folder = std::path::PathBuf::from(std::env::var("RCLIP_MAC_SIM").unwrap());
    let db = rclip::db::Db::open(&folder.join("db.sqlite3"), rclip::db::VectorCacheReset::Forbid).unwrap();
    let all = db.filepaths("/").unwrap();
    for count in [500, 2500, 10_000] {
      let photos = all.iter().step_by((all.len() / count).max(1)).take(count);
      let features = photos.map(|photo| {
        let vector = db.vector(photo.as_str()).unwrap()?;
        Some(rclip::vector::decode(&vector).map(|value| value as f32).collect())
      });
      let features: Features = features.collect();
      let start = std::time::Instant::now();
      let stacks = group(&features, Layer::next(0), || false).unwrap();
      let tops: Features = stacks.iter().map(|stack| features[stack[0]].clone()).collect();
      let first = start.elapsed();
      let groups = group(&tops, Layer::next(1), || false).unwrap();
      let second = start.elapsed() - first;
      let start = std::time::Instant::now();
      examples(&features, Layer::next(0));
      println!(
        "{count}: {} in {first:?}, {} in {second:?}, examples {:?}",
        stacks.len(),
        groups.len(),
        start.elapsed()
      );
    }
  }

  #[test]
  fn percentages_go_both_ways() {
    for (by, _) in Likeness::ALL {
      for percent in PERCENTS {
        assert!(
          (by.percent(by.product(percent)) - f32::from(percent)).abs() < 0.1,
          "{by:?} {percent}"
        );
      }
    }
    let checked = layer(100, 20).checked();
    assert_eq!((checked.least, checked.most), (99, 100));
  }
}
