//! The grid of photos: where they go, which are selected, and how they move.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use super::*;
use crate::group;
use crate::layout::{self, Rect};
use crate::style::{BLUE, HOVER, INK, SMALL, tick};

/// How far a frame around an open stack is from its photos.
const FRAME: f32 = 5.0;

/// How long photos take to get to a new place, or to appear.
const MOVE: Duration = Duration::from_millis(160);
/// A photo that goes less far than this part of its height is just put there. Pinching does that all the time.
const FAR: f32 = 0.3;
/// The pointer moved this far with the button down is dragging.
const DRAG: f32 = 4.0;
/// The time without pinching after which it's a new pinch, in case the end of the last wasn't reported.
const PINCH: Duration = Duration::from_millis(400);

/// A photo on its way to its place.
struct Motion {
  start: Instant,
  /// How far from its place it began.
  from: (f32, f32),
  /// It wasn't on screen, and appears.
  appears: bool,
}

impl Motion {
  /// How much of it is left, from 1 to 0. It slows down toward the end.
  fn left(&self) -> f32 {
    let time = self.start.elapsed().as_secs_f32() / MOVE.as_secs_f32();
    (1.0 - time).max(0.0).powi(3)
  }

  fn offset(&self) -> (f32, f32) {
    let left = self.left();
    (self.from.0 * left, self.from.1 * left)
  }
}

/// A rectangle being dragged over photos to select them.
struct Marquee {
  /// Where it began, on what's scrolled.
  from: (f32, f32),
  /// The pointer, in the window.
  pointer: Point<Pixels>,
  /// What was selected already and stays so.
  kept: HashSet<PhotoPath>,
  /// It isn't just a click.
  dragged: bool,
  modifiers: Modifiers,
}

/// A photo that stays where it is on screen while the photos change size.
struct Pinch {
  photo: usize,
  /// How far down its row the pointer is, as a part of the row.
  part: f32,
  /// The pointer's height in the grid.
  y: f32,
  last: Instant,
}

#[derive(Default)]
pub struct Grid {
  /// The photos in `layout`, and the search and the view they're from.
  shown: Vec<PhotoPath>,
  /// What's known about each of them, if there are stacks.
  tiles: Vec<TileInfo>,
  /// All the photos of closed stacks, by the index of the one on top.
  under: HashMap<usize, Rc<[PhotoPath]>>,
  /// By their first photos.
  pub open: HashSet<PhotoPath>,
  query: Query,
  order: Order,
  layers: Vec<Layer>,
  view: Option<View>,
  pub layout: Layout,
  width: f32,
  pub scroll: ScrollHandle,
  /// A photo in the top row showing, which stays there when the photos change size.
  top: usize,
  /// The selection moved, and should be in view.
  pub reveal: bool,
  /// By the photo's index.
  motions: HashMap<usize, Motion>,
  /// The selected photos, if they're not just the current one, which is always one of them.
  pub group: HashSet<PhotoPath>,
  /// The photo that a range is selected from, if it isn't the current one.
  anchor: Option<PhotoPath>,
  marquee: Option<Marquee>,
  pinch: Option<Pinch>,
}

impl Grid {
  fn scrolled(&self) -> f32 {
    -f32::from(self.scroll.offset().y)
  }

  /// The height showing. Unknown until it's drawn.
  fn viewport(&self, window: &Window) -> f32 {
    match f32::from(self.scroll.bounds().size.height) {
      0.0 => f32::from(window.viewport_size().height),
      height => height,
    }
  }

  fn scroll_to(&self, top: f32, viewport: f32) {
    let top = top.min(self.layout.total() - viewport).max(0.0);
    self.scroll.set_offset(point(px(0.0), px(-top)));
  }

  #[cfg(test)]
  pub fn finish_moving(&mut self) {
    self.motions.clear();
  }

  /// The photos on their way, and whether they appear.
  #[cfg(test)]
  pub fn moving(&self) -> Vec<(usize, bool)> {
    let mut moving: Vec<_> = self
      .motions
      .iter()
      .map(|(index, motion)| (*index, motion.appears))
      .collect();
    moving.sort();
    moving
  }

  /// Where a point of the window is on what's scrolled.
  fn place(&self, position: Point<Pixels>) -> (f32, f32) {
    let place = position - self.scroll.bounds().origin - self.scroll.offset();
    (place.x.into(), place.y.into())
  }
}

/// A photo in the grid, which may stand for a closed stack.
pub(super) struct Tile<'a> {
  pub photo: &'a PhotoPath,
  /// All the photos of the closed stack that it's on top of, itself included. Otherwise there are none.
  pub under: Vec<&'a PhotoPath>,
  info: TileInfo,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct TileInfo {
  stack: u32,
  group: Option<u32>,
  /// How many photos are in its stack, and which of them it is.
  size: usize,
  index: usize,
  is_open: bool,
}

impl TileInfo {
  /// How many photos it stands for.
  fn count(&self) -> usize {
    if self.is_open { 1 } else { self.size.max(1) }
  }
}

/// Photos being dragged.
#[derive(Clone)]
pub struct Dragged(pub Rc<[PhotoPath]>);

