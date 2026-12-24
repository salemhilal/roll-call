//! Tiling photos of any shape in rows of one height.

use std::ops::Range;

/// Around all the photos.
const SIDE: f32 = 12.0;
pub const TOP: f32 = 10.0;
/// The line for a photo's name, under it.
pub const LABEL: f32 = 20.0;
/// Above each row, if photos are in groups: a line over each group.
const HEAD: f32 = 24.0;
/// Between groups.
const APART: f32 = 24.0;

/// In points, from the top left of everything laid out.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
  pub left: f32,
  pub top: f32,
  pub width: f32,
  pub height: f32,
}

impl Rect {
  /// The rectangle with these opposite corners.
  pub fn between(a: (f32, f32), b: (f32, f32)) -> Self {
    Rect {
      left: a.0.min(b.0),
      top: a.1.min(b.1),
      width: (a.0 - b.0).abs(),
      height: (a.1 - b.1).abs(),
    }
  }

  fn meets(&self, other: &Rect) -> bool {
    self.left <= other.left + other.width
      && other.left <= self.left + self.width
      && self.top <= other.top + other.height
      && other.top <= self.top + self.height
  }
}

/// Where the photos go.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
  pub rows: Vec<Range<usize>>,
  /// Each photo's left edge and width.
  tiles: Vec<(f32, f32)>,
  /// The photos' height, without their names.
  pub height: f32,
  gap: f32,
  /// The space above the photos of each row.
  pub head: f32,
}

impl Layout {
  /// Fills each row of a grid this wide with as many photos of these shapes, width over height, as fit. One too wide
  /// for a row is narrowed to it.
  #[cfg(test)]
  pub fn new(aspects: impl Iterator<Item = f32>, width: f32, height: f32) -> Self {
    Self::grouped(aspects.map(|aspect| (aspect, None)), false, width, height)
  }

  /// The same, with some space between photos that are in different groups, and above each row for what's about them.
  pub fn grouped(photos: impl Iterator<Item = (f32, Option<u32>)>, has_groups: bool, width: f32, height: f32) -> Self {
    let available = width - 2.0 * SIDE;
    // Larger photos are further apart.
    let gap = (height / 19.0).clamp(4.0, 16.0);
    let mut layout = Layout {
      height,
      gap,
      head: if has_groups { HEAD } else { 0.0 },
      ..Default::default()
    };
    let (mut start, mut left) = (0, 0.0);
    let mut last = None;
    for (aspect, group) in photos {
      if last.is_some_and(|last| last != group) && left > 0.0 {
        left += APART - gap;
      }
      last = Some(group);
      let (index, width) = (layout.tiles.len(), (aspect * height).min(available));
      if index > start && left + width > available {
        layout.rows.push(start..index);
        (start, left) = (index, 0.0);
      }
      layout.tiles.push((SIDE + left, width));
      left += width + gap;
    }
    if start < layout.tiles.len() {
      layout.rows.push(start..layout.tiles.len());
    }
    layout
  }

  /// From the top of a row to the top of the next.
  pub fn row_space(&self) -> f32 {
    self.head + self.height + LABEL + self.gap
  }

  /// The height of everything.
  pub fn total(&self) -> f32 {
    TOP + self.rows.len() as f32 * self.row_space()
  }

  /// Where the photo is, without its name.
  pub fn rect(&self, index: usize) -> Rect {
    let (left, width) = self.tiles[index];
    Rect {
      left,
      top: TOP + self.row_of(index) as f32 * self.row_space() + self.head,
      width,
      height: self.height,
    }
  }

  pub fn row_of(&self, index: usize) -> usize {
    self.rows.partition_point(|row| row.end <= index)
  }

  /// The row at this height, or the nearest.
  fn row_at(&self, y: f32) -> usize {
    (((y - TOP) / self.row_space()).max(0.0) as usize).min(self.rows.len().saturating_sub(1))
  }

  /// The photos in the rows between two heights.
  pub fn between(&self, top: f32, bottom: f32) -> Range<usize> {
    match (self.rows.get(self.row_at(top)), self.rows.get(self.row_at(bottom))) {
      (Some(first), Some(last)) => first.start..last.end,
      _ => 0..0,
    }
  }

