//! The window: a sidebar of folders and collections, the grid of photos, and the viewer over it.

use std::collections::HashSet;
use std::ops::Range;
use std::path::PathBuf;

use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::native_menu::NativeMenu;
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::{ActiveTheme, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::layout::Layout;
use crate::library::{Library, ROW_HEIGHTS};
use crate::{folders, native};

const SIDEBAR: f32 = 230.0;
/// The top of the window, where the title bar would be: the close, minimize and zoom buttons are here, and dragging it
/// moves the window.
const TOP: f32 = 44.0;
pub const TRAFFIC_LIGHTS: Point<Pixels> = Point {
  x: px(16.0),
  y: px(15.0),
};
const GAP: f32 = 4.0;
/// Around the photo in its tile, where the selection shows.
const EDGE: f32 = 4.0;
const LABEL: f32 = 22.0;
const BLUE: u32 = 0x2f7cf6;

actions!(
  photos,
  [
    ToggleSearch,
    FocusGrid,
    SelectLeft,
    SelectRight,
    SelectUp,
    SelectDown,
    ToggleViewer,
    CloseViewer,
    ToggleSelect,
    RemoveFromGallery,
    CopyPath,
    ShowInFinder
  ]
);

/// Moves Selects into the gallery at this index.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = photos, no_json)]
struct AddSelectsTo(usize);

/// The keys for photos, which the grid and the viewer share.
pub fn key_bindings() -> Vec<KeyBinding> {
  let photos = Some("Photos");
  vec![
    KeyBinding::new("cmd-f", ToggleSearch, None),
    KeyBinding::new("left", SelectLeft, photos),
    KeyBinding::new("right", SelectRight, photos),
    KeyBinding::new("up", SelectUp, photos),
    KeyBinding::new("down", SelectDown, photos),
    KeyBinding::new("space", ToggleViewer, photos),
    KeyBinding::new("escape", CloseViewer, photos),
    // As Lightroom's Quick Collection.
    KeyBinding::new("b", ToggleSelect, photos),
    KeyBinding::new("cmd-c", CopyPath, photos),
    KeyBinding::new("cmd-r", ShowInFinder, photos),
  ]
}

/// Which photos the grid shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum View {
  Search,
  Selects,
  Gallery(usize),
}

pub struct SearchWindow {
  library: Entity<Library>,
  input: Entity<InputState>,
  /// The field for a gallery's name, while saving Selects.
  naming: Option<Entity<InputState>>,
  grid: FocusHandle,
  viewer: FocusHandle,
  viewing: bool,
  view: View,
  /// The search view shows only results in this folder, if there is one. See `shown_folder`.
  folder: Option<String>,
  collapsed: HashSet<String>,
  /// The grid and the viewer share it, so moving in one moves the other.
  selected: usize,
  /// The photos in `layout`, and the search they were found by.
  shown: Vec<String>,
  shown_query: String,
  layout: Layout,
  /// The width and row height that `layout` is for.
  laid_out: (f32, f32),
  /// A photo in the top row showing, which stays there when the photos change size.
  top: usize,
  /// The selection moved, and should be in view.
  reveal: bool,
  scroll: UniformListScrollHandle,
  row_height: Entity<SliderState>,
  /// The mouse went down where dragging moves the window.
  moving_window: bool,
}

impl SearchWindow {
  pub fn new(library: Entity<Library>, window: &mut Window, cx: &mut Context<Self>) -> Self {
    let query = library.read(cx).query.clone();
    let input = cx.new(|cx| {
      InputState::new(window, cx)
        .placeholder("Describe a photo")
        .default_value(query)
    });
    cx.subscribe_in(
      &input,
      window,
      |this, input, event: &InputEvent, window, cx| match event {
        InputEvent::Change => {
          let query = input.read(cx).value().to_string();
          this.show(View::Search, cx);
          this.library.update(cx, |library, cx| library.search(query, cx));
        }
        InputEvent::PressEnter { .. } => window.focus(&this.grid, cx),
        _ => {}
      },
    )
    .detach();
    cx.observe(&library, |_, _, cx| cx.notify()).detach();
    let height = library.read(cx).settings().row_height;
    let row_height = cx.new(|_| {
      SliderState::new()
        .min(*ROW_HEIGHTS.start())
        .max(*ROW_HEIGHTS.end())
        .step(5.0)
        .default_value(height)
    });
    cx.subscribe(&row_height, |this, _, event: &SliderEvent, cx| {
      this.library.update(cx, |library, cx| match event {
        SliderEvent::Change(height) => library.set_row_height(height.end(), cx),
        SliderEvent::Release(_) => library.save_settings(),
      });
    })
    .detach();
    input.update(cx, |input, cx| input.focus(window, cx));
    SearchWindow {
      library,
      input,
      naming: None,
      grid: cx.focus_handle(),
      viewer: cx.focus_handle(),
      viewing: false,
      view: View::Search,
      selected: 0,
      folder: None,
      collapsed: HashSet::new(),
      shown: Vec::new(),
      shown_query: String::new(),
      layout: Layout::default(),
      laid_out: (0.0, 0.0),
      top: 0,
      reveal: false,
      scroll: UniformListScrollHandle::new(),
      row_height,
      moving_window: false,
    }
  }

  /// The folder chosen or, while that has no results, the nearest around it in the tree. The choice is kept, for when
  /// a later search finds something there.
  fn shown_folder(&self, cx: &App) -> Option<String> {
    let library = self.library.read(cx);
    folders::nearest_shown(self.folder.as_ref()?, &library.folders, &library.results)
  }