impl SearchWindow {
  /// The view's photos, in the order they were found or added.
  fn collection<'a>(&self, cx: &'a App) -> &'a [PhotoPath] {
    let library = self.library.read(cx);
    match self.view {
      View::Search => library.results(),
      View::Selects => &library.collections.selects,
      View::People => &[],
      View::Person(face) => library.people.of(face).map_or(&[], |person| &person.photos),
      View::Gallery(id) => library.collections.gallery(id).map_or(&[], |gallery| &gallery.photos),
    }
  }

  /// The same in the order of their groups, and the place of each, if they're grouped.
  fn grouped<'a>(&self, cx: &'a App) -> Option<(&'a [PhotoPath], &'a [group::Place])> {
    let library = self.library.read(cx);
    match self.view {
      View::Search => library.grouped_results(),
      _ => library.grouped(self.collection(cx)),
    }
  }

  /// The photos that the view shows, with only the top one of each closed stack.
  pub(super) fn tiles<'a>(&self, cx: &'a App) -> Vec<Tile<'a>> {
    let library = self.library.read(cx);
    let plain = |photo| Tile {
      photo,
      under: Vec::new(),
      info: TileInfo::default(),
    };
    let folder = self.shown_folder(cx).filter(|_| self.view == View::Search);
    let is_in = |photo: &PhotoPath| {
      folder
        .as_ref()
        .is_none_or(|folder| folder.contains(&library.sources, photo))
    };
    let Some((photos, places)) = self.grouped(cx) else {
      let photos = self.collection(cx).iter();
      return photos.filter(|photo| is_in(photo)).map(plain).collect();
    };
    let mut tiles = Vec::new();
    let mut start = 0;
    for stack in places.chunk_by(|a, b| a.stack == b.stack) {
      let all = &photos[start..start + stack.len()];
      start += stack.len();
      let is_open = self.grid.open.contains(&all[0]);
      let shown: Vec<&PhotoPath> = all.iter().filter(|photo| is_in(photo)).collect();
      let info = |index| TileInfo {
        stack: stack[0].stack,
        group: stack[0].group,
        size: shown.len(),
        index,
        is_open: is_open && shown.len() > 1,
      };
      if is_open || shown.len() < 2 {
        tiles.extend(shown.iter().enumerate().map(|(index, photo)| Tile {
          info: info(index),
          ..plain(photo)
        }));
      } else {
        tiles.push(Tile {
          info: info(0),
          photo: shown[0],
          under: shown,
        });
      }
    }
    tiles
  }

  /// Opens the stack that this photo is on top of or in, or closes it. Its top photo is selected then.
  pub(super) fn toggle_stack(&mut self, index: usize, cx: &mut Context<Self>) {
    let tiles = self.tiles(cx);
    let Some(info) = tiles.get(index).map(|tile| tile.info).filter(|info| info.size > 1) else {
      return;
    };
    let (photos, places) = self.grouped(cx).unwrap_or_default();
    let Some(first) = places.iter().position(|place| place.stack == info.stack) else {
      return;
    };
    let first = photos[first].clone();
    if !self.grid.open.remove(&first) {
      self.grid.open.insert(first);
    }
    self.select(index - info.index, cx);
  }

  /// The photos, with those under the ones on top of closed stacks.
  pub(super) fn with_stacks(&self, photos: &HashSet<PhotoPath>, cx: &App) -> Vec<PhotoPath> {
    let tiles = self.tiles(cx).into_iter();
    tiles
      .filter(|tile| photos.contains(tile.photo))
      .flat_map(|tile| {
        if tile.under.is_empty() {
          vec![tile.photo]
        } else {
          tile.under
        }
      })
      .cloned()
      .collect()
  }

  /// The photos of the stack that the current tile is on top of or in, or none.
  fn stack<'a>(&self, cx: &'a App) -> Vec<&'a PhotoPath> {
    let mut tiles = self.tiles(cx);
    let Some(info) = tiles
      .get(self.selected)
      .map(|tile| tile.info)
      .filter(|info| info.size > 1)
    else {
      return Vec::new();
    };
    if !info.is_open {
      return std::mem::take(&mut tiles[self.selected].under);
    }
    let stack = tiles.iter().skip(self.selected - info.index).take(info.size);
    stack.map(|tile| tile.photo).collect()
  }

  /// The stack that the viewer is in, and which of its photos it shows.
  pub(super) fn inside<'a>(&self, cx: &'a App) -> Option<(Vec<&'a PhotoPath>, usize)> {
    let (photo, index) = self.inside.as_ref().filter(|_| self.viewing)?;
    let stack = self.stack(cx);
    // After it was taken out of a gallery, the next one is in its place.
    let last = stack.len().checked_sub(1)?;
    let here = stack.iter().position(|other| *other == photo);
    Some((stack, here.unwrap_or(*index).min(last)))
  }

  /// Has the viewer go through the stack of the photo it shows, instead of everything in the grid.
  pub(super) fn enter_stack(&mut self, cx: &mut Context<Self>) {
    if self.inside(cx).is_some() {
      return;
    }
    let current = self.selected_photo(cx);
    let stack = self.stack(cx);
    if let Some(index) = stack.iter().position(|photo| Some(*photo) == current.as_ref()) {
      self.inside = Some((stack[index].clone(), index));
      cx.notify();
    }
  }

  /// Has it go through everything again, from the stack on.
  pub(super) fn leave_stack(&mut self, cx: &mut Context<Self>) {
    let photo = self.inside(cx).map(|(stack, index)| stack[index].clone());
    // In an open stack, each photo has its own place in the grid.
    if let Some(photo) = photo
      && let Some(index) = self.photos(cx).into_iter().position(|other| *other == photo)
      && index != self.selected
    {
      self.selected = index;
      self.grid.reveal = true;
    }
    self.inside = None;
    cx.notify();
  }

  /// The photo that the viewer shows, or the current one in the grid.
  pub(super) fn current_photo(&self, cx: &App) -> Option<PhotoPath> {
    match self.inside(cx) {
      Some((stack, index)) => Some(stack[index].clone()),
      None => self.selected_photo(cx),
    }
  }

  /// How many photos are in the current one's stack and, if that's open, which of them it is.
  pub(super) fn stack_position(&self, cx: &App) -> Option<String> {
    if let Some((stack, index)) = self.inside(cx) {
      return Some(format!("{}/{} in stack", index + 1, stack.len()));
    }
    let info = self.grid.tiles.get(self.selected).filter(|info| info.size > 1)?;
    Some(if info.is_open {
      format!("{}/{} in stack", info.index + 1, info.size)
    } else {
      format!("{} in stack", info.size)
    })
  }

  /// Tiles the photos again. Keeps what's on screen in place if they changed size, unless the selection has to be shown.
  pub(super) fn lay_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    let is_new = self.library.read(cx).results_query != self.grid.query;
    if self.view == View::Search && is_new {
      self.grid.open.clear();
      self.inside = None;
    }
    if self.view != View::Search {
      let photos = self.collection(cx).to_vec();
      self.library.update(cx, |library, _| library.group(&photos));
    }
    let tiles = self.tiles(cx);
    let photos: Vec<PhotoPath> = tiles.iter().map(|tile| tile.photo.clone()).collect();
    let infos: Vec<TileInfo> = tiles.iter().map(|tile| tile.info).collect();
    // What was selected may be under another photo now.
    let mut on_top = HashMap::new();
    if photos != self.grid.shown {
      let mut selected: HashSet<&PhotoPath> = self.grid.group.iter().collect();
      selected.extend(self.grid.shown.get(self.selected));
      for tile in &tiles {
        for photo in &tile.under {
          if selected.contains(photo) {
            on_top.insert(PhotoPath::clone(photo), tile.photo.clone());
          }
        }
      }
    }
    let under = tiles.iter().enumerate().filter(|(_, tile)| !tile.under.is_empty());
    let under = under
      .map(|(index, tile)| (index, tile.under.iter().copied().cloned().collect()))
      .collect();
    drop(tiles);
    if self.view != View::Search {
      // The search thread measures results itself.
      self.library.update(cx, |library, _| library.measure(&photos));
    }
    let library = self.library.read(cx);
    let grid = &mut self.grid;
    let same_photos = photos == grid.shown;
    let same_view = grid.view == Some(self.view);
    if self.view == View::Search && is_new {
      grid.query = library.results_query.clone();
      grid.group.clear();
      grid.anchor = None;
      self.selected = 0;
      grid.reveal = true;
    } else if !same_photos && !grid.reveal {
      // The same search again, such as after indexing: the selection stays on its photo, wherever that went.
      let selected = grid.shown.get(self.selected);
      let selected = selected.map(|photo| on_top.get(photo).unwrap_or(photo));
      if let Some(index) = photos.iter().position(|photo| Some(photo) == selected) {
        self.selected = index;
        // In another order, it may be anywhere.
        let is_reordered = self.view == View::Search && grid.order != library.results_order;
        grid.reveal = same_view && (is_reordered || grid.layers != library.layers(self.view == View::Search));
      }
    }
    if self.view == View::Search {
      grid.order = library.results_order;
    }
    grid.layers = library.layers(self.view == View::Search).to_vec();
    self.selected = self.selected.min(photos.len().saturating_sub(1));
    if !same_photos && !grid.group.is_empty() {
      grid.group = std::mem::take(&mut grid.group)
        .into_iter()
        .map(|photo| on_top.remove(&photo).unwrap_or(photo))
        .collect();
      let there: HashSet<&PhotoPath> = photos.iter().collect();
      grid.group.retain(|photo| there.contains(photo));
      if !photos
        .get(self.selected)
        .is_some_and(|photo| grid.group.contains(photo))
      {
        match photos.iter().position(|photo| grid.group.contains(photo)) {
          Some(index) => self.selected = index,
          None => grid.group.clear(),
        }
      }
    }

    let height = library.settings().row_height;
    let width = f32::from(window.viewport_size().width) - SIDEBAR;
    let viewport = grid.viewport(window);
    let has_groups = infos.iter().any(|info| info.group.is_some());
    let shapes = photos.iter().zip(&infos);
    let shapes = shapes.map(|(photo, info)| (library.aspect(photo), info.group));
    let new = Layout::grouped(shapes, has_groups, width, height);
    let resized = (grid.width, grid.layout.height) != (width, height);
    let scrolled = grid.scrolled();
    if !resized
      && let Some(top) = grid.layout.near(scrolled + layout::TOP + 1.0)
      && grid.layout.row_of(top) != grid.layout.row_of(grid.top)
    {
      grid.top = top;
    }
    let changed = !same_photos || new != grid.layout;
    let old = std::mem::replace(&mut grid.layout, new);
    grid.width = width;

    let mut scroll = scrolled;
    if grid.reveal && !photos.is_empty() {
      let top = grid.layout.rect(self.selected).top - grid.layout.head - layout::TOP;
      let bottom = top + grid.layout.row_space() + layout::TOP;
      scroll = scrolled.max(bottom - viewport).min(top);
    } else if changed && same_photos {
      match &grid.pinch {
        Some(pinch) if pinch.photo < photos.len() && pinch.last.elapsed() < PINCH => {
          let row = grid.layout.rect(pinch.photo).top;
          scroll = row + pinch.part * grid.layout.row_space() - pinch.y;
        }
        _ if grid.top < photos.len() && scrolled > 0.0 => {
          let part = (scrolled + layout::TOP - old.rect(grid.top).top) / old.row_space();
          scroll = grid.layout.rect(grid.top).top + part * grid.layout.row_space() - layout::TOP;
        }
        _ => {}
      }
    }
    grid.reveal = false;
    if changed || scroll != scrolled {
      grid.scroll_to(scroll, viewport);
    }

    if !same_view || native::reduces_motion() {
      grid.motions.clear();
    } else if changed {
      let to = grid.scrolled();
      let mut moving: HashSet<usize> = grid.layout.between(to, to + viewport).collect();
      let mut before = HashMap::new();
      if same_photos {
        moving.extend(old.between(scrolled, scrolled + viewport));
      } else {
        before = grid.shown.iter().zip(0..).collect();
      }
      let mut motions = HashMap::new();
      for index in moving {
        let was = if same_photos {
          Some(index)
        } else {
          before.get(&photos[index]).copied()
        };
        let motion = was.and_then(|was| grid.motions.remove(&was));
        let place = grid.layout.rect(index);
        // How far it just went, on screen.
        let far = was.map(|was| {
          let was = old.rect(was);
          (was.left - place.left, (was.top - scrolled) - (place.top - to))
        });
        let motion = match far {
          Some((x, y)) if x.abs().max(y.abs()) <= FAR * height => motion,
          Some((x, y)) if y.abs() <= 1.5 * viewport => {
            let (left, top) = motion.map_or((0.0, 0.0), |motion| motion.offset());
            Some(Motion {
              start: Instant::now(),
              from: (x + left, y + top),
              appears: false,
            })
          }
          _ => Some(Motion {
            start: Instant::now(),
            from: (0.0, 0.0),
            appears: true,
          }),
        };
        motions.extend(motion.map(|motion| (index, motion)));
      }
      grid.motions = motions;
    }
    grid.motions.retain(|_, motion| motion.start.elapsed() < MOVE);
    if !grid.motions.is_empty() {
      window.request_animation_frame();
    }
    grid.view = Some(self.view);
    grid.shown = photos;
    grid.tiles = infos;
    grid.under = under;
    if self.viewing && self.grid.shown.is_empty() {
      self.close_viewer(window, cx);
    }
  }

  pub(super) fn is_selected(&self, index: usize, photo: &Photo) -> bool {
    if self.grid.group.is_empty() {
      index == self.selected
    } else {
      self.grid.group.contains(photo)
    }
  }

  /// The selected photos, in order. A closed stack is all of its photos. The viewer is only about the one it shows.
  pub(super) fn targets(&self, cx: &App) -> Vec<PhotoPath> {
    if self.viewing {
      return self.current_photo(cx).into_iter().collect();
    }
    if self.grid.group.is_empty() {
      return self.with_stacks(&self.selected_photo(cx).into_iter().collect(), cx);
    }
    self.with_stacks(&self.grid.group, cx)
  }

  /// Selects only this photo, and shows it.
  pub(super) fn select(&mut self, index: usize, cx: &mut Context<Self>) {
    self.selected = index.min(self.photos(cx).len().saturating_sub(1));
    self.inside = None;
    self.grid.group.clear();
    self.grid.anchor = None;
    self.grid.reveal = true;
    self.locate = true;
    cx.notify();
  }

  /// Selects every photo from where the last range began to this one, besides what's selected already if `add`.
  pub(super) fn select_to(&mut self, index: usize, add: bool, cx: &mut Context<Self>) {
    let photos: Vec<PhotoPath> = self.photos(cx).into_iter().cloned().collect();
    let Some(last) = photos.len().checked_sub(1) else {
      return;
    };
    let index = index.min(last);
    let anchor = self.grid.anchor.as_ref();
    let from = photos.iter().position(|photo| Some(photo) == anchor);
    let from = from.unwrap_or(self.selected.min(last));
    self.grid.anchor = Some(photos[from].clone());
    if !add {
      self.grid.group.clear();
    }
    self
      .grid
      .group
      .extend(photos[from.min(index)..=from.max(index)].iter().cloned());
    self.selected = index;
    self.locate = true;
    cx.notify();
  }

  /// Adds the photo to the selection or takes it out. The last one stays.
  pub(super) fn toggle(&mut self, index: usize, cx: &mut Context<Self>) {
    let photos: Vec<PhotoPath> = self.photos(cx).into_iter().cloned().collect();
    let (Some(photo), Some(current)) = (photos.get(index), photos.get(self.selected)) else {
      return;
    };
    let group = &mut self.grid.group;
    if group.is_empty() {
      group.insert(current.clone());
    }
    if !group.remove(photo) {
      group.insert(photo.clone());
      self.selected = index;
    } else if group.is_empty() {
      group.insert(photo.clone());
    } else if index == self.selected {
      let selected = (0..photos.len()).filter(|&other| group.contains(&photos[other]));
      self.selected = selected.min_by_key(|other| other.abs_diff(index)).unwrap_or(0);
    }
    self.grid.anchor = Some(photo.clone());
    self.locate = true;
    cx.notify();
  }

  pub(super) fn select_all(&mut self, cx: &mut Context<Self>) {
    self.grid.group = self.photos(cx).into_iter().cloned().collect();
    cx.notify();
  }

  /// Goes to the photo this many before or after. The viewer stays in the stack that it's in, or among the selected
  /// ones, if there are several.
  pub(super) fn step(&mut self, by: isize, cx: &mut Context<Self>) {
    if let Some((stack, index)) = self.inside(cx) {
      let index = index.saturating_add_signed(by).min(stack.len() - 1);
      self.inside = Some((stack[index].clone(), index));
      self.locate = true;
      cx.notify();
      return;
    }
    if self.viewing && self.grid.group.len() > 1 {
      let photos = self.photos(cx);
      let mut others: Vec<usize> = (0..photos.len())
        .filter(|&index| self.grid.group.contains(photos[index]))
        .collect();
      if by < 0 {
        others.reverse();
      }
      let next = others.into_iter().find(|&index| {
        if by < 0 {
          index < self.selected
        } else {
          index > self.selected
        }
      });
      self.selected = next.unwrap_or(self.selected);
      self.locate = true;
      self.grid.reveal = true;
      cx.notify();
    } else {
      self.select(self.selected.saturating_add_signed(by), cx);
    }
  }

  /// Makes the photos larger or smaller around the pointer.
  fn pinch(&mut self, event: &PinchEvent, cx: &mut Context<Self>) {
    if self
      .grid
      .pinch
      .as_ref()
      .is_none_or(|pinch| pinch.last.elapsed() > PINCH)
    {
      let (x, y) = self.grid.place(event.position);
      let photo = self.grid.layout.at(x, y).or_else(|| self.grid.layout.near(y));
      self.grid.pinch = photo.map(|photo| Pinch {
        photo,
        part: (y - self.grid.layout.rect(photo).top) / self.grid.layout.row_space(),
        y: y - self.grid.scrolled(),
        last: Instant::now(),
      });
    }
    if let Some(pinch) = &mut self.grid.pinch {
      pinch.last = Instant::now();
    }
    self.library.update(cx, |library, cx| {
      let height = library.settings().row_height * (1.0 + event.delta);
      library.set_row_height(height, cx);
      if event.phase == TouchPhase::Ended {
        library.save_settings();
      }
    });
  }

  /// The size control was moved: the top row stays in place.
  pub(super) fn stop_pinching(&mut self) {
    self.grid.pinch = None;
  }

  fn start_marquee(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
    window.focus(&self.photos_focus, cx);
    let mut kept = HashSet::new();
    if event.modifiers.platform {
      kept.extend(self.targets(cx));
    }
    self.grid.marquee = Some(Marquee {
      from: self.grid.place(event.position),
      pointer: event.position,
      kept,
      dragged: false,
      modifiers: event.modifiers,
    });
  }

  /// The pointer moved, wherever it is.
  pub(super) fn drag_marquee(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
    let Some(marquee) = &mut self.grid.marquee else { return };
    if event.pressed_button != Some(MouseButton::Left) {
      self.grid.marquee = None;
      cx.notify();
      return;
    }
    marquee.pointer = event.position;
    self.select_in_marquee(cx);
  }

  fn select_in_marquee(&mut self, cx: &mut Context<Self>) {
    let Some(marquee) = &self.grid.marquee else { return };
    let (from, to) = (marquee.from, self.grid.place(marquee.pointer));
    if !marquee.dragged && (from.0 - to.0).abs().max((from.1 - to.1).abs()) < DRAG {
      return;
    }
    let inside = self.grid.layout.within(Rect::between(from, to));
    let photos = self.photos(cx);
    let inside: Vec<(usize, PhotoPath)> = inside
      .into_iter()
      .filter_map(|index| Some((index, PhotoPath::clone(photos.get(index)?))))
      .collect();
    let Some(marquee) = &mut self.grid.marquee else { return };
    marquee.dragged = true;
    self.grid.group = marquee.kept.clone();
    self.grid.group.extend(inside.iter().map(|(_, photo)| photo.clone()));
    // The photo nearest to where it began is the one that a range goes on from.
    let (near, far) = match (inside.first(), inside.last()) {
      (Some(first), Some(last)) if from.1 <= to.1 => (first, last),
      (Some(first), Some(last)) => (last, first),
      _ => {
        cx.notify();
        return;
      }
    };
    self.grid.anchor = Some(near.1.clone());
    self.selected = far.0;
    self.locate = true;
    cx.notify();
  }

  pub(super) fn end_marquee(&mut self, cx: &mut Context<Self>) {
    let Some(marquee) = self.grid.marquee.take() else {
      return;
    };
    if !marquee.dragged {
      let (x, y) = marquee.from;
      match self.grid.layout.at(x, y) {
        Some(index) => self.select_to(index, marquee.modifiers.platform, cx),
        // Beside the photos: only the current one stays selected.
        None if !marquee.modifiers.platform && !marquee.modifiers.shift => self.grid.group.clear(),
        None => {}
      }
    }
    cx.notify();
  }

  /// Scrolls while the marquee is dragged past the top or the bottom.
  fn scroll_marquee(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    let bounds = self.grid.scroll.bounds();
    let Some(pointer) = self.grid.marquee.as_ref().filter(|marquee| marquee.dragged) else {
      return;
    };
    let y = pointer.pointer.y;
    let past = f32::from((y - bounds.bottom()).max(px(0.0)) + (y - bounds.top()).min(px(0.0)));
    if past != 0.0 {
      let before = self.grid.scrolled();
      self
        .grid
        .scroll_to(before + (past * 0.3).clamp(-30.0, 30.0), bounds.size.height.into());
      if self.grid.scrolled() != before {
        self.select_in_marquee(cx);
        window.request_animation_frame();
      }
    }
  }

  pub(super) fn grid(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
    self.scroll_marquee(window, cx);
    let (top, viewport) = (self.grid.scrolled(), self.grid.viewport(window));
    let mut showing: Vec<usize> = self.grid.layout.between(top - 100.0, top + viewport + 100.0).collect();
    showing.extend(
      self
        .grid
        .motions
        .keys()
        .filter(|index| !showing.contains(index))
        .copied()
        .collect::<Vec<_>>(),
    );
    let group: Rc<[PhotoPath]> = if self.grid.group.is_empty() {
      Rc::new([])
    } else {
      self.targets(cx).into()
    };
    let (frames, heads) = self.around_photos(&showing);
    let tiles: Vec<_> = showing.into_iter().map(|index| self.tile(index, &group, cx)).collect();
    let marquee = self
      .grid
      .marquee
      .as_ref()
      .filter(|marquee| marquee.dragged)
      .map(|marquee| {
        let rect = Rect::between(marquee.from, self.grid.place(marquee.pointer));
        div()
          .absolute()
          .left(px(rect.left))
          .top(px(rect.top))
          .w(px(rect.width))
          .h(px(rect.height))
          .border_1()
          .border_color(rgb(BLUE))
          .bg(rgba(BLUE << 8 | 0x26))
      });
    let empty = self.grid.shown.is_empty().then(|| self.empty(cx));
    let grid = div()
      .id("grid")
      .track_focus(&self.photos_focus)
      .flex_1()
      .min_h_0()
      .overflow_y_scroll()
      .track_scroll(&self.grid.scroll)
      // Before the photos hear of it: with Shift, dragging one selects instead of taking it along.
      .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, window, cx| {
        if event.button == MouseButton::Left && event.modifiers.shift {
          cx.stop_propagation();
          this.start_marquee(event, window, cx);
        }
      }))
      .on_mouse_down(
        MouseButton::Left,
        cx.listener(|this, event: &MouseDownEvent, window, cx| {
          let (x, y) = this.grid.place(event.position);
          if this.grid.layout.at(x, y).is_none() {
            this.start_marquee(event, window, cx);
          }
        }),
      )
      .on_pinch(cx.listener(|this, event: &PinchEvent, _, cx| this.pinch(event, cx)))
      .child(
        div()
          .relative()
          .w_full()
          .h(px(self.grid.layout.total()))
          .children(heads)
          .children(frames)
          .children(tiles)
          .children(marquee)
          .children(empty.map(|empty| empty.absolute().top(px(10.0)).left(px(12.0)))),
      );
    Self::photo_actions(grid, cx)
  }

  /// The frames around open stacks, and the lines over groups. What goes on in the next row has no end there.
  fn around_photos(&self, showing: &[usize]) -> (Vec<Div>, Vec<Div>) {
    let grid = &self.grid;
    let (mut frames, mut heads) = (Vec::new(), Vec::new());
    let rows: HashSet<usize> = showing.iter().map(|&index| grid.layout.row_of(index)).collect();
    let has_groups = grid.layout.head > 0.0;
    let place = |left: f32, top: f32, right: f32| div().absolute().left(px(left)).top(px(top)).w(px(right - left));
    for row in rows {
      let photos: Vec<usize> = grid.layout.rows[row].clone().collect();
      let ends = |photos: &[usize]| {
        let (first, last) = (photos[0], photos[photos.len() - 1]);
        (first, last, grid.layout.rect(first), grid.layout.rect(last))
      };
      let is_together = |a: &usize, b: &usize| grid.tiles[*a].stack == grid.tiles[*b].stack;
      for stack in photos
        .chunk_by(is_together)
        .filter(|stack| grid.tiles[stack[0]].is_open)
      {
        let (first, last, from, to) = ends(stack);
        let is_start = grid.tiles[first].index == 0;
        let is_end = grid.tiles[last].index + 1 == grid.tiles[last].size;
        frames.push(
          place(from.left - FRAME, from.top - FRAME, to.left + to.width + FRAME)
            .h(px(from.height + layout::LABEL + FRAME))
            .bg(rgb(PANEL))
            .border_color(rgb(BLUE))
            .border_t_1()
            .border_b_1()
            .when(is_start, |frame| frame.border_l_1())
            .when(is_end, |frame| frame.border_r_1()),
        );
      }
      if !has_groups {
        continue;
      }
      for group in photos.chunk_by(|a, b| grid.tiles[*a].group == grid.tiles[*b].group) {
        let (first, _, from, to) = ends(group);
        let of = grid.tiles[first].group;
        let is_start = first == 0 || grid.tiles[first - 1].group != of;
        let text = is_start.then(|| match of {
          Some(_) => {
            let photos = grid.tiles[first..].iter().take_while(|info| info.group == of);
            format!("{} photos", photos.map(TileInfo::count).sum::<usize>())
          }
          None => "not grouped".into(),
        });
        heads.push(
          place(from.left, from.top - grid.layout.head, to.left + to.width)
            .h(px(14.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .text_size(SMALL)
            .line_height(px(14.0))
            .when(of.is_none(), |head| head.text_color(rgb(DIM)))
            .children(text.map(|text| div().min_w_0().truncate().child(text)))
            .when(of.is_some(), |head| head.child(div().flex_1().h(px(1.0)).bg(rgb(EDGE)))),
        );
      }
    }
    (frames, heads)
  }

  /// How many photos are in a stack, which opens and closes it.
  fn stack_button(&self, index: usize, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
    let info = self
      .grid
      .tiles
      .get(index)
      .filter(|info| info.size > 1 && info.index == 0)?;
    let (arrow, color, back) = if info.is_open {
      ("icons/chevron-up.svg", BACK, rgb(BLUE))
    } else {
      ("icons/chevron-right.svg", 0xffffff, rgba(0x000000c8))
    };
    Some(
      div()
        .id(("stack", index))
        .absolute()
        .left(px(6.0))
        .bottom(px(6.0))
        .h(px(18.0))
        .flex()
        .items_center()
        .gap(px(3.0))
        .pl(px(6.0))
        .pr(px(4.0))
        .bg(back)
        .text_color(rgb(color))
        .child(info.size.to_string())
        .child(icon(arrow).size(px(11.0)).text_color(rgb(color)))
        .tooltip(tip(
          if info.is_open { "close stack" } else { "open stack" },
          &ToggleStack,
        ))
        // Its click isn't also a click on the photo.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, window, cx| {
          cx.stop_propagation();
          window.focus(&this.photos_focus, cx);
          this.toggle_stack(index, cx);
        })),
    )
  }

  fn tile(&self, index: usize, group: &Rc<[PhotoPath]>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
    let photo = self.grid.shown[index].clone();
    let image = self.library.update(cx, |library, cx| library.tile_image(&photo, cx));
    let under = self.grid.under.get(&index).cloned();
    let is_stack = under.is_some();
    let photos = under.unwrap_or_else(|| Rc::new([photo.clone()]));
    let name: SharedString = self.library.read(cx).name(&photo).into();
    let collections = &self.library.read(cx).collections;
    let picked = photos.iter().all(|photo| collections.is_select(photo));
    let edges = is_stack.then(|| {
      [(4.0, 0x7d8590), (8.0, 0x59616b)].map(|(inset, color)| {
        let edge = div().absolute().left(px(inset)).right(px(inset)).h(px(1.0));
        edge.top(px(-0.75 * inset)).bg(rgb(color))
      })
    });
    let selected = self.is_selected(index, &photo);
    let rect = self.grid.layout.rect(index);
    let motion = self.grid.motions.get(&index);
    let (left, top) = motion.map_or((0.0, 0.0), Motion::offset);
    let opacity = motion
      .filter(|motion| motion.appears)
      .map_or(1.0, |motion| 1.0 - motion.left());
    let dragged = if selected && !group.is_empty() {
      Dragged(group.clone())
    } else {
      Dragged(photos.clone())
    };
    let pick = div()
      .id(("pick", index))
      .absolute()
      // Larger than it looks, to be easier to click.
      .top_0()
      .right_0()
      .pt(px(6.0))
      .pr(px(6.0))
      .pl(px(6.0))
      .pb(px(6.0))
      .child(
        div()
          .size(px(15.0))
          .flex()
          .items_center()
          .justify_center()
          .map(|check| {
            if picked {
              check.bg(rgb(BLUE)).child(tick(px(11.0)))
            } else {
              check
                .border_1()
                .border_color(rgb(0xffffff))
                .bg(rgba(0x00000080))
                .invisible()
                .group_hover("tile", |check| check.visible())
            }
          }),
      )
      // Its click isn't also a click on the photo.
      .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
      .on_click(cx.listener({
        let (photo, under) = (photo.clone(), photos.clone());
        move |this, _, window, cx| {
          // On a selected photo, it's for all of them.
          let mut photos = this.targets(cx);
          if !photos.contains(&photo) {
            photos = under.to_vec();
            this.grid.group.clear();
            this.grid.anchor = None;
          }
          // The keyboard carries on from here.
          this.selected = index;
          this.locate = true;
          window.focus(&this.photos_focus, cx);
          this.pick(&photos, window, cx);
        }
      }));
    div()
      .id(("photo", index))
      .group("tile")
      .absolute()
      .left(px(rect.left + left))
      .top(px(rect.top + top))
      .w(px(rect.width))
      .opacity(opacity)
      .child(
        div()
          .relative()
          .w_full()
          .h(px(rect.height))
          .bg(rgb(HOVER))
          .children(edges.into_iter().flatten())
          .when_some(image, |frame, image| {
            frame.child(
              img(image)
                .absolute()
                .inset_0()
                .size_full()
                .object_fit(ObjectFit::Contain),
            )
          })
          .when(selected, |frame| {
            frame.child(div().absolute().inset(px(-3.0)).border_2().border_color(rgb(BLUE)))
          })
          .child(pick)
          .children(self.stack_button(index, cx)),
      )
      .child(
        div()
          .h(px(20.0))
          .pt(px(4.0))
          .text_size(SMALL)
          .line_height(px(14.0))
          .text_color(rgb(if selected { BLUE } else { DIM }))
          .truncate()
          .child(name.clone()),
      )
      .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
        window.focus(&this.photos_focus, cx);
        if event.modifiers().platform {
          this.toggle(index, cx);
        } else {
          this.select(index, cx);
          if event.click_count() == 2 {
            this.open_viewer(window, cx);
          }
        }
      }))
      .on_mouse_down(
        MouseButton::Right,
        cx.listener({
          let photo = photo.clone();
          move |this, event: &MouseDownEvent, window, cx| {
            if !this.is_selected(index, &photo) {
              this.select(index, cx);
            }
            window.focus(&this.photos_focus, cx);
            this.show_menu(event.position, window, cx);
          }
        }),
      )
      .on_drag(dragged, move |Dragged(photos), grabbed, _, cx| {
        let label = match &**photos {
          [_] => name.clone(),
          photos => format!("{} photos", photos.len()).into(),
        };
        cx.new(|_| DragLabel { label, grabbed })
      })
      // Past the window's edge, macOS takes over, and other apps can take the files.
      .external_drag_payload(|Dragged(photos): &Dragged, _, _| {
        let files = photos.iter().map(|photo| (PathBuf::from(photo.as_str()), false));
        Some(ExternalDragPayload::Files(FileDragPaths::new(files)))
      })
  }
}

