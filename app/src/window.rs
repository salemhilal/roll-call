//! The window: a sidebar of collections, the grid of photos, and the viewer over it.

use std::ops::Range;
use std::path::PathBuf;

use gpui_kit::component::ActiveTheme;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::native_menu::NativeMenu;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::library::Library;
use crate::native;

const SIDEBAR: f32 = 180.0;
/// Photos are at least this wide, and grow to fill the row.
const TILE: f32 = 190.0;
const GAP: f32 = 8.0;
const LABEL: f32 = 22.0;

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
  /// The grid and the viewer share it, so moving in one moves the other.
  selected: usize,
  columns: usize,
  scroll: UniformListScrollHandle,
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
      columns: 1,
      scroll: UniformListScrollHandle::new(),
    }
  }

  fn photos<'a>(&self, cx: &'a App) -> &'a [String] {
    let library = self.library.read(cx);
    match self.view {
      View::Search => &library.results,
      View::Selects => &library.collections.selects,
      View::Gallery(index) => library
        .collections
        .galleries
        .get(index)
        .map_or(&[], |gallery| &gallery.photos),
    }
  }

  fn selected_photo(&self, cx: &App) -> Option<String> {
    self.photos(cx).get(self.selected).cloned()
  }

  fn show(&mut self, view: View, cx: &mut Context<Self>) {
    self.view = view;
    self.naming = None;
    self.select(0, cx);
  }

  fn select(&mut self, index: usize, cx: &mut Context<Self>) {
    self.selected = index.min(self.photos(cx).len().saturating_sub(1));
    self
      .scroll
      .scroll_to_item(self.selected / self.columns, ScrollStrategy::Nearest);
    cx.notify();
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
    cx.spawn(async move |this, cx| {
      if answer.await != Ok(0) {
        return;
      }
      let _ = this.update(cx, |this, cx| {
        this.library.update(cx, |library, cx| {
          library.edit_collections(cx, |collections| {
            collections.galleries.retain(|other| *other != gallery)
          });
        });
        this.show(View::Search, cx);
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
        if let Some(above) = this.selected.checked_sub(this.columns) {
          this.select(above, cx);
        }
      }))
      .on_action(cx.listener(|this, _: &SelectDown, _, cx| this.select(this.selected + this.columns, cx)))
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

  fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
    let collections = &self.library.read(cx).collections;
    let mut rows = vec![
      (View::Search, "Search".to_string(), None),
      (View::Selects, "Selects".to_string(), Some(collections.selects.len())),
    ];
    let galleries = collections.galleries.iter().enumerate();
    rows.extend(galleries.map(|(i, gallery)| (View::Gallery(i), gallery.name.clone(), Some(gallery.photos.len()))));
    let rows: Vec<_> = rows
      .into_iter()
      .enumerate()
      .map(|(row, (view, name, count))| {
        div()
          .id(("collection", row))
          .flex()
          .justify_between()
          .gap_2()
          .px_2()
          .py_1()
          .rounded_md()
          .when(view == self.view, |row| row.bg(cx.theme().accent))
          .hover(|row| row.bg(cx.theme().accent))
          .child(div().min_w_0().truncate().child(name))
          .children(count.map(|count| div().text_color(cx.theme().muted_foreground).child(count.to_string())))
          .on_click(cx.listener(move |this, _, window, cx| {
            this.show(view, cx);
            window.focus(&this.grid, cx);
          }))
          .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, _, window, cx| {
              if let View::Gallery(index) = view {
                this.delete_gallery(index, window, cx);
              }
            }),
          )
      })
      .collect();
    let mut sidebar = div()
      .id("sidebar")
      .w(px(SIDEBAR))
      .flex_none()
      .h_full()
      .overflow_y_scroll()
      .p_2()
      .text_sm();
    sidebar = sidebar
      .bg(cx.theme().sidebar)
      .border_r_1()
      .border_color(cx.theme().border);
    let heading = div()
      .px_2()
      .pt_4()
      .pb_1()
      .text_xs()
      .text_color(cx.theme().muted_foreground)
      .child("Galleries");
    let mut rows = rows.into_iter();
    let fixed: Vec<_> = rows.by_ref().take(2).collect();
    let galleries: Vec<_> = rows.collect();
    sidebar.children(fixed).when(!galleries.is_empty(), |sidebar| {
      sidebar.child(heading).children(galleries)
    })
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

  /// What Selects offers above its photos.
  fn selects_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
    let bar = div().flex().items_center().gap_2().px_3().pb_3();
    match &self.naming {
      Some(input) => bar.child(div().w(px(260.0)).child(Input::new(input))).child(
        div()
          .text_xs()
          .text_color(cx.theme().muted_foreground)
          .child("Return saves and empties Selects"),
      ),
      None if self.library.read(cx).collections.selects.is_empty() => bar
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child("Press B on a photo, or click its circle, to pick it. Picks collect here."),
      None => bar.child(
        Self::button("save", "Save as gallery…", cx)
          .on_click(cx.listener(|this, _, window, cx| this.name_gallery(window, cx))),
      ),
    }
  }

  fn rows(&mut self, rows: Range<usize>, tile: f32, cx: &mut Context<Self>) -> Vec<Div> {
    let columns = self.columns;
    rows
      .map(|row| {
        let photos: Vec<(usize, String)> = self
          .photos(cx)
          .iter()
          .cloned()
          .enumerate()
          .skip(row * columns)
          .take(columns)
          .collect();
        div().flex().gap(px(GAP)).px(px(GAP)).pb(px(GAP)).children(
          photos
            .into_iter()
            .map(|(index, photo)| self.tile(index, photo, tile, cx)),
        )
      })
      .collect()
  }

  fn tile(&self, index: usize, photo: String, width: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
    let image = self.library.update(cx, |library, cx| {
      library.thumbs.get(&photo, |library| &mut library.thumbs, cx)
    });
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
          circle.bg(rgb(0x2f7cf6)).child("✓")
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
      .w(px(width))
      .p_1()
      .rounded_md()
      .when(index == self.selected, |tile| tile.bg(cx.theme().accent))
      .child(
        div()
          .relative()
          .w_full()
          .h(px(width * 0.75))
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
    let photo = photos.get(self.selected)?.clone();
    let near = [self.selected.checked_add(1), self.selected.checked_sub(1)];
    let near: Vec<String> = near
      .into_iter()
      .flatten()
      .filter_map(|index| photos.get(index).cloned())
      .collect();
    // Until the photo has been read, its thumbnail stands in. Never another photo.
    let image = self.library.update(cx, |library, cx| {
      let full = library.full.get(&photo, |library| &mut library.full, cx);
      for photo in near {
        library.full.get(&photo, |library| &mut library.full, cx);
      }
      full.or_else(|| library.thumbs.get(&photo, |library| &mut library.thumbs, cx))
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
    let count = self.photos(cx).len();
    // Photos may have left the view, such as when a new search finds fewer.
    self.selected = self.selected.min(count.saturating_sub(1));
    let width = f32::from(window.viewport_size().width) - SIDEBAR - GAP;
    self.columns = ((width / (TILE + GAP)) as usize).max(1);
    let tile = width / self.columns as f32 - GAP;

    let library = self.library.read(cx);
    let status = library
      .engine_status
      .clone()
      .unwrap_or_else(|| library.index_status.clone());
    let folders = match library.folders.len() {
      1 => "1 folder".to_string(),
      count => format!("{count} folders"),
    };
    let grid = div().id("grid").track_focus(&self.grid).flex_1().min_h_0().child(
      uniform_list(
        "photos",
        count.div_ceil(self.columns),
        cx.processor(move |this, rows, _, cx| this.rows(rows, tile, cx)),
      )
      .track_scroll(&self.scroll)
      .size_full(),
    );
    let grid = Self::photo_actions(grid, cx);
    let viewer = if self.viewing { self.viewer(cx) } else { None };
    div()
      .on_action(cx.listener(|this, _: &ToggleSearch, window, cx| {
        this.viewing = false;
        if this.input.focus_handle(cx).is_focused(window) {
          window.focus(&this.grid, cx);
        } else {
          this.input.update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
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
          .child(
            div()
              .flex()
              .items_center()
              .gap_2()
              .p_3()
              .child(div().flex_1().child(Input::new(&self.input)))
              .child(
                Self::button("add", "Add folder…", cx).on_click(cx.listener(|this, _, _, cx| this.add_folder(cx))),
              ),
          )
          .when(self.view == View::Selects, |main| main.child(self.selects_bar(cx)))
          .child(grid)
          .child(
            div()
              .flex()
              .justify_between()
              .gap_4()
              .px_3()
              .py_2()
              .text_xs()
              .text_color(cx.theme().muted_foreground)
              .child(div().min_w_0().truncate().child(format!("{folders}. {status}")))
              .child(div().flex_none().child("⌘F search ↔ photos   B select   Space view")),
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
    let saved = crate::collections::Collections::load(&directory.path().join("collections.json")).unwrap();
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
      20 * this.columns
    });
    cx.run_until_parked();
    let offset = |window: &SearchWindow| window.scroll.0.borrow().base_handle.offset();
    let before = window.read_with(cx, |window, _| offset(window));
    assert!(before.y < px(-1000.0));
    // In the top right corner of the first tile showing. It only appears under the pointer.
    let circle = window.update_in(cx, |this, window, _| {
      let width = f32::from(window.viewport_size().width) - SIDEBAR - GAP;
      let origin = this.scroll.0.borrow().base_handle.bounds().origin;
      origin + point(px(width / this.columns as f32 - 20.0), px(20.0))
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
}
