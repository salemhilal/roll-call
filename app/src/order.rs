//! The orders that results can be in.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::paths::{Photo, PhotoPath};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Order {
  /// Best match first.
  #[default]
  Match,
  /// Photos that look alike next to each other.
  Similar,
  /// Photos in the same folder next to each other.
  Folder,
}

impl Order {
  pub const ALL: [Order; 3] = [Order::Match, Order::Similar, Order::Folder];

  /// As in the menu, and on its button.
  pub fn names(self) -> (&'static str, &'static str) {
    match self {
      Order::Match => ("Best Match First", "match"),
      Order::Similar => ("Similar Photos Together", "similar"),
      Order::Folder => ("Folders Together", "folder"),
    }
  }
}

/// Puts photos that are `shown` in the same folder together. The folder with the best match comes first, and so does its best match.
pub fn by_folder(photos: Vec<PhotoPath>, shown: impl Fn(&Photo) -> String) -> Vec<PhotoPath> {
  let mut places = HashMap::new();
  let mut folders: Vec<Vec<PhotoPath>> = Vec::new();
  for photo in photos {
    let mut folder = shown(&photo);
    folder.truncate(folder.rfind('/').unwrap_or(0));
    let place = *places.entry(folder).or_insert_with(|| {
      folders.push(Vec::new());
      folders.len() - 1
    });
    folders[place].push(photo);
  }
  folders.concat()
}

/// Above this many photos, their features are shortened first. Comparing all of them would take too long.
pub const MANY: usize = 1500;
const SHORT: usize = 128;
const LANES: usize = 16;

/// A group of photos that look alike.
struct Group {
  /// Their indexes, the best match first.
  photos: Vec<usize>,
  length: f32,
}

/// The order that puts photos that look alike together, as indexes of their features. The first photo stays first.
/// Gives up once `stop` says so.
///
/// The two groups most alike are joined until there's only one (Ward's method, which keeps groups tight), and joining
/// puts them next to each other. So the closer two photos are, the earlier they come together.
pub fn by_likeness(mut features: Vec<Vec<f32>>, mut stop: impl FnMut() -> bool) -> Option<Vec<usize>> {
  if features.len() > MANY {
    features = features.iter().map(|features| shorten(features)).collect();
  }
  let originals = features.clone();
  let mut groups: Vec<Group> = features
    .iter()
    .enumerate()
    .map(|(index, features)| Group {
      photos: vec![index],
      length: dot(features, features),
    })
    .collect();
  // Each is the nearest to the one before it. Once two are the nearest to each other, nothing else can come between
  // them, whatever else is joined.
  let mut chain: Vec<usize> = Vec::new();
  while groups.len() > 1 {
    if stop() {
      return None;
    }
    let last = *chain.last().unwrap_or(&0);
    if chain.is_empty() {
      chain.push(last);
    }
    let before = chain.len().checked_sub(2).map(|index| chain[index]);
    let distance = |other: usize| {
      let (a, b) = (&groups[last], &groups[other]);
      let (many, more) = (a.photos.len() as f32, b.photos.len() as f32);
      let apart = a.length + b.length - 2.0 * dot(&features[last], &features[other]);
      apart * many * more / (many + more)
    };
    // The one before wins a tie, or this could go around in circles.
    let mut nearest = before.map(|before| (before, distance(before)));
    for other in (0..groups.len()).filter(|other| *other != last) {
      let distance = distance(other);
      if nearest.is_none_or(|(_, least)| distance < least) {
        nearest = Some((other, distance));
      }
    }
    let (nearest, _) = nearest?;
    if Some(nearest) != before {
      chain.push(nearest);
      continue;
    }
    chain.truncate(chain.len() - 2);
    let (kept, gone) = (last.min(nearest), last.max(nearest));
    let other = groups.swap_remove(gone);
    let other_features = features.swap_remove(gone);
    // The last group is where the one that's gone was.
    let moved = groups.len();
    for index in &mut chain {
      if *index == moved {
        *index = gone;
      }
    }
    let group = &mut groups[kept];
    let (many, more) = (group.photos.len() as f32, other.photos.len() as f32);
    for (feature, other) in features[kept].iter_mut().zip(&other_features) {
      *feature = (*feature * many + other * more) / (many + more);
    }
    group.length = dot(&features[kept], &features[kept]);
    group.photos = join(std::mem::take(&mut group.photos), other.photos, &originals);
  }
  Some(groups.pop().map_or(Vec::new(), |group| group.photos))
}