  fn photos<'a>(&self, cx: &'a App) -> Vec<&'a String> {
    let library = self.library.read(cx);
    match (self.view, &self.shown_folder(cx)) {
      (View::Search, Some(folder)) => library
        .results
        .iter()
        .filter(|photo| folders::contains(folder, photo))
        .collect(),
      (View::Search, None) => library.results.iter().collect(),
      (View::Selects, _) => library.collections.selects.iter().collect(),
      (View::Gallery(index), _) => library
        .collections
        .galleries
        .get(index)
        .map_or(Vec::new(), |gallery| gallery.photos.iter().collect()),
    }
  }

  fn selected_photo(&self, cx: &App) -> Option<String> {
    self.photos(cx).get(self.selected).map(|photo| photo.to_string())
  }

  fn show(&mut self, view: View, cx: &mut Context<Self>) {
    self.view = view;
    self.naming = None;
    self.select(0, cx);
  }

  /// Shows the results in one folder, or in all of them.
  fn show_folder(&mut self, folder: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
    self.folder = folder;
    self.show(View::Search, cx);
    window.focus(&self.grid, cx);
  }

  fn select(&mut self, index: usize, cx: &mut Context<Self>) {
    self.selected = index.min(self.photos(cx).len().saturating_sub(1));
    self.reveal = true;
    cx.notify();
  }

  /// Tiles the photos again. Keeps the top row in place if they changed size, unless the selection has to be shown.
  fn lay_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    let photos: Vec<String> = self.photos(cx).into_iter().cloned().collect();
    if self.view != View::Search {
      // The search thread measures results itself.
      self.library.update(cx, |library, _| library.measure(&photos));
    }
    let same_photos = photos == self.shown;
    if self.view == View::Search && self.library.read(cx).results_query != self.shown_query {
      self.shown_query = self.library.read(cx).results_query.clone();
      self.selected = 0;
      self.reveal = true;
    } else if !same_photos && !self.reveal {
      // The same search again, such as after indexing: the selection stays on its photo, wherever that went.
      let selected = self.shown.get(self.selected);
      if let Some(index) = photos.iter().position(|photo| Some(photo) == selected) {
        self.selected = index;
      }
    }
    self.selected = self.selected.min(photos.len().saturating_sub(1));
    if self.viewing && photos.is_empty() {
      self.close_viewer(window, cx);
    }
    let library = self.library.read(cx);
    let height = library.settings().row_height;
    let available = f32::from(window.viewport_size().width) - SIDEBAR - 2.0 * GAP;
    let resized = self.laid_out != (available, height);
    if !resized {
      let scrolled = -f32::from(self.scroll.0.borrow().base_handle.offset().y);
      // A little over, because a row's own top may be rounded down into the row before.
      let row = ((scrolled + 1.0) / Self::row_space(height)) as usize;
      if let Some(row) = self.layout.rows.get(row)
        && !row.contains(&self.top)
      {
        self.top = row.start;
      }
    }
    let old_row = self.layout.row_of(self.top);
    let widths = photos.iter().map(|photo| library.aspect(photo) * height + 2.0 * EDGE);
    self.layout = Layout::new(widths, available, GAP);
    self.laid_out = (available, height);
    // Shapes that have just been read can move photos to other rows.
    let moved = resized || (same_photos && self.layout.row_of(self.top) != old_row);
    if std::mem::take(&mut self.reveal) {
      self
        .scroll
        .scroll_to_item(self.layout.row_of(self.selected), ScrollStrategy::Nearest);
    } else if moved && self.top < photos.len() {
      self
        .scroll
        .scroll_to_item_strict(self.layout.row_of(self.top), ScrollStrategy::Top);
    }
    self.shown = photos;
  }

  /// How much each row takes up, for photos this tall.
  fn row_space(height: f32) -> f32 {
    height + 2.0 * EDGE + LABEL + GAP
  }

  fn open_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    if self.selected_photo(cx).is_some() {
      self.viewing = true;
      window.focus(&self.viewer, cx);
      cx.notify();
    }
  }

  fn close_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    self.viewing = false;
    window.focus(&self.grid, cx);
    cx.notify();
  }

  /// After photos were taken out of the view: stays at the same place in it.
  fn photos_removed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    // Without scrolling: the photo was in view when it was taken out.
    self.selected = self.selected.min(self.photos(cx).len().saturating_sub(1));
    cx.notify();
    if self.viewing && self.photos(cx).is_empty() {
      self.close_viewer(window, cx);
    }
  }

  fn toggle_select(&mut self, photo: &str, window: &mut Window, cx: &mut Context<Self>) {
    self.library.update(cx, |library, cx| {
      library.edit_collections(cx, |collections| collections.toggle_select(photo))
    });
    self.photos_removed(window, cx);
  }

  fn remove_from_gallery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    let (View::Gallery(index), Some(photo)) = (self.view, self.selected_photo(cx)) else {
      return;
    };
    self.library.update(cx, |library, cx| {
      library.edit_collections(cx, |collections| {
        if let Some(gallery) = collections.galleries.get_mut(index) {
          gallery.photos.retain(|other| *other != photo);
        }
      });
    });
    self.photos_removed(window, cx);
  }

  /// Asks for a name to save Selects under.
  fn name_gallery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    let input = cx.new(|cx| InputState::new(window, cx).placeholder("Gallery name"));
    cx.subscribe_in(&input, window, |this, input, event: &InputEvent, window, cx| {
      if let InputEvent::PressEnter { .. } = event {
        let name = input.read(cx).value().to_string();
        let saved = this.library.update(cx, |library, cx| {
          library.edit_collections(cx, |collections| collections.save_selects(&name))
        });
        if let Some(index) = saved {
          this.show(View::Gallery(index), cx);
          window.focus(&this.grid, cx);
        }
      }
    })
    .detach();
    input.update(cx, |input, cx| input.focus(window, cx));
    self.naming = Some(input);
    cx.notify();
  }

  /// Offers the galleries to move Selects into.
  fn show_galleries_menu(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
    let mut menu = NativeMenu::new();
    for (index, gallery) in self.library.read(cx).collections.galleries.iter().enumerate() {
      menu = menu.menu(gallery.name.clone(), Box::new(AddSelectsTo(index)));
    }
    // The menu's choice goes to whatever has the focus.
    window.focus(&self.grid, cx);
    menu.show(position, window, cx);
  }

  /// Asks where to copy the gallery's photos to.
  fn export_gallery(&mut self, index: usize, cx: &mut Context<Self>) {
    let Some(gallery) = self.library.read(cx).collections.galleries.get(index) else {
      return;
    };
    let name = gallery.name.replace(['/', ':'], "-");
    let chosen = cx.prompt_for_new_path(&std::env::home_dir().unwrap_or_default(), Some(&name));
    let (library, gallery) = (self.library.clone(), gallery.clone());
    cx.spawn(async move |_, cx| {
      if let Ok(Ok(Some(folder))) = chosen.await {
        library.update(cx, |library, cx| library.export(gallery, folder, cx));
      }
    })
    .detach();
  }

  /// Asks first: a gallery can't be brought back.
  fn delete_gallery(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
    let Some(gallery) = self.library.read(cx).collections.galleries.get(index).cloned() else {
      return;
    };
    let answer = window.prompt(
      PromptLevel::Warning,
      &format!("Delete the gallery “{}”?", gallery.name),
      Some("The photos themselves stay where they are."),
      &["Delete", "Cancel"],
      cx,
    );
    cx.spawn_in(window, async move |this, cx| {
      if answer.await != Ok(0) {
        return;
      }
      let _ = this.update_in(cx, |this, window, cx| {
        this.library.update(cx, |library, cx| {
          library.edit_collections(cx, |collections| {
            collections.galleries.retain(|other| *other != gallery)
          });
        });
        this.show(View::Search, cx);
        window.focus(&this.grid, cx);
      });
    })
    .detach();
  }

  fn add_folder(&mut self, cx: &mut Context<Self>) {
    let chosen = cx.prompt_for_paths(PathPromptOptions {
      files: false,
      directories: true,
      multiple: true,
      prompt: Some("Add".into()),
    });
    let library = self.library.clone();
    cx.spawn(async move |_, cx| {
      if let Ok(Ok(Some(folders))) = chosen.await {
        library.update(cx, |library, cx| library.add_folders(folders, cx));
      }
    })
    .detach();
  }

  fn show_menu(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
    let Some(photo) = self.selected_photo(cx) else { return };
    let picked = self.library.read(cx).collections.is_select(&photo);
    let label = if picked {
      "Remove from Selects"
    } else {
      "Add to Selects"
    };
    let mut menu = NativeMenu::new().menu(label, Box::new(ToggleSelect));
    if let View::Gallery(_) = self.view {
      menu = menu.menu("Remove from Gallery", Box::new(RemoveFromGallery));
    }
    menu
      .separator()
      .menu("Copy Path", Box::new(CopyPath))
      .menu("Show in Finder", Box::new(ShowInFinder))
      .show(position, window, cx);
  }

  /// What the grid and the viewer both do.
  fn photo_actions(element: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
    element
      .key_context("Photos")
      .on_action(cx.listener(|this, _: &SelectLeft, _, cx| this.select(this.selected.saturating_sub(1), cx)))
      .on_action(cx.listener(|this, _: &SelectRight, _, cx| this.select(this.selected + 1, cx)))
      .on_action(cx.listener(|this, _: &SelectUp, _, cx| {
        if let Some(above) = this.layout.beside(this.selected, -1) {
          this.select(above, cx);
        }
      }))
      .on_action(cx.listener(|this, _: &SelectDown, _, cx| {
        if let Some(below) = this.layout.beside(this.selected, 1) {
          this.select(below, cx);
        }
      }))
      .on_action(cx.listener(|this, _: &ToggleViewer, window, cx| {
        if this.viewing {
          this.close_viewer(window, cx)
        } else {
          this.open_viewer(window, cx)
        }
      }))
      .on_action(cx.listener(|this, _: &CloseViewer, window, cx| {
        if this.viewing {
          this.close_viewer(window, cx);
        }
      }))
      .on_action(cx.listener(|this, _: &ToggleSelect, window, cx| {
        if let Some(photo) = this.selected_photo(cx) {
          this.toggle_select(&photo, window, cx);
        }
      }))
      .on_action(cx.listener(|this, _: &RemoveFromGallery, window, cx| this.remove_from_gallery(window, cx)))
      .on_action(cx.listener(|this, _: &CopyPath, _, cx| {
        if let Some(photo) = this.selected_photo(cx) {
          cx.write_to_clipboard(ClipboardItem::new_string(photo));
        }
      }))
      .on_action(cx.listener(|this, _: &ShowInFinder, _, cx| {
        if let Some(photo) = this.selected_photo(cx) {
          native::reveal(&photo);
        }
      }))
  }

  /// A line of the sidebar.
  fn sidebar_row(id: ElementId, name: String, count: Option<usize>, current: bool, cx: &App) -> Stateful<Div> {
    div()
      .id(id)
      .flex()
      .items_center()
      .gap_1()
      .px_2()
      .py_1()
      .rounded_md()
      .when(current, |row| row.bg(cx.theme().accent))
      .hover(|row| row.bg(cx.theme().accent))
      .child(div().flex_1().min_w_0().truncate().child(name))
      .children(count.map(|count| {
        div()
          .flex_none()
          .text_color(cx.theme().muted_foreground)
          .child(count.to_string())
      }))
  }

  /// Selects, or a gallery: photos can be dropped on it.
  fn collection_row(&self, gallery: Option<usize>, cx: &mut Context<Self>) -> Stateful<Div> {
    let collections = &self.library.read(cx).collections;
    let (id, view, name, count) = match gallery {
      Some(index) => {
        let gallery = &collections.galleries[index];
        (
          ("gallery", index).into(),
          View::Gallery(index),
          gallery.name.clone(),
          gallery.photos.len(),
        )
      }
      None => (
        "selects".into(),
        View::Selects,
        "Selects".to_string(),
        collections.selects.len(),
      ),
    };
    Self::sidebar_row(id, name, Some(count), view == self.view, cx)
      .on_click(cx.listener(move |this, _, window, cx| {
        this.show(view, cx);
        window.focus(&this.grid, cx);
      }))
      .drag_over::<PathBuf>(|row, _, _, _| row.bg(rgb(BLUE)))
      .on_drop(cx.listener(move |this, photo: &PathBuf, _, cx| {
        let photo = photo.to_string_lossy();
        this.library.update(cx, |library, cx| {
          library.edit_collections(cx, |collections| collections.add(&photo, gallery));
        });
      }))
  }

  fn folder_row(&self, index: usize, row: folders::Row, cx: &mut Context<Self>) -> impl IntoElement + use<> {
    let current = self.view == View::Search && self.shown_folder(cx).as_ref() == Some(&row.path);
    let checked = self.library.read(cx).is_checked(&row.path);
    let arrow = match (row.has_children, self.collapsed.contains(&row.path)) {
      (false, _) => "",
      (true, true) => "▸",
      (true, false) => "▾",
    };
    let toggle = div()
      .id(("arrow", index))
      .w_3()
      .flex_none()
      .text_xs()
      .text_color(cx.theme().muted_foreground)
      .child(arrow)
      .when(row.has_children, |arrow| {
        let path = row.path.clone();
        // Its click isn't also a click on the folder.
        arrow
          .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
          .on_click(cx.listener(move |this, _, _, cx| {
            if !this.collapsed.remove(&path) {
              this.collapsed.insert(path.clone());
            }
            cx.notify();
          }))
      });
    let checkbox = (row.depth == 0 && self.view == View::Search).then(|| {
      let path = row.path.clone();
      div()
        .id(("search-in", index))
        .flex_none()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
          Checkbox::new(("checked", index))
            .small()
            .checked(checked)
            .tab_stop(false)
            .on_click(cx.listener(move |this, checked: &bool, window, cx| {
              this
                .library
                .update(cx, |library, cx| library.set_checked(&path, *checked, cx));
              window.focus(&this.grid, cx);
            })),
        )
    });
    let path = row.path;
    div()
      .flex()
      .items_center()
      .gap_1()
      .pl(px(row.depth as f32 * 12.0))
      .child(toggle)
      .children(checkbox)
      .child(
        Self::sidebar_row(("folder", index).into(), row.name, Some(row.count), current, cx)
          .flex_1()
          .min_w_0()
          .when(row.count == 0, |row| row.text_color(cx.theme().muted_foreground))
          .on_click(cx.listener(move |this, _, window, cx| this.show_folder(Some(path.clone()), window, cx))),
      )
  }

  fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
    let library = self.library.read(cx);
    let tree = folders::tree(&library.folders, &library.results, &self.collapsed);
    let galleries = library.collections.galleries.len();
    let folders: Vec<_> = tree
      .into_iter()
      .enumerate()
      .map(|(index, row)| self.folder_row(index, row, cx))
      .collect();
    let galleries: Vec<_> = (0..galleries)
      .map(|index| {
        self.collection_row(Some(index), cx).on_mouse_down(
          MouseButton::Right,
          cx.listener(move |this, _, window, cx| this.delete_gallery(index, window, cx)),
        )
      })
      .collect();
    let muted = cx.theme().muted_foreground;
    let heading = |name: &'static str| div().px_2().pt_4().pb_1().text_xs().text_color(muted).child(name);
    let search = Self::sidebar_row(
      "search".into(),
      "Search".into(),
      None,
      self.view == View::Search && self.shown_folder(cx).is_none(),
      cx,
    )
    .on_click(cx.listener(|this, _, window, cx| this.show_folder(None, window, cx)));
    div()
      .w(px(SIDEBAR))
      .flex_none()
      .h_full()
      .flex()
      .flex_col()
      .bg(cx.theme().sidebar)
      .border_r_1()
      .border_color(cx.theme().border)
      .child(Self::moves_window(div().id("sidebar-top").flex_none().h(px(TOP)), cx))
      .child(
        div()
          .id("sidebar")
          .flex_1()
          .min_h_0()
          .overflow_y_scroll()
          .px_2()
          .pb_2()
          .text_sm()
          .child(search)
          .child(self.collection_row(None, cx))
          .when(!folders.is_empty(), |sidebar| {
            sidebar.child(heading("Folders")).children(folders)
          })
          .when(!galleries.is_empty(), |sidebar| {
            sidebar.child(heading("Galleries")).children(galleries)
          }),
      )
  }

  /// Makes an element do what a title bar does.
  fn moves_window(element: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
    element
      .on_mouse_down(
        MouseButton::Left,
        cx.listener(|this, _, _, _| this.moving_window = true),
      )
      .on_mouse_up(
        MouseButton::Left,
        cx.listener(|this, _, _, _| this.moving_window = false),
      )
      .on_mouse_up_out(
        MouseButton::Left,
        cx.listener(|this, _, _, _| this.moving_window = false),
      )
      .on_mouse_move(cx.listener(|this, _, window, _| {
        if std::mem::take(&mut this.moving_window) {
          window.start_window_move();
        }
      }))
      .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
        // It isn't also a click on what's around it.
        cx.stop_propagation();
        this.moving_window = false;
        if event.click_count() == 2 {
          window.titlebar_double_click();
        }
      }))
  }

  /// A control inside an element that moves the window, which it shouldn't.
  fn control(control: impl IntoElement) -> Div {
    div()
      .flex_none()
      .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
      .child(control)
  }

  fn button(id: &'static str, label: &'static str, cx: &App) -> Stateful<Div> {
    div()
      .id(id)
      .flex_none()
      .px_3()
      .py_1()
      .rounded_md()
      .bg(cx.theme().secondary)
      .hover(|button| button.bg(cx.theme().secondary_hover))
      .text_sm()
      .child(label)
  }

  /// What's above the photos: the search field, or the name of what's shown and what can be done with it.
  fn header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
    let header = div()
      .id("header")
      .flex_none()
      .flex()
      .items_center()
      .gap_2()
      .h(px(TOP + 8.0))
      .px_3();
    let title = |name: String| div().flex_1().min_w_0().truncate().child(name);
    let header = match (self.view, &self.naming) {
      (View::Search, _) => header
        .child(Self::control(Input::new(&self.input)).flex_1())
        .child(Self::control(
          Self::button("add", "Add folder…", cx).on_click(cx.listener(|this, _, _, cx| this.add_folder(cx))),
        )),
      (View::Selects, Some(input)) => header
        .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
          if event.keystroke.key == "escape" {
            this.naming = None;
            window.focus(&this.grid, cx);
            cx.notify();
          }
        }))
        .child(Self::control(Input::new(input)).w(px(260.0)))
        .child(
          div()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child("Return saves and empties Selects"),
        ),
      (View::Selects, None) => {
        let collections = &self.library.read(cx).collections;
        let some = !collections.selects.is_empty();
        let galleries = !collections.galleries.is_empty();
        header
          .child(title("Selects".into()))
          .when(some && galleries, |header| {
            header.child(Self::control(Self::button("add-to", "Add to gallery…", cx).on_click(
              cx.listener(|this, event: &ClickEvent, window, cx| {
                this.show_galleries_menu(event.position(), window, cx)
              }),
            )))
          })
          .when(some, |header| {
            header.child(Self::control(
              Self::button("save", "Save as gallery…", cx)
                .on_click(cx.listener(|this, _, window, cx| this.name_gallery(window, cx))),
            ))
          })
      }
      (View::Gallery(index), _) => {
        let gallery = self.library.read(cx).collections.galleries.get(index);
        header
          .child(title(gallery.map(|gallery| gallery.name.clone()).unwrap_or_default()))
          .when(gallery.is_some_and(|gallery| !gallery.photos.is_empty()), |header| {
            header.child(Self::control(
              Self::button("export", "Export…", cx)
                .on_click(cx.listener(move |this, _, _, cx| this.export_gallery(index, cx))),
            ))
          })
      }
    };
    Self::moves_window(header, cx)
  }

  /// What to say when there are no photos.
  fn empty_text(&self, cx: &App) -> &'static str {
    let library = self.library.read(cx);
    match self.view {
      View::Search if library.folders.is_empty() => "Add a folder of photos to search it.",
      // Nothing asked for, or not answered yet.
      View::Search if library.query.trim().is_empty() || library.results_query != library.query => "",
      View::Search => "No results here.",
      View::Selects => "Press B on a photo, click its circle, or drag it to Selects to pick it. Picks collect here.",
      View::Gallery(_) => "Drag photos to the gallery's name to add them.",
    }
  }

  fn rows(&mut self, rows: Range<usize>, cx: &mut Context<Self>) -> Vec<Div> {
    let height = self.laid_out.1;
    let photos: Vec<String> = self.photos(cx).into_iter().cloned().collect();
    let rows: Vec<Range<usize>> = self.layout.rows.get(rows).unwrap_or_default().to_vec();
    rows
      .into_iter()
      .map(|row| {
        div()
          .h(px(Self::row_space(height)))
          .flex()
          .items_start()
          .gap(px(GAP))
          .px(px(GAP))
          .children(row.filter_map(|index| Some(self.tile(index, photos.get(index)?.clone(), height, cx))))
      })
      .collect()
  }

  fn tile(&self, index: usize, photo: String, height: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
    let image = self.library.update(cx, |library, cx| library.tile_image(&photo, cx));
    let picked = self.library.read(cx).collections.is_select(&photo);
    let circle = div()
      .id(("pick", index))
      .absolute()
      .top_1()
      .right_1()
      .size_6()
      .rounded_full()
      .flex()
      .items_center()
      .justify_center()
      .text_sm()
      .text_color(rgb(0xffffff))
      .border_1()
      .border_color(rgb(0xffffff))
      .map(|circle| {
        if picked {
          circle.bg(rgb(BLUE)).child("✓")
        } else {
          circle
            .bg(rgba(0x00000080))
            .invisible()
            .group_hover("tile", |circle| circle.visible())
        }
      })
      // Its click isn't also a click on the photo.
      .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
      .on_click(cx.listener({
        let photo = photo.clone();
        move |this, _, window, cx| {
          // The keyboard carries on from here.
          this.selected = index;
          window.focus(&this.grid, cx);
          this.toggle_select(&photo, window, cx);
        }
      }));
    let path = PathBuf::from(&photo);
    div()
      .id(("photo", index))
      .group("tile")
      .flex_none()
      .w(px(self.layout.width(index)))
      .p(px(EDGE))
      .rounded_md()
      .when(index == self.selected, |tile| tile.bg(rgb(BLUE)))
      .child(
        div()
          .relative()
          .w_full()
          .h(px(height))
          .overflow_hidden()
          .rounded_sm()
          .bg(cx.theme().muted)
          .when_some(image, |frame, image| {
            frame.child(
              img(image)
                .absolute()
                .inset_0()
                .size_full()
                .object_fit(ObjectFit::Contain),
            )
          })
          .child(circle),
      )
      .child(div().h(px(LABEL)).pt_1().text_xs().truncate().child(file_name(&path)))
      .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
        this.select(index, cx);
        if event.click_count() == 2 {
          this.open_viewer(window, cx);
        } else {
          window.focus(&this.grid, cx);
        }
      }))
      .on_mouse_down(
        MouseButton::Right,
        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
          this.select(index, cx);
          window.focus(&this.grid, cx);
          this.show_menu(event.position, window, cx);
        }),
      )
      .on_drag(path, |path, _, _, cx| {
        let name = file_name(path);
        cx.new(|_| DragLabel(name))
      })
      // Past the window's edge, macOS takes over, and other apps can take the file.
      .external_drag_payload(|path: &PathBuf, _, _| {
        Some(ExternalDragPayload::Files(FileDragPaths::new([(path.clone(), false)])))
      })
  }

  /// The selected photo, over the whole window.
  fn viewer(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
    let photos = self.photos(cx);
    let count = photos.len();
    let photo = photos.get(self.selected)?.to_string();
    let near = [self.selected.checked_add(1), self.selected.checked_sub(1)];
    let near: Vec<String> = near
      .into_iter()
      .flatten()
      .filter_map(|index| photos.get(index).map(|photo| photo.to_string()))
      .collect();
    // Until the photo has been read, its thumbnail stands in. Never another photo.
    let image = self.library.update(cx, |library, cx| {
      let full = library.full.get(&photo, |library| &mut library.full, cx);
      for photo in near {
        library.full.get(&photo, |library| &mut library.full, cx);
      }
      full.or_else(|| library.tile_image(&photo, cx))
    });
    let picked = self.library.read(cx).collections.is_select(&photo);
    let place = format!("{} of {count}", self.selected + 1);
    let viewer = div()
      .id("viewer")
      .track_focus(&self.viewer)
      .absolute()
      .inset_0()
      .flex()
      .flex_col()
      .bg(rgb(0x000000))
      .text_color(rgb(0xdddddd))
      // Nothing behind it is clicked or scrolled.
      .occlude()
      .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
        if event.click_count() == 2 {
          this.close_viewer(window, cx);
        }
      }))
      .on_mouse_down(
        MouseButton::Right,
        cx.listener(|this, event: &MouseDownEvent, window, cx| this.show_menu(event.position, window, cx)),
      )
      .child(Self::moves_window(div().id("viewer-top").flex_none().h(px(TOP)), cx))
      .child(div().relative().flex_1().min_h_0().when_some(image, |frame, image| {
        frame.child(
          img(image)
            .absolute()
            .inset_0()
            .size_full()
            .object_fit(ObjectFit::Contain),
        )
      }))
      .child(
        div()
          .flex()
          .justify_between()
          .gap_4()
          .px_3()
          .py_2()
          .text_xs()
          .child(div().min_w_0().truncate().child(file_name(&PathBuf::from(&photo))))
          .child(
            div()
              .flex_none()
              .child(if picked { "✓ In Selects" } else { "B adds to Selects" }),
          )
          .child(div().flex_none().child(place)),
      );
    Some(Self::photo_actions(viewer, cx))
  }
}