/// What follows the pointer while photos are dragged inside the window.
struct DragLabel {
  label: SharedString,
  /// Where the pointer was on the photo. GPUI draws this as far from the pointer as the photo's corner was.
  grabbed: Point<Pixels>,
}

const DRAG_LABEL_HEIGHT: Pixels = px(22.0);

/// Where the label goes: below and to the right of the pointer, or where there's room for it.
fn beside_pointer(pointer: Point<Pixels>, width: Pixels, window: Size<Pixels>) -> Point<Pixels> {
  let margin = px(4.0);
  let x = (pointer.x + px(12.0)).min(window.width - width - margin).max(margin);
  let below = pointer.y + px(16.0);
  let y = if below + DRAG_LABEL_HEIGHT + margin <= window.height {
    below
  } else {
    pointer.y - DRAG_LABEL_HEIGHT - px(6.0)
  };
  point(x, y)
}

impl Render for DragLabel {
  fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
    let run = TextRun {
      len: self.label.len(),
      font: font(style::FONT),
      color: rgb(INK).into(),
      background_color: None,
      underline: None,
      strikethrough: None,
    };
    let text = window.text_system().shape_line(self.label.clone(), TEXT, &[run], None);
    // With its padding and border.
    let width = (text.width() + px(15.0)).min(px(300.0));
    let pointer = window.mouse_position();
    let place = beside_pointer(pointer, width, window.viewport_size()) - (pointer - self.grabbed);
    div().child(
      div()
        .absolute()
        .left(place.x)
        .top(place.y)
        .w(width)
        .h(DRAG_LABEL_HEIGHT)
        .flex()
        .items_center()
        .px(px(6.0))
        .border_1()
        .border_color(rgb(BLUE))
        .bg(rgb(BLUE_BACK))
        .font_family(style::FONT)
        .text_size(TEXT)
        .line_height(px(16.0))
        .text_color(rgb(INK))
        .child(div().min_w_0().truncate().child(self.label.clone())),
    )
  }
}

#[cfg(test)]
mod tests {
  // GPUI's glob import would otherwise replace it.
  use core::prelude::v1::test;

  use super::*;

  #[test]
  fn the_drag_label_stays_in_the_window() {
    let window = size(px(800.0), px(600.0));
    let place = |x: f32, y: f32| {
      let place = beside_pointer(point(px(x), px(y)), px(100.0), window);
      (f32::from(place.x), f32::from(place.y))
    };
    assert_eq!(place(200.0, 200.0), (212.0, 216.0));
    assert_eq!(place(0.0, 0.0), (12.0, 16.0));
    assert_eq!(place(790.0, 200.0), (696.0, 216.0));
    // Above the pointer rather than under it.
    assert_eq!(place(200.0, 590.0), (212.0, 562.0));
  }
}