/// The group with the better match first, and the other one with the end that's more like it toward it.
fn join(a: Vec<usize>, b: Vec<usize>, features: &[Vec<f32>]) -> Vec<usize> {
  let (mut first, mut second) = if a.iter().min() < b.iter().min() {
    (a, b)
  } else {
    (b, a)
  };
  let likeness = |a: Option<&usize>, b: Option<&usize>| match (a, b) {
    (Some(a), Some(b)) => dot(&features[*a], &features[*b]),
    _ => 0.0,
  };
  if likeness(first.last(), second.last()) > likeness(first.last(), second.first()) {
    second.reverse();
  }
  first.append(&mut second);
  first
}

/// Fewer features, from which photos are about as far apart: each is a sum of all, with signs that look random.
fn shorten(features: &[f32]) -> Vec<f32> {
  let mut random = 0x9e37_79b9_7f4a_7c15_u64;
  let mut short = vec![0.0; SHORT];
  for feature in features {
    for signs in short.as_chunks_mut::<64>().0 {
      random ^= random << 13;
      random ^= random >> 7;
      random ^= random << 17;
      for (bit, sum) in signs.iter_mut().enumerate() {
        *sum += if random >> bit & 1 == 0 { *feature } else { -*feature };
      }
    }
  }
  short
}

pub fn dot(a: &[f32], b: &[f32]) -> f32 {
  // In lanes, which the compiler can add up side by side.
  let mut sums = [0.0; LANES];
  let ((a, a_rest), (b, b_rest)) = (a.as_chunks::<LANES>(), b.as_chunks::<LANES>());
  for (a, b) in a.iter().zip(b) {
    for lane in 0..LANES {
      sums[lane] += a[lane] * b[lane];
    }
  }
  // What doesn't fill all lanes, as with compositions.
  let rest: f32 = a_rest.iter().zip(b_rest).map(|(a, b)| a * b).sum();
  sums.iter().sum::<f32>() + rest
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn keeps_folders_together_with_the_best_match_first() {
    let photos = ["/a/3.jpg", "/b/1.jpg", "/a/in/1.jpg", "/a/1.jpg", "/b/2.jpg"];
    assert_eq!(
      by_folder(photos.map(PhotoPath::from).into(), |photo| photo.to_string()),
      ["/a/3.jpg", "/a/1.jpg", "/b/1.jpg", "/b/2.jpg", "/a/in/1.jpg"]
    );
  }

  #[test]
  fn all_features_count_however_many() {
    for count in [0, 5, 16, 512, 578] {
      let ones = vec![1.0; count];
      assert_eq!(dot(&ones, &ones), count as f32);
    }
  }

  /// Features of length 1: a scene, and how far the shot is from others of it.
  fn shot(scene: usize, shot: usize) -> Vec<f32> {
    let mut features: Vec<f32> = (0..512)
      .map(|index| {
        let wave = |seed: usize| (index as f32 * (seed as f32 * 0.7 + 1.3)).sin();
        wave(scene) + 0.05 * wave(shot + 1000)
      })
      .collect();
    let length = dot(&features, &features).sqrt();
    features.iter_mut().for_each(|feature| *feature /= length);
    features
  }

  fn assert_scenes_stay_together(scenes: usize, shots: usize) {
    // The shots of each scene are far apart to begin with.
    let features = (0..scenes * shots).map(|index| shot(index % scenes, index)).collect();
    let order = by_likeness(features, || false).unwrap();
    assert_eq!(order[0], 0);
    let mut all = order.clone();
    all.sort();
    assert!(all.into_iter().eq(0..scenes * shots));
    for scene in order.chunks(shots) {
      assert!(scene.iter().all(|index| index % scenes == scene[0] % scenes));
    }
  }

  #[test]
  fn puts_shots_of_the_same_thing_together() {
    assert_scenes_stay_together(20, 6);
    // With shortened features.
    assert_scenes_stay_together(400, 4);
  }

  #[test]
  fn copies_and_few_photos_are_no_trouble() {
    assert_eq!(by_likeness(Vec::new(), || false).unwrap(), Vec::<usize>::new());
    assert_eq!(by_likeness(vec![shot(1, 1)], || false).unwrap(), [0]);
    let same = by_likeness(vec![shot(1, 1); 50], || false).unwrap();
    assert_eq!((same[0], same.len()), (0, 50));
    assert_eq!(by_likeness(vec![vec![0.0; 512]; 5], || false).unwrap().len(), 5);
    assert_eq!(by_likeness(vec![shot(1, 1); 50], || true), None);
  }

  #[test]
  #[ignore = "measures"]
  fn time() {
    for count in [500, 1500, 2500, 5000, 10_000] {
      let features: Vec<_> = (0..count).map(|index| shot(index % (count / 3), index)).collect();
      let start = std::time::Instant::now();
      by_likeness(features, || false).unwrap();
      println!("{count}: {:?}", start.elapsed());
    }
  }
}