fn file_name(path: &std::path::Path) -> String {
  path
    .file_name()
    .map(|name| name.to_string_lossy().into_owned())
    .unwrap_or_default()
}

/// What follows the pointer while a photo is dragged inside the window.
struct DragLabel(String);

impl Render for DragLabel {
  fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
    div()
      .px_2()
      .py_1()
      .rounded_md()
      .bg(cx.theme().secondary)
      .text_xs()
      .child(self.0.clone())
  }
}

impl Render for SearchWindow {
  fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
    self.library.update(cx, |library, _| library.begin_frame());
    self.lay_out(window, cx);

    let library = self.library.read(cx);
    let status = library
      .engine_status
      .clone()
      .unwrap_or_else(|| library.index_status.clone());
    // First, because the line is cut off at the end.
    let exporting = match library.export_status.as_str() {
      "" => String::new(),
      status => format!("{status}   "),
    };
    let folders = match library.folders.len() {
      1 => "1 folder".to_string(),
      count => format!("{count} folders"),
    };
    let grid = div().id("grid").track_focus(&self.grid).flex_1().min_h_0().child(
      uniform_list(
        "photos",
        self.layout.rows.len(),
        cx.processor(|this, rows, _, cx| this.rows(rows, cx)),
      )
      .track_scroll(&self.scroll)
      .size_full(),
    );
    let empty = self.layout.rows.is_empty().then(|| self.empty_text(cx));
    let grid = Self::photo_actions(grid, cx).relative().children(empty.map(|text| {
      div()
        .absolute()
        .top_0()
        .px_3()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text)
    }));
    let viewer = if self.viewing { self.viewer(cx) } else { None };
    div()
      .on_action(cx.listener(|this, _: &ToggleSearch, window, cx| {
        this.viewing = false;
        if this.view == View::Search && this.input.focus_handle(cx).is_focused(window) {
          window.focus(&this.grid, cx);
        } else {
          if this.view != View::Search {
            this.show(View::Search, cx);
          }
          this.input.update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
      }))
      .on_action(cx.listener(|this, &AddSelectsTo(index): &AddSelectsTo, _, cx| {
        this.library.update(cx, |library, cx| {
          library.edit_collections(cx, |collections| collections.move_selects(index))
        });
        this.show(View::Gallery(index), cx);
      }))
      .on_action(cx.listener(|this, _: &FocusGrid, window, cx| window.focus(&this.grid, cx)))
      .relative()
      .size_full()
      .flex()
      .bg(cx.theme().background)
      .text_color(cx.theme().foreground)
      .child(self.sidebar(cx))
      .child(
        div()
          .flex_1()
          .min_w_0()
          .flex()
          .flex_col()
          .child(self.header(cx))
          .child(grid)
          .child(
            div()
              .flex_none()
              .flex()
              .items_center()
              .justify_between()
              .gap_4()
              .px_3()
              .py_2()
              .text_xs()
              .text_color(cx.theme().muted_foreground)
              .child(
                div()
                  .min_w_0()
                  .truncate()
                  .child(format!("{exporting}{folders}. {status}")),
              )
              .child(
                div()
                  .flex_none()
                  .flex()
                  .items_center()
                  .gap_4()
                  .child("⌘F search ↔ photos   B select   Space view")
                  .child(div().w(px(120.0)).child(Slider::new(&self.row_height))),
              ),
          ),
      )
      .children(viewer)
  }
}

