//! Tiling photos of any shape in rows of one height.

use std::ops::Range;

/// Where the photos go: each row's photos, and each photo's left edge and width.
#[derive(Default)]
pub struct Layout {
  pub rows: Vec<Range<usize>>,
  tiles: Vec<(f32, f32)>,
}

impl Layout {
  /// Fills each row with as many tiles of these widths as fit. One too wide for a row is narrowed to it.
  pub fn new(widths: impl Iterator<Item = f32>, available: f32, gap: f32) -> Self {
    let mut layout = Layout::default();
    let (mut start, mut left) = (0, 0.0);
    for width in widths {
      let (index, width) = (layout.tiles.len(), width.min(available));
      if index > start && left + width > available {
        layout.rows.push(start..index);
        (start, left) = (index, 0.0);
      }
      layout.tiles.push((left, width));
      left += width + gap;
    }
    if start < layout.tiles.len() {
      layout.rows.push(start..layout.tiles.len());
    }
    layout
  }

  pub fn width(&self, index: usize) -> f32 {
    self.tiles[index].1
  }

  pub fn row_of(&self, index: usize) -> usize {
    self.rows.partition_point(|row| row.end <= index)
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

  #[test]
  fn fills_rows_and_moves_between_them() {
    let widths = [40.0, 40.0, 30.0, 200.0, 20.0, 70.0];
    let layout = Layout::new(widths.into_iter(), 100.0, 10.0);
    assert_eq!(layout.rows, [0..2, 2..3, 3..4, 4..6]);
    assert_eq!(layout.width(3), 100.0);
    assert_eq!(
      (0..6).map(|index| layout.row_of(index)).collect::<Vec<_>>(),
      [0, 0, 1, 2, 3, 3]
    );
    assert_eq!(layout.beside(3, 1), Some(5));
    assert_eq!(layout.beside(2, -1), Some(0));
    assert_eq!((layout.beside(1, -1), layout.beside(4, 1)), (None, None));
    assert!(Layout::new(std::iter::empty(), 100.0, 10.0).rows.is_empty());
  }
}