  /// The photo here, or whose name is.
  pub fn at(&self, x: f32, y: f32) -> Option<usize> {
    self.between(y, y).find(|&index| {
      let rect = self.rect(index);
      let named = Rect {
        height: rect.height + LABEL,
        ..rect
      };
      named.meets(&Rect::between((x, y), (x, y)))
    })
  }

  /// The photo nearest to this height, at the start of its row.
  pub fn near(&self, y: f32) -> Option<usize> {
    Some(self.rows.get(self.row_at(y))?.start)
  }

  /// The photos that the rectangle touches.
  pub fn within(&self, rect: Rect) -> Vec<usize> {
    self
      .between(rect.top, rect.top + rect.height)
      .filter(|&index| self.rect(index).meets(&rect))
      .collect()
  }

  /// The photo most nearly above (`-1`) or below (`1`) this one, if there's a row there.
  pub fn beside(&self, index: usize, rows: isize) -> Option<usize> {
    let center = |index: usize| self.tiles.get(index).map_or(0.0, |(left, width)| left + width / 2.0);
    let row = self.rows.get(self.row_of(index).checked_add_signed(rows)?)?;
    let from = center(index);
    row
      .clone()
      .min_by(|a, b| (center(*a) - from).abs().total_cmp(&(center(*b) - from).abs()))
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Rows 100 wide and 76 high, with gaps of 4: 100 from one to the next.
  fn layout() -> Layout {
    let widths = [40.0, 40.0, 30.0, 200.0, 20.0, 70.0];
    Layout::new(widths.into_iter().map(|width| width / 76.0), 100.0 + 2.0 * SIDE, 76.0)
  }

  #[test]
  fn fills_rows_and_moves_between_them() {
    let layout = layout();
    assert_eq!(layout.rows, [0..2, 2..3, 3..4, 4..6]);
    assert_eq!(layout.rect(3).width, 100.0);
    assert_eq!(
      (0..6).map(|index| layout.row_of(index)).collect::<Vec<_>>(),
      [0, 0, 1, 2, 3, 3]
    );
    assert_eq!(layout.beside(3, 1), Some(5));
    assert_eq!(layout.beside(2, -1), Some(0));
    assert_eq!((layout.beside(1, -1), layout.beside(4, 1)), (None, None));
    assert_eq!(layout.total(), TOP + 400.0);
    let empty = Layout::new(std::iter::empty(), 100.0, 10.0);
    // The third photo is in another group, further from the second.
    let groups = [Some(0), Some(0), None, None].map(|group| (20.0 / 76.0, group));
    let grouped = Layout::grouped(groups.into_iter(), true, 100.0 + 2.0 * SIDE, 76.0);
    assert_eq!(grouped.rows, [0..3, 3..4]);
    assert_eq!(grouped.rect(2).left, SIDE + 20.0 + 4.0 + 20.0 + APART);
    assert_eq!(grouped.rect(3).top, TOP + 100.0 + 2.0 * HEAD);
    assert_eq!(grouped.at(SIDE + 1.0, grouped.rect(3).top - 2.0), None);
    assert!(empty.rows.is_empty() && empty.between(0.0, 100.0).is_empty() && empty.at(0.0, 0.0).is_none());
  }

  #[test]
  fn finds_photos_by_where_they_are() {
    let layout = layout();
    let second = layout.rect(1);
    assert_eq!(layout.at(second.left + 1.0, second.top + 1.0), Some(1));
    // On its name, in the gap before it, and past the end of its row.
    assert_eq!(layout.at(second.left + 1.0, second.top + 90.0), Some(1));
    assert_eq!(layout.at(second.left - 2.0, second.top + 1.0), None);
    assert_eq!(layout.at(second.left + 45.0, second.top + 1.0), None);
    assert_eq!(layout.between(TOP + 50.0, TOP + 150.0), 0..3);
    // From the second photo to the last row, but right of the first photo there.
    let rect = Rect::between((SIDE + 25.0, TOP + 350.0), (second.left + 5.0, TOP + 20.0));
    assert_eq!(layout.within(rect), [0, 1, 2, 3, 5]);
  }
}