#[cfg(test)]
mod tests {
  // GPUI's glob import would otherwise replace the `test` that its own macro expands to.
  use core::prelude::v1::test;
  use std::sync::mpsc;

  use super::*;

  /// A window on a library whose search found five photos, with the grid focused.
  fn open(
    cx: &mut ::gpui::TestAppContext,
  ) -> (Entity<SearchWindow>, tempfile::TempDir, &mut ::gpui::VisualTestContext) {
    let directory = tempfile::tempdir().unwrap();
    cx.update(|cx| {
      gpui_kit::init(cx);
      cx.bind_keys(key_bindings());
    });
    let (searches, _) = mpsc::channel();
    std::fs::write(directory.path().join("folders.json"), r#"["/photos", "/other"]"#).unwrap();
    let (updates, _) = futures::channel::mpsc::unbounded();
    let mut library = Library::load(directory.path(), searches, updates).unwrap();
    library.results = (1..=5).map(|n| format!("/photos/{n}.jpg")).collect();
    let library = cx.new(|_| library);
    let (window, cx) = cx.add_window_view(|window, cx| SearchWindow::new(library, window, cx));
    window.update_in(cx, |this, window, cx| window.focus(&this.grid, cx));
    cx.run_until_parked();
    (window, directory, cx)
  }

  #[::gpui::test]
  fn moving_in_the_viewer_moves_the_selection(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    cx.simulate_keystrokes("space right right left");
    window.read_with(cx, |window, cx| {
      assert!(window.viewing);
      assert_eq!(window.selected_photo(cx).unwrap(), "/photos/2.jpg");
    });
    cx.simulate_keystrokes("space right");
    window.read_with(cx, |window, cx| {
      assert!(!window.viewing);
      assert_eq!(window.selected_photo(cx).unwrap(), "/photos/3.jpg");
    });
    // Past either end, it stays.
    cx.simulate_keystrokes("right right right right");
    window.read_with(cx, |window, _| assert_eq!(window.selected, 4));
  }

  #[::gpui::test]
  fn picks_photos_and_saves_them_as_a_gallery(cx: &mut ::gpui::TestAppContext) {
    let (window, directory, cx) = open(cx);
    // Two from the grid, one of them taken back, and one from the viewer.
    cx.simulate_keystrokes("b right b b right space b escape");
    window.update_in(cx, |this, window, cx| {
      assert_eq!(
        this.library.read(cx).collections.selects,
        ["/photos/1.jpg", "/photos/3.jpg"]
      );
      this.show(View::Selects, cx);
      this.name_gallery(window, cx);
    });
    cx.simulate_input("Taxis");
    cx.simulate_keystrokes("enter");
    window.read_with(cx, |window, cx| {
      assert_eq!(window.view, View::Gallery(0));
      assert_eq!(window.photos(cx), ["/photos/1.jpg", "/photos/3.jpg"]);
    });
    let saved: crate::collections::Collections =
      crate::store::load(&directory.path().join("collections.json")).unwrap();
    assert_eq!(saved.galleries[0].name, "Taxis");
    assert!(saved.selects.is_empty());
  }

  #[::gpui::test]
  fn taking_the_last_photo_out_of_selects_closes_the_viewer(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    cx.simulate_keystrokes("b right b");
    window.update(cx, |window, cx| window.show(View::Selects, cx));
    cx.simulate_keystrokes("right space b");
    window.read_with(cx, |window, cx| {
      assert!(window.viewing);
      assert_eq!(window.selected_photo(cx).unwrap(), "/photos/1.jpg");
    });
    cx.simulate_keystrokes("b");
    window.read_with(cx, |window, _| assert!(!window.viewing));
  }

  #[::gpui::test]
  fn copies_the_selected_photos_path(cx: &mut ::gpui::TestAppContext) {
    let (_window, _directory, cx) = open(cx);
    cx.simulate_keystrokes("right cmd-c");
    assert_eq!(
      cx.read_from_clipboard().and_then(|item| item.text()).as_deref(),
      Some("/photos/2.jpg")
    );
  }

  #[::gpui::test]
  fn typing_letters_that_are_shortcuts_only_searches(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    cx.simulate_keystrokes("cmd-f");
    cx.simulate_input("b b");
    window.read_with(cx, |window, cx| {
      assert_eq!(window.library.read(cx).query, "b b");
      assert!(window.library.read(cx).collections.selects.is_empty() && !window.viewing);
    });
  }

  #[::gpui::test]
  fn command_f_goes_to_the_search_field_and_back(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    cx.simulate_keystrokes("cmd-f");
    window.update_in(cx, |this, window, cx| {
      assert!(this.input.focus_handle(cx).is_focused(window))
    });
    cx.simulate_keystrokes("cmd-f right b");
    window.update_in(cx, |this, window, cx| {
      assert!(this.grid.is_focused(window));
      assert_eq!(this.library.read(cx).collections.selects, ["/photos/2.jpg"]);
    });
  }

  #[::gpui::test]
  fn clicking_a_circle_picks_the_photo_without_scrolling(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    window.update(cx, |this, cx| {
      this.library.update(cx, |library, _| {
        library.results = (0..400).map(|n| format!("/photos/{n}.jpg")).collect()
      });
      cx.notify();
    });
    cx.run_until_parked();
    // Scrolled away from the selected photo, the first.
    let index = window.update(cx, |this, cx| {
      this.scroll.scroll_to_item(20, ScrollStrategy::Top);
      cx.notify();
      this.layout.rows[20].start
    });
    cx.run_until_parked();
    let offset = |window: &SearchWindow| window.scroll.0.borrow().base_handle.offset();
    let before = window.read_with(cx, |window, _| offset(window));
    assert!(before.y < px(-1000.0));
    // In the top right corner of the first tile showing. It only appears under the pointer.
    let circle = window.read_with(cx, |this, _| {
      let origin = this.scroll.0.borrow().base_handle.bounds().origin;
      origin + point(px(GAP + this.layout.width(index) - 20.0), px(20.0))
    });
    cx.simulate_mouse_move(circle, None, Modifiers::default());
    cx.simulate_click(circle, Modifiers::default());
    cx.run_until_parked();
    window.read_with(cx, |window, cx| {
      assert_eq!(
        window.library.read(cx).collections.selects,
        [format!("/photos/{index}.jpg")]
      );
      assert_eq!(window.selected, index);
      assert_eq!(offset(window), before);
    });
  }

  /// The middle of a line of the sidebar: Search, Selects, the "Folders" heading, and so on, counting from 0.
  fn sidebar_line(line: usize) -> Point<Pixels> {
    point(px(120.0), px(TOP + 14.0 + 28.0 * line as f32))
  }

  fn first_photo(window: &Entity<SearchWindow>, cx: &mut ::gpui::VisualTestContext) -> Point<Pixels> {
    window.read_with(cx, |this, _| {
      this.scroll.0.borrow().base_handle.bounds().origin + point(px(60.0), px(60.0))
    })
  }

  fn drag(from: Point<Pixels>, to: Point<Pixels>, cx: &mut ::gpui::VisualTestContext) {
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    for position in [from + point(px(10.0), px(0.0)), to, to + point(px(1.0), px(0.0))] {
      cx.simulate_mouse_move(position, Some(MouseButton::Left), Modifiers::default());
    }
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
  }

  #[::gpui::test]
  fn a_folder_shows_only_its_results_and_gives_way_when_it_has_none(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    window.update_in(cx, |this, window, cx| {
      this.library.update(cx, |library, cx| {
        library.results = ["/photos/a/1.jpg", "/photos/b/2.jpg", "/photos/a/c/3.jpg"]
          .map(String::from)
          .to_vec();
        cx.notify();
      });
      this.show_folder(Some("/photos/a".into()), window, cx);
      assert_eq!(this.photos(cx), ["/photos/a/1.jpg", "/photos/a/c/3.jpg"]);
    });
    cx.simulate_keystrokes("right b");
    window.update(cx, |this, cx| {
      assert_eq!(this.library.read(cx).collections.selects, ["/photos/a/c/3.jpg"]);
      this.library.update(cx, |library, cx| {
        library.results.retain(|photo| photo.contains("/b/"));
        cx.notify();
      });
    });
    cx.run_until_parked();
    window.read_with(cx, |this, cx| {
      assert_eq!(this.shown_folder(cx).as_deref(), Some("/photos"))
    });
    // Once there are results in it again, it's back.
    window.update(cx, |this, cx| {
      this
        .library
        .update(cx, |library, _| library.results.push("/photos/a/1.jpg".into()));
      assert_eq!(this.photos(cx), ["/photos/a/1.jpg"]);
    });
  }

  #[::gpui::test]
  fn dragging_a_photo_adds_it_to_selects_and_galleries(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    let photo = first_photo(&window, cx);
    let selects = sidebar_line(1);
    // Twice, because dropping a photo that's there already shouldn't take it out.
    drag(photo, selects, cx);
    drag(photo, selects, cx);
    let collections =
      |cx: &mut ::gpui::VisualTestContext| window.read_with(cx, |this, cx| this.library.read(cx).collections.clone());
    assert_eq!(collections(cx).selects, ["/photos/1.jpg"]);
    window.update(cx, |this, cx| {
      this.library.update(cx, |library, cx| {
        library.edit_collections(cx, |collections| collections.save_selects("Taxis"))
      });
      this.select(1, cx);
      this.library.update(cx, |library, _| library.results.rotate_left(1));
    });
    cx.run_until_parked();
    // The gallery is the last line; the exact place depends on the headings, so try down the sidebar.
    for line in 3..12 {
      let place = sidebar_line(line);
      drag(photo, place, cx);
    }
    assert_eq!(collections(cx).galleries[0].photos, ["/photos/1.jpg", "/photos/2.jpg"]);
    assert!(collections(cx).selects.is_empty());
  }

  #[::gpui::test]
  fn adds_selects_to_a_gallery_there_is(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    cx.simulate_keystrokes("b");
    window.update(cx, |this, cx| {
      this.library.update(cx, |library, cx| {
        library.edit_collections(cx, |collections| collections.save_selects("Taxis"))
      });
    });
    cx.simulate_keystrokes("right b");
    cx.dispatch_action(AddSelectsTo(0));
    window.read_with(cx, |this, cx| {
      assert_eq!(this.view, View::Gallery(0));
      assert_eq!(this.photos(cx), ["/photos/1.jpg", "/photos/2.jpg"]);
    });
  }

  #[::gpui::test]
  fn command_f_comes_back_to_the_search_from_a_gallery(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    window.update(cx, |this, cx| this.show(View::Selects, cx));
    cx.simulate_keystrokes("cmd-f");
    window.update_in(cx, |this, window, cx| {
      assert_eq!(this.view, View::Search);
      assert!(this.input.focus_handle(cx).is_focused(window));
    });
  }

  #[::gpui::test]
  fn resizing_photos_keeps_the_top_row_in_place(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    window.update(cx, |this, cx| {
      this.library.update(cx, |library, _| {
        library.results = (0..400).map(|n| format!("/photos/{n}.jpg")).collect()
      });
      cx.notify();
    });
    cx.run_until_parked();
    window.update(cx, |this, cx| {
      this.scroll.scroll_to_item(20, ScrollStrategy::Top);
      cx.notify();
    });
    cx.run_until_parked();
    window.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let top = window.read_with(cx, |this, _| this.layout.rows[20].start);
    for height in [155.0, 200.0, 300.0, 240.0, 90.0, 150.0] {
      window.update(cx, |this, cx| {
        this
          .library
          .update(cx, |library, cx| library.set_row_height(height, cx))
      });
      cx.run_until_parked();
      window.read_with(cx, |this, _| {
        let scrolled = -f32::from(this.scroll.0.borrow().base_handle.offset().y);
        let row = ((scrolled + 1.0) / SearchWindow::row_space(height)) as usize;
        assert!(
          this.layout.rows[row].contains(&top),
          "at {height}, {top} isn't in {:?}",
          this.layout.rows[row]
        );
      });
    }
  }

  #[::gpui::test]
  fn the_selection_stays_on_its_photo_until_another_search(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    cx.simulate_keystrokes("right space");
    let mut find = |photos: &[&str], query: &str| {
      window.update(cx, |this, cx| {
        this.library.update(cx, |library, cx| {
          library.results = photos.iter().map(|photo| photo.to_string()).collect();
          library.results_query = query.into();
          cx.notify();
        });
      });
      cx.run_until_parked();
      window.update_in(cx, |this, window, cx| {
        (this.selected_photo(cx), this.viewing, this.grid.is_focused(window))
      })
    };
    let again = find(&["/photos/9.jpg", "/photos/1.jpg", "/photos/2.jpg"], "");
    assert_eq!(again, (Some("/photos/2.jpg".into()), true, false));
    let other = find(&["/photos/7.jpg", "/photos/2.jpg"], "a dog");
    assert_eq!(other, (Some("/photos/7.jpg".into()), true, false));
    // With nothing left to view, the viewer closes and the keys still work.
    assert_eq!(find(&[], "a dog"), (None, false, true));
  }

  #[::gpui::test]
  fn photos_stay_in_place_when_their_shapes_are_read(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    window.update(cx, |this, cx| {
      this.library.update(cx, |library, _| {
        library.results = (0..400).map(|n| format!("/photos/{n}.jpg")).collect()
      });
      cx.notify();
    });
    cx.run_until_parked();
    window.update(cx, |this, cx| {
      this.scroll.scroll_to_item(20, ScrollStrategy::Top);
      cx.notify();
    });
    cx.run_until_parked();
    window.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    let top = window.read_with(cx, |this, _| this.layout.rows[20].start);
    window.update(cx, |this, cx| {
      this.library.update(cx, |library, cx| {
        let portraits = (0..400).map(|n| (format!("/photos/{n}.jpg"), 0.7)).collect();
        library.apply(crate::library::Update::Aspects(portraits), cx);
      });
    });
    cx.run_until_parked();
    window.read_with(cx, |this, cx| {
      let height = this.library.read(cx).settings().row_height;
      let scrolled = -f32::from(this.scroll.0.borrow().base_handle.offset().y);
      let row = ((scrolled + 1.0) / SearchWindow::row_space(height)) as usize;
      assert!(row < 20 && this.layout.rows[row].contains(&top));
    });
  }

  #[::gpui::test]
  fn escape_and_deleting_a_gallery_leave_the_keys_working(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    cx.simulate_keystrokes("b");
    window.update_in(cx, |this, window, cx| {
      this.show(View::Selects, cx);
      this.name_gallery(window, cx);
    });
    cx.simulate_keystrokes("escape");
    window.update_in(cx, |this, window, cx| {
      assert!(this.naming.is_none() && this.grid.is_focused(window));
      this.library.update(cx, |library, cx| {
        library.edit_collections(cx, |collections| {
          collections.save_selects("Taxis");
          collections.toggle_select("/photos/2.jpg");
        });
      });
      this.name_gallery(window, cx);
      this.delete_gallery(0, window, cx);
    });
    cx.simulate_prompt_answer("Delete");
    cx.run_until_parked();
    window.update_in(cx, |this, window, cx| {
      assert!(this.library.read(cx).collections.galleries.is_empty());
      assert!(this.grid.is_focused(window));
    });
  }

  #[::gpui::test]
  fn double_clicking_the_top_of_the_viewer_leaves_it_open(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    cx.simulate_keystrokes("space");
    let position = point(px(400.0), px(20.0));
    for click_count in [1, 2] {
      let (button, modifiers) = (MouseButton::Left, Modifiers::default());
      cx.simulate_event(MouseDownEvent {
        position,
        modifiers,
        button,
        click_count,
        first_mouse: false,
      });
      cx.simulate_event(MouseUpEvent {
        position,
        modifiers,
        button,
        click_count,
      });
    }
    window.read_with(cx, |this, _| assert!(this.viewing && !this.moving_window));
  }
}
