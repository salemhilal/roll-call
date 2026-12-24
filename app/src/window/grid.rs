//! The grid of photos: where they go, which are selected, and how they move.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use super::*;
use crate::layout::{self, Rect};
use crate::style::{BLUE, HOVER, INK, SMALL, tick};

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
  kept: HashSet<String>,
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
  shown: Vec<String>,
  query: Query,
  order: Order,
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
  pub group: HashSet<String>,
  /// The photo that a range is selected from, if it isn't the current one.
  anchor: Option<String>,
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

/// Photos being dragged.
#[derive(Clone)]
pub struct Dragged(pub Rc<[String]>);

impl SearchWindow {
  /// Tiles the photos again. Keeps what's on screen in place if they changed size, unless the selection has to be shown.
  pub(super) fn lay_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    let photos: Vec<String> = self.photos(cx).into_iter().cloned().collect();
    if self.view != View::Search {
      // The search thread measures results itself.
      self.library.update(cx, |library, _| library.measure(&photos));
    }
    let library = self.library.read(cx);
    let grid = &mut self.grid;
    let same_photos = photos == grid.shown;
    let same_view = grid.view == Some(self.view);
    if self.view == View::Search && library.results_query != grid.query {
      grid.query = library.results_query.clone();
      grid.group.clear();
      grid.anchor = None;
      self.selected = 0;
      grid.reveal = true;
    } else if !same_photos && !grid.reveal {
      // The same search again, such as after indexing: the selection stays on its photo, wherever that went.
      let selected = grid.shown.get(self.selected);
      if let Some(index) = photos.iter().position(|photo| Some(photo) == selected) {
        self.selected = index;
        // In another order, it may be anywhere.
        grid.reveal = self.view == View::Search && grid.order != library.results_order;
      }
    }
    if self.view == View::Search {
      grid.order = library.results_order;
    }
    self.selected = self.selected.min(photos.len().saturating_sub(1));
    if !same_photos && !grid.group.is_empty() {
      let there: HashSet<&String> = photos.iter().collect();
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
    let new = Layout::new(photos.iter().map(|photo| library.aspect(photo)), width, height);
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
      let top = grid.layout.rect(self.selected).top - layout::TOP;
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
    if self.viewing && self.grid.shown.is_empty() {
      self.close_viewer(window, cx);
    }
  }

  pub(super) fn is_selected(&self, index: usize, photo: &str) -> bool {
    if self.grid.group.is_empty() {
      index == self.selected
    } else {
      self.grid.group.contains(photo)
    }
  }

  /// The selected photos, in order. The viewer is only about the one it shows.
  pub(super) fn targets(&self, cx: &App) -> Vec<String> {
    if self.viewing || self.grid.group.is_empty() {
      return self.selected_photo(cx).into_iter().collect();
    }
    let selected = |photo: &&String| self.grid.group.contains(*photo);
    self.photos(cx).into_iter().filter(selected).cloned().collect()
  }

  /// Selects only this photo, and shows it.
  pub(super) fn select(&mut self, index: usize, cx: &mut Context<Self>) {
    self.selected = index.min(self.photos(cx).len().saturating_sub(1));
    self.grid.group.clear();
    self.grid.anchor = None;
    self.grid.reveal = true;
    self.locate = true;
    cx.notify();
  }

  /// Selects every photo from where the last range began to this one, besides what's selected already if `add`.
  pub(super) fn select_to(&mut self, index: usize, add: bool, cx: &mut Context<Self>) {
    let photos: Vec<String> = self.photos(cx).into_iter().cloned().collect();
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
    let photos: Vec<String> = self.photos(cx).into_iter().cloned().collect();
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

  /// Goes to the photo this many before or after. The viewer stays among the selected ones, if there are several.
  pub(super) fn step(&mut self, by: isize, cx: &mut Context<Self>) {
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
    let inside: Vec<(usize, String)> = inside
      .into_iter()
      .filter_map(|index| Some((index, photos.get(index)?.to_string())))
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
    let group: Rc<[String]> = if self.grid.group.is_empty() {
      Rc::new([])
    } else {
      self.targets(cx).into()
    };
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
          .children(tiles)
          .children(marquee)
          .children(empty.map(|empty| empty.absolute().top(px(10.0)).left(px(12.0)))),
      );
    Self::photo_actions(grid, cx)
  }

  fn tile(&self, index: usize, group: &Rc<[String]>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
    let photo = self.grid.shown[index].clone();
    let image = self.library.update(cx, |library, cx| library.tile_image(&photo, cx));
    let picked = self.library.read(cx).collections.is_select(&photo);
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
      Dragged(Rc::new([photo.clone()]))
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
        let photo = photo.clone();
        move |this, _, window, cx| {
          // On a selected photo, it's for all of them.
          let mut photos = this.targets(cx);
          if !photos.contains(&photo) {
            photos = vec![photo.clone()];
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
          .child(pick),
      )
      .child(
        div()
          .h(px(20.0))
          .pt(px(4.0))
          .text_size(SMALL)
          .line_height(px(14.0))
          .text_color(rgb(if selected { BLUE } else { DIM }))
          .truncate()
          .child(file_name(&photo)),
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
      .on_drag(dragged, |Dragged(photos), grabbed, _, cx| {
        let label = match &**photos {
          [photo] => file_name(photo),
          photos => format!("{} photos", photos.len()),
        };
        cx.new(|_| DragLabel {
          label: label.into(),
          grabbed,
        })
      })
      // Past the window's edge, macOS takes over, and other apps can take the files.
      .external_drag_payload(|Dragged(photos): &Dragged, _, _| {
        let files = photos.iter().map(|photo| (PathBuf::from(photo), false));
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
