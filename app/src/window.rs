//! The window: a sidebar of folders and collections, the grid of photos, and the viewer over it.

mod dialog;
mod export;
mod grid;
mod grouping;
mod people;
mod settings;

use std::cell::Cell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use futures::StreamExt;
use futures::channel::mpsc::UnboundedReceiver;
use gpui_kit::component::Sizable;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::native_menu::NativeMenu;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use tempfile::TempDir;

use self::grid::{Dragged, Grid};
use self::grouping::Grouping;
use crate::catalog::is_catalog;
use crate::collections::{GalleryId, Named};
use crate::drop_hint::DropHint;
use crate::engine::Query;
use crate::faces::FaceId;
use crate::folders::Place;
use crate::group::Layer;
use crate::ignored::is_pattern;
use crate::layout::Layout;
use crate::library::{ExportStatus, Library, ROW_HEIGHTS, Settings, Update};
use crate::numbers::DropNumber;
use crate::order::Order;
use crate::paths::{Move, Photo, PhotoPath, SourcePath};
use crate::photos_library::{self, is_library};
use crate::promises::Promised;
use crate::style::{self, AMBER, BACK, BLUE, BLUE_BACK, DIM, EDGE, HOVER, INK, LINE, PANEL, TEXT, button, check, key};
use crate::turns::Turns;
use crate::{folders, native, thumbs, upkeep};

const SIDEBAR: f32 = 232.0;
/// The top of the window, where the title bar would be: the close, minimize and zoom buttons are here, and dragging it
/// moves the window.
const TOP: f32 = 38.0;
pub const TRAFFIC_LIGHTS: Point<Pixels> = Point {
  x: px(12.0),
  y: px(12.0),
};
const NOT_A_CATALOG: &str = "That's neither a Lightroom Classic catalog (.lrcat) nor an Apple Photos library";
/// The size control's width.
const SLIDER: f32 = 84.0;

actions!(
  photos,
  [
    ToggleSearch,
    FocusGrid,
    SelectLeft,
    SelectRight,
    SelectUp,
    SelectDown,
    ExtendLeft,
    ExtendRight,
    ExtendUp,
    ExtendDown,
    SelectAll,
    ToggleViewer,
    CloseViewer,
    TurnLeft,
    TurnRight,
    ToggleBlackAndWhite,
    AddFolder,
    AddCatalog,
    AddPhotosLibrary,
    NewGallery,
    ToggleSelect,
    ToggleStack,
    RemoveFromGallery,
    NotThisPerson,
    Copy,
    CopyPath,
    ShowInFinder,
    ShowIgnored,
  ]
);

/// Moves Selects into the gallery.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = photos, no_json)]
struct AddSelectsTo(GalleryId);

#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = photos, no_json)]
struct SearchLikeGallery(GalleryId);

#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = photos, no_json)]
struct ExportGallery(GalleryId);

#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = photos, no_json)]
struct DeleteGallery(GalleryId);

/// Asks where this missing folder or catalog is now.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = photos, no_json)]
struct LocateSource(SourcePath);

#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = photos, no_json)]
struct RemoveSource(SourcePath);

#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = photos, no_json)]
struct OpenFolder(String);

/// Neither indexes nor searches the folder with this path.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = photos, no_json)]
struct IgnoreFolder(String);

#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = photos, no_json)]
struct SetOrder(Order);

/// Sets how alike the photos of a group are, for the layer at this index.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = photos, no_json)]
struct SetLayer(usize, Layer);

/// Sets how many photos searches find.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = photos, no_json)]
struct SetResults(usize);

/// The numbers offered for that. Any other can be set in settings.json.
const RESULTS: [usize; 8] = [50, 100, 250, 500, 1000, 2500, 5000, 10_000];

/// The keys for photos, which the grid and the viewer share.
pub fn key_bindings() -> Vec<KeyBinding> {
  let photos = Some("Photos");
  vec![
    KeyBinding::new("cmd-f", ToggleSearch, None),
    KeyBinding::new("left", SelectLeft, photos),
    KeyBinding::new("right", SelectRight, photos),
    KeyBinding::new("up", SelectUp, photos),
    KeyBinding::new("down", SelectDown, photos),
    KeyBinding::new("shift-left", ExtendLeft, photos),
    KeyBinding::new("shift-right", ExtendRight, photos),
    KeyBinding::new("shift-up", ExtendUp, photos),
    KeyBinding::new("shift-down", ExtendDown, photos),
    KeyBinding::new("cmd-a", SelectAll, photos),
    KeyBinding::new("space", ToggleViewer, photos),
    KeyBinding::new("escape", CloseViewer, photos),
    KeyBinding::new("cmd-[", TurnLeft, photos),
    KeyBinding::new("cmd-]", TurnRight, photos),
    // As in Lightroom.
    KeyBinding::new("v", ToggleBlackAndWhite, photos),
    // As Lightroom's Quick Collection.
    KeyBinding::new("b", ToggleSelect, photos),
    // As Lightroom's stacks.
    KeyBinding::new("s", ToggleStack, photos),
    KeyBinding::new("cmd-c", Copy, photos),
    // As in Finder.
    KeyBinding::new("alt-cmd-c", CopyPath, photos),
    KeyBinding::new("cmd-r", ShowInFinder, photos),
  ]
}

/// Which photos the grid shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum View {
  Search,
  Selects,
  Gallery(GalleryId),
  /// No photos, but everyone who's in them.
  People,
  /// Whoever has this face.
  Person(FaceId),
}

pub struct SearchWindow {
  library: Entity<Library>,
  input: Entity<InputState>,
  /// The field for a gallery's name, while saving Selects.
  naming: Option<Entity<InputState>>,
  /// The same for a person's name.
  naming_person: Option<people::Naming>,
  people_scroll: ScrollHandle,
  /// What the export dialog is about, while it's open.
  exporting: Option<Named>,
  settings_open: bool,
  /// What's ignored, while the settings are open.
  ignored_fields: Vec<settings::IgnoredField>,
  ignored_scroll: ScrollHandle,
  /// Whether it asks about an export right now.
  asks_to_quit: bool,
  dialog_focus: FocusHandle,
  photos_focus: FocusHandle,
  viewer: FocusHandle,
  viewing: bool,
  /// Whether the viewer shows photos without their colors, until it's closed.
  black_and_white: bool,
  /// The photo that the viewer shows of the current tile's stack, and which of them it is, while it's in there.
  inside: Option<(PhotoPath, usize)>,
  view: View,
  /// The search view shows only results in this folder, if there is one. See `shown_folder`.
  folder: Option<Place>,
  collapsed: HashSet<Place>,
  sidebar_scroll: ScrollHandle,
  /// Someone chose other photos, and the sidebar should show where they are.
  locate: bool,
  /// The current photo. The grid and the viewer share it, so moving in one moves the other.
  selected: usize,
  grid: Grid,
  /// Where the size control is, and whether it's being dragged.
  slider: Rc<Cell<Bounds<Pixels>>>,
  sliding: bool,
  /// The mouse went down where dragging moves the window.
  moving_window: bool,
  grouping: Grouping,
  /// Photos that are being dragged over the window from another app.
  dropping: Vec<PhotoPath>,
  /// How many are that the other app only promises to write.
  promised: usize,
  /// The last drop of those.
  awaited: DropNumber,
  /// Over the window while there are any. Tests' windows don't have one.
  pub drop_hint: Option<DropHint>,
}

impl SearchWindow {
  pub fn new(library: Entity<Library>, window: &mut Window, cx: &mut Context<Self>) -> Self {
    let query = library.read(cx).query.clone();
    let input = cx.new(|cx| {
      InputState::new(window, cx)
        .placeholder("describe a photo")
        .default_value(query.text)
    });
    cx.subscribe_in(
      &input,
      window,
      |this, input, event: &InputEvent, window, cx| match event {
        InputEvent::Change => {
          let text = input.read(cx).value().to_string();
          this.show(View::Search, cx);
          this.library.update(cx, |library, cx| {
            let like = library.query.like.clone();
            library.search(Query { text, like }, cx);
          });
        }
        InputEvent::PressEnter { .. } => window.focus(&this.photos_focus, cx),
        _ => {}
      },
    )
    .detach();
    cx.observe(&library, |_, _, cx| cx.notify()).detach();
    input.update(cx, |input, cx| input.focus(window, cx));
    let this = cx.weak_entity();
    // Closing it quits the app.
    window.on_window_should_close(cx, move |window, cx| {
      this.update(cx, |this, cx| this.may_quit(window, cx)).unwrap_or(true)
    });
    SearchWindow {
      library,
      input,
      naming: None,
      naming_person: None,
      people_scroll: ScrollHandle::new(),
      exporting: None,
      settings_open: false,
      ignored_fields: Vec::new(),
      ignored_scroll: ScrollHandle::new(),
      asks_to_quit: false,
      dialog_focus: cx.focus_handle(),
      photos_focus: cx.focus_handle(),
      viewer: cx.focus_handle(),
      viewing: false,
      black_and_white: false,
      inside: None,
      view: View::Search,
      selected: 0,
      folder: None,
      collapsed: HashSet::new(),
      sidebar_scroll: ScrollHandle::new(),
      locate: false,
      grid: Grid::default(),
      slider: Rc::default(),
      sliding: false,
      moving_window: false,
      grouping: Grouping::default(),
      dropping: Vec::new(),
      promised: 0,
      awaited: DropNumber::default(),
      drop_hint: None,
    }
  }

  /// The folder chosen or, while that has no results, the nearest around it in the tree. The choice is kept, for when
  /// a later search finds something there.
  fn shown_folder(&self, cx: &App) -> Option<Place> {
    let library = self.library.read(cx);
    folders::nearest_shown(self.folder.as_ref()?, &library.sources, library.results())
  }

  /// The photos in the grid. Those under others in closed stacks aren't.
  fn photos<'a>(&self, cx: &'a App) -> Vec<&'a PhotoPath> {
    self.tiles(cx).into_iter().map(|tile| tile.photo).collect()
  }

  fn selected_photo(&self, cx: &App) -> Option<PhotoPath> {
    self.photos(cx).get(self.selected).map(|photo| (*photo).clone())
  }

  fn show(&mut self, view: View, cx: &mut Context<Self>) {
    self.view = view;
    self.naming = None;
    self.naming_person = None;
    self.select(0, cx);
    // What was clicked in the sidebar stays where it is.
    self.locate = false;
  }

  /// Shows the results in one folder, or in all of them.
  fn show_folder(&mut self, folder: Option<Place>, window: &mut Window, cx: &mut Context<Self>) {
    self.folder = folder;
    self.show(View::Search, cx);
    window.focus(&self.photos_focus, cx);
  }

  fn open_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    if self.selected_photo(cx).is_some() {
      self.inside = None;
      self.viewing = true;
      window.focus(&self.viewer, cx);
      cx.notify();
    }
  }

  fn close_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    self.leave_stack(cx);
    self.viewing = false;
    self.black_and_white = false;
    window.focus(&self.photos_focus, cx);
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

  /// Adds the photos to Selects or, if they're all there, takes them out.
  fn pick(&mut self, photos: &[PhotoPath], window: &mut Window, cx: &mut Context<Self>) {
    if photos.is_empty() {
      return;
    }
    self.library.update(cx, |library, cx| {
      library.edit_collections(cx, |collections| collections.toggle_selects(photos))
    });
    self.photos_removed(window, cx);
  }

  fn remove_from_gallery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    let View::Gallery(id) = self.view else { return };
    let photos: HashSet<PhotoPath> = self.targets(cx).into_iter().collect();
    self.library.update(cx, |library, cx| {
      library.edit_collections(cx, |collections| {
        if let Some(gallery) = collections.gallery_mut(id) {
          gallery.photos.retain(|photo| !photos.contains(photo));
        }
      });
    });
    self.photos_removed(window, cx);
  }

  /// Asks for a name to save Selects under.
  fn name_gallery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    let input = cx.new(|cx| InputState::new(window, cx).placeholder("gallery name"));
    cx.subscribe_in(&input, window, |this, input, event: &InputEvent, window, cx| {
      if let InputEvent::PressEnter { .. } = event {
        this.save_gallery(&input.read(cx).value(), window, cx);
      }
    })
    .detach();
    input.update(cx, |input, cx| input.focus(window, cx));
    self.naming = Some(input);
    cx.notify();
  }

  /// Moves Selects into the gallery with this name, and shows it.
  fn save_gallery(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
    let saved = self.library.update(cx, |library, cx| {
      library.edit_collections(cx, |collections| collections.save_selects(name))
    });
    if let Some(id) = saved {
      self.show(View::Gallery(id), cx);
      window.focus(&self.photos_focus, cx);
    }
  }

  /// Searches for photos like the gallery's.
  fn search_like_gallery(&mut self, id: GalleryId, window: &mut Window, cx: &mut Context<Self>) {
    let gallery = self.library.read(cx).collections.gallery(id);
    if let Some(gallery) = gallery.filter(|gallery| !gallery.photos.is_empty()) {
      self.search_like(Some(gallery.to_named()), window, cx);
      window.focus(&self.photos_focus, cx);
    }
  }

  fn show_gallery_menu(&mut self, id: GalleryId, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
    let gallery = self.library.read(cx).collections.gallery(id);
    let mut menu = NativeMenu::new();
    if gallery.is_some_and(|gallery| !gallery.photos.is_empty()) {
      menu = menu
        .menu("More Like This", Box::new(SearchLikeGallery(id)))
        .menu("Export…", Box::new(ExportGallery(id)))
        .separator();
    }
    window.focus(&self.photos_focus, cx);
    menu
      .menu("Delete…", Box::new(DeleteGallery(id)))
      .show(position, window, cx);
  }

  /// Offers the galleries to move Selects into, and a new one.
  fn show_galleries_menu(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
    let mut menu = NativeMenu::new();
    for gallery in &self.library.read(cx).collections.galleries {
      menu = menu.menu(gallery.name.clone(), Box::new(AddSelectsTo(gallery.id)));
    }
    if !self.library.read(cx).collections.galleries.is_empty() {
      menu = menu.separator();
    }
    menu = menu.menu("New Gallery…", Box::new(NewGallery));
    // The menu's choice goes to whatever has the focus.
    window.focus(&self.photos_focus, cx);
    menu.show(position, window, cx);
  }

  /// Asks first: a gallery can't be brought back.
  fn delete_gallery(&mut self, id: GalleryId, window: &mut Window, cx: &mut Context<Self>) {
    let Some(gallery) = self.library.read(cx).collections.gallery(id) else {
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
          library.edit_collections(cx, |collections| collections.delete(id));
        });
        this.show(View::Search, cx);
        window.focus(&this.photos_focus, cx);
      });
    })
    .detach();
  }

  /// Whether quitting now interrupts nothing. Otherwise this asks, and quits if that's fine.
  pub fn may_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
    if !self.library.read(cx).is_exporting() {
      return true;
    }
    if std::mem::replace(&mut self.asks_to_quit, true) {
      return false;
    }
    let answer = window.prompt(
      PromptLevel::Warning,
      "Quit before the export is done?",
      Some("The photos exported so far stay in their folder. The others won't be there."),
      &["Quit", "Cancel"],
      cx,
    );
    cx.spawn_in(window, async move |this, cx| {
      let quits = answer.await == Ok(0);
      let _ = this.update(cx, |this, cx| {
        this.asks_to_quit = false;
        if quits {
          this.library.update(cx, |library, cx| library.give_up_exports(cx));
          cx.quit();
        }
      });
    })
    .detach();
    false
  }

  /// Asks where a missing folder or catalog is now.
  fn locate_source(&mut self, source: SourcePath, window: &mut Window, cx: &mut Context<Self>) {
    let is_file = is_catalog(source.as_str());
    let chosen = cx.prompt_for_paths(PathPromptOptions {
      files: is_file,
      directories: !is_file,
      multiple: false,
      prompt: Some("Choose".into()),
    });
    let library = self.library.clone();
    cx.spawn_in(window, async move |_, cx| {
      let Ok(Ok(Some(paths))) = chosen.await else { return };
      let Some(to) = paths.first() else { return };
      let change = Move {
        from: source,
        to: SourcePath::from(to.to_string_lossy().into_owned()),
      };
      let (from, to) = (&change.from, &change.to);
      if is_file && !is_catalog(to.as_str()) || is_library(to.as_ref()) != is_library(from.as_ref()) {
        library.update(cx, |library, cx| {
          library.refuse(NOT_A_CATALOG.into(), cx);
        });
        return;
      }
      let asked = change.clone();
      let is_same = cx
        .background_executor()
        .spawn(async move {
          if is_file {
            Ok(true)
          } else {
            upkeep::is_same_folder(&asked)
          }
        })
        .await;
      let is_same = match is_same {
        Ok(is_same) => is_same,
        Err(error) => {
          library.update(cx, |library, cx| {
            library.refuse(format!("Couldn't look in {to}: {error:#}"), cx);
          });
          return;
        }
      };
      if !is_same {
        let answer = cx.prompt(
          PromptLevel::Warning,
          &format!("Use “{}” for “{}”?", file_name(to.as_str()), file_name(from.as_str())),
          Some("None of its photos were found there, so they would be dropped and the folder indexed from scratch."),
          &["Use It Anyway", "Cancel"],
        );
        if answer.await != Ok(0) {
          return;
        }
      }
      library.update(cx, |library, cx| library.relocate(change, cx));
    })
    .detach();
  }

  /// What can be done with a folder in the sidebar, or with an added catalog. Only what was added can be removed.
  fn show_folder_menu(&self, place: Place, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
    let is_source = place.is_source();
    let library = self.library.read(cx);
    let can_locate = is_source && library.can_locate(&place.source);
    let can_open = !library.is_folder_missing(&place);
    // The folders in an Apple Photos library aren't real ones.
    if !is_source && (!can_open || is_library(place.source.as_ref())) {
      return;
    }
    let mut menu = NativeMenu::new();
    let folder = place.folder.clone();
    if can_open {
      menu = if is_catalog(&place.folder) {
        menu.menu("Show in Finder", Box::new(OpenFolder(place.folder)))
      } else {
        menu.menu("Open in Finder", Box::new(OpenFolder(place.folder)))
      };
    }
    let library = self.library.read(cx);
    // A source that's in another one is unchecked or removed instead.
    if !is_source && !library.folders.iter().any(|source| *source == *folder) {
      menu = menu.menu("Ignore", Box::new(IgnoreFolder(folder)));
    }
    let source = library.sources.iter().find(|source| *source.path() == place.source);
    let mut ignored = library.settings().ignored.iter();
    if is_source && source.is_some_and(|source| ignored.any(|rule| is_pattern(rule) || source.has_folder(rule))) {
      menu = menu.menu("What's Ignored…", Box::new(ShowIgnored));
    }
    if can_locate {
      menu = menu.menu("Locate…", Box::new(LocateSource(place.source.clone())));
    }
    if is_source {
      menu = menu.menu("Remove…", Box::new(RemoveSource(place.source)));
    }
    window.focus(&self.photos_focus, cx);
    menu.show(position, window, cx);
  }

  fn remove_source(&mut self, source: SourcePath, window: &mut Window, cx: &mut Context<Self>) {
    let answer = window.prompt(
      PromptLevel::Warning,
      &format!("Remove “{}”?", file_name(source.as_str())),
      Some("Its photos stay where they are, and in your galleries. Adding it again means indexing it again."),
      &["Remove", "Cancel"],
      cx,
    );
    let library = self.library.clone();
    cx.spawn(async move |_, cx| {
      if answer.await == Ok(0) {
        library.update(cx, |library, cx| library.remove(&source, cx));
      }
    })
    .detach();
  }

  /// Asks for folders, or for Lightroom catalogs and Apple Photos libraries, which are files as far as macOS shows.
  fn add(&mut self, catalogs: bool, cx: &mut Context<Self>) {
    let chosen = cx.prompt_for_paths(PathPromptOptions {
      files: catalogs,
      directories: !catalogs,
      multiple: true,
      prompt: Some("Add".into()),
    });
    let library = self.library.clone();
    cx.spawn(async move |_, cx| {
      if let Ok(Ok(Some(paths))) = chosen.await {
        library.update(cx, |library, cx| {
          if catalogs && !paths.iter().all(|path| is_catalog(&path.to_string_lossy())) {
            library.refuse(NOT_A_CATALOG.into(), cx);
          } else {
            library.add_folders(paths, cx);
          }
        });
      }
    })
    .detach();
  }

  /// Shows a menu whose choice goes to whatever has the focus.
  fn show_header_menu(&self, menu: NativeMenu, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
    if window.focused(cx).is_none() {
      window.focus(&self.photos_focus, cx);
    }
    menu.show(event.position(), window, cx);
  }

  fn results_menu(&self, cx: &App) -> NativeMenu {
    let settings = self.library.read(cx).settings();
    let mut menu = NativeMenu::new();
    for count in RESULTS {
      menu = menu.menu_with_check(
        format!("Top {count}"),
        settings.results == count,
        Box::new(SetResults(count)),
      );
    }
    menu
  }

  fn order_menu(&self, cx: &App) -> NativeMenu {
    let current = self.library.read(cx).settings().order;
    Order::ALL.into_iter().fold(NativeMenu::new(), |menu, order| {
      menu.menu_with_check(order.names().0, order == current, Box::new(SetOrder(order)))
    })
  }

  fn change_search(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut Settings)) {
    self.library.update(cx, |library, cx| library.change_search(cx, change));
  }

  /// Searches for photos like a gallery's, or no longer does.
  fn search_like(&mut self, like: Option<Named>, window: &mut Window, cx: &mut Context<Self>) {
    // A gallery starts a new search. Without one, what was typed stays.
    if like.is_some() {
      self.input.update(cx, |input, cx| input.set_value("", window, cx));
      self.folder = None;
    }
    let text = self.input.read(cx).value().to_string();
    self.show(View::Search, cx);
    self
      .library
      .update(cx, |library, cx| library.search(Query { text, like }, cx));
  }

  /// Files from another app are over the window. What's done with them doesn't go by what's hovered, which GPUI says
  /// is nothing from when a key was pressed until the pointer moves in the window by itself.
  fn drag_files(&mut self, files: &ExternalPaths, cx: &mut Context<Self>) {
    let is_photo = |file: &&str| rclip::walk::is_image(&file_name(file));
    let photos = files.paths().iter().filter_map(|file| file.to_str()).filter(is_photo);
    let photos: Vec<PhotoPath> = photos.map(PhotoPath::from).collect();
    if self.dropping != photos {
      self.dropping = photos;
      cx.notify();
    }
  }

  /// Searches for photos like those dropped, which needn't be in any source.
  fn drop_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    let photos = std::mem::take(&mut self.dropping);
    if !photos.is_empty() {
      self.search_like_photos(photos, None, window, cx);
    }
  }

  /// Hears of photos that other apps promise to write, such as Apple Photos.
  pub fn follow_promises(
    &mut self,
    mut promised: UnboundedReceiver<Promised>,
    window: &mut Window,
    cx: &mut Context<Self>,
  ) {
    cx.spawn_in(window, async move |this, cx| {
      while let Some(promised) = promised.next().await {
        let heard = this.update_in(cx, |this, window, cx| this.hear_of_promises(promised, window, cx));
        if heard.is_err() {
          break;
        }
      }
    })
    .detach();
  }

  fn hear_of_promises(&mut self, promised: Promised, window: &mut Window, cx: &mut Context<Self>) {
    let say = |text: String, is_done, cx: &mut Context<Self>| {
      let status = Update::Exporting(ExportStatus {
        text,
        is_done,
        folder: None,
      });
      self.library.update(cx, |library, cx| library.apply(status, cx));
    };
    match promised {
      Promised::Over(count) => self.promised = count,
      Promised::Left => self.promised = 0,
      Promised::Dropped(drop) => {
        say("getting what was dropped…".into(), false, cx);
        self.promised = 0;
        self.awaited = drop;
        window.activate_window();
      }
      // Something else has been dropped since.
      Promised::Written(drop, _) if drop != self.awaited => {}
      Promised::Written(_, Ok(files)) => {
        self.library.update(cx, |library, _| library.export_status = None);
        self.search_like_photos(files.photos, Some(files.folder), window, cx);
      }
      Promised::Written(_, Err(error)) => say(format!("couldn't get what was dropped: {error:#}"), true, cx),
    }
    cx.notify();
  }

  /// Searches for photos like these, from the folder if that was made for them.
  fn search_like_photos(
    &mut self,
    photos: Vec<PhotoPath>,
    folder: Option<TempDir>,
    window: &mut Window,
    cx: &mut Context<Self>,
  ) {
    let name = match &photos[..] {
      [photo] => file_name(photo.as_str()),
      photos => format!("{} photos", photos.len()),
    };
    self.viewing = false;
    self.inside = None;
    self.exporting = None;
    self.settings_open = false;
    self.grouping.is_open = false;
    let like = Named { name, photos };
    self.search_like(Some(like), window, cx);
    if let Some(folder) = folder {
      self.library.update(cx, |library, _| library.keep_dropped(folder));
    }
    window.focus(&self.photos_focus, cx);
  }

  /// What it says over the window while photos from another app are there.
  fn hint(&self) -> Option<String> {
    match self.dropping.len().max(self.promised) {
      0 => None,
      1 => Some("find photos like this".to_string()),
      count => Some(format!("find photos like these {count}")),
    }
  }

  /// Turns the selected photos further.
  fn turn(&mut self, turns: Turns, window: &mut Window, cx: &mut Context<Self>) {
    let photos = self.targets(cx);
    for image in self.library.update(cx, |library, cx| library.turn(&photos, turns, cx)) {
      let _ = window.drop_image(image);
    }
  }

  fn show_menu(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
    let photos = self.targets(cx);
    if photos.is_empty() {
      return;
    }
    let collections = &self.library.read(cx).collections;
    let picked = photos.iter().all(|photo| collections.is_select(photo));
    let some = match photos.len() {
      1 => String::new(),
      count => format!("{count} Photos "),
    };
    let label = if picked {
      format!("Remove {some}from Selects")
    } else {
      format!("Add {some}to Selects")
    };
    let mut menu = NativeMenu::new().menu(label, Box::new(ToggleSelect));
    if let View::Gallery(_) = self.view {
      menu = menu.menu(format!("Remove {some}from Gallery"), Box::new(RemoveFromGallery));
    }
    if let Some(name) = self.shown_person(cx).and_then(|person| person.name.as_deref()) {
      menu = menu.menu(format!("Not {name}"), Box::new(NotThisPerson));
    }
    let copy_path = if photos.len() == 1 { "Copy Path" } else { "Copy Paths" };
    menu
      .separator()
      .menu("Copy", Box::new(Copy))
      .menu(copy_path, Box::new(CopyPath))
      .menu("Show in Finder", Box::new(ShowInFinder))
      .show(position, window, cx);
  }

  /// What the grid and the viewer both do.
  fn photo_actions(element: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
    element
      .key_context("Photos")
      .on_action(cx.listener(|this, _: &SelectLeft, _, cx| this.step(-1, cx)))
      .on_action(cx.listener(|this, _: &SelectRight, _, cx| this.step(1, cx)))
      .on_action(cx.listener(|this, _: &SelectUp, _, cx| {
        if this.viewing {
          this.leave_stack(cx);
        } else if let Some(above) = this.grid.layout.beside(this.selected, -1) {
          this.select(above, cx);
        }
      }))
      .on_action(cx.listener(|this, _: &SelectDown, _, cx| {
        if this.viewing {
          this.enter_stack(cx);
        } else if let Some(below) = this.grid.layout.beside(this.selected, 1) {
          this.select(below, cx);
        }
      }))
      .on_action(cx.listener(|this, _: &ExtendLeft, _, cx| this.extend(this.selected.checked_sub(1), cx)))
      .on_action(cx.listener(|this, _: &ExtendRight, _, cx| this.extend(Some(this.selected + 1), cx)))
      .on_action(cx.listener(|this, _: &ExtendUp, _, cx| this.extend(this.grid.layout.beside(this.selected, -1), cx)))
      .on_action(cx.listener(|this, _: &ExtendDown, _, cx| this.extend(this.grid.layout.beside(this.selected, 1), cx)))
      .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
        if !this.viewing {
          this.select_all(cx);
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
        } else {
          this.grid.group.clear();
          cx.notify();
        }
      }))
      .on_action(cx.listener(|this, _: &TurnLeft, window, cx| this.turn(Turns::Thrice, window, cx)))
      .on_action(cx.listener(|this, _: &TurnRight, window, cx| this.turn(Turns::Once, window, cx)))
      .on_action(cx.listener(|this, _: &ToggleSelect, window, cx| {
        this.pick(&this.targets(cx), window, cx);
      }))
      .on_action(cx.listener(|this, _: &ToggleStack, _, cx| {
        if !this.viewing {
          this.toggle_stack(this.selected, cx);
        }
      }))
      .on_action(cx.listener(|this, _: &RemoveFromGallery, window, cx| this.remove_from_gallery(window, cx)))
      .on_action(cx.listener(|this, _: &NotThisPerson, window, cx| this.deny_person(window, cx)))
      .on_action(cx.listener(|this, _: &Copy, _, cx| {
        let photos = this.targets(cx);
        this.library.update(cx, |library, cx| library.copy(&photos, cx));
      }))
      .on_action(cx.listener(|this, _: &CopyPath, _, cx| {
        let photos = this.targets(cx);
        if !photos.is_empty() {
          let paths: Vec<_> = photos.iter().map(|photo| photo.as_str()).collect();
          cx.write_to_clipboard(ClipboardItem::new_string(paths.join(
            "
",
          )));
        }
      }))
      .on_action(cx.listener(|this, _: &ShowInFinder, _, cx| {
        native::reveal(&this.targets(cx));
      }))
  }

  /// A line of the sidebar, with what comes before its name.
  fn sidebar_row(
    id: ElementId,
    before: impl IntoElement,
    name: String,
    count: Option<usize>,
    current: bool,
  ) -> Stateful<Div> {
    div()
      .id(id)
      .relative()
      .h(px(22.0))
      .flex()
      .items_center()
      .px(px(12.0))
      .map(|row| {
        if current {
          row
            .bg(rgb(BLUE_BACK))
            .child(div().absolute().left_0().top_0().h_full().w(px(2.0)).bg(rgb(BLUE)))
        } else {
          row.hover(|row| row.bg(rgb(HOVER)))
        }
      })
      .child(before)
      .child(div().flex_1().min_w_0().truncate().child(name))
      .children(count.map(|count| {
        div()
          .flex_none()
          .pl(px(8.0))
          .text_color(rgb(DIM))
          .child(count.to_string())
      }))
  }

  /// Selects, or a gallery: photos can be dropped on it.
  fn collection_row(
    &self,
    gallery: Option<GalleryId>,
    name: String,
    count: usize,
    cx: &mut Context<Self>,
  ) -> Stateful<Div> {
    let (id, view) = match gallery {
      Some(id) => (("gallery", id.number()).into(), View::Gallery(id)),
      None => ("selects".into(), View::Selects),
    };
    Self::sidebar_row(id, div().w(px(16.0)).flex_none(), name, Some(count), view == self.view)
      .on_click(cx.listener(move |this, _, window, cx| {
        this.show(view, cx);
        window.focus(&this.photos_focus, cx);
      }))
      // Not the text's color: GPUI can't change that during a drag.
      .drag_over::<Dragged>(|row, _, _, _| row.bg(rgb(BLUE_BACK)).border_1().border_color(rgb(BLUE)))
      .on_drop(cx.listener(move |this, Dragged(photos): &Dragged, _, cx| {
        this.library.update(cx, |library, cx| {
          library.edit_collections(cx, |collections| collections.add(photos, gallery));
        });
      }))
  }

  fn folder_row(&self, index: usize, row: folders::Row, cx: &mut Context<Self>) -> impl IntoElement + use<> {
    let current = self.view == View::Search && self.shown_folder(cx).as_ref() == Some(&row.place);
    let library = self.library.read(cx);
    let checked = library.is_checked(&row.place.source);
    let missing = library
      .missing(&row.place.source)
      .filter(|missing| row.depth == 0 && missing.is_notable())
      .cloned();
    let is_missing = library.is_missing(&row.place.source);
    let can_locate = is_missing && row.depth == 0 && library.can_locate(&row.place.source);
    let arrow = row.has_children.then(|| {
      let is_collapsed = self.collapsed.contains(&row.place);
      icon(if is_collapsed {
        "icons/chevron-right.svg"
      } else {
        "icons/chevron-down.svg"
      })
      .size(px(11.0))
    });
    // A line for each folder it's in.
    let guides = (0..row.depth).map(|_| {
      div()
        .w(px(12.0))
        .h_full()
        .flex_none()
        .border_l_1()
        .border_color(rgb(LINE))
    });
    let toggle = div()
      .id(("arrow", index))
      .w(px(16.0))
      .h_full()
      .flex_none()
      .flex()
      .items_center()
      .text_color(rgb(DIM))
      .children(arrow)
      .when(row.has_children, |arrow| {
        let place = row.place.clone();
        // Its click isn't also a click on the folder.
        arrow
          .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
          .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            if !this.collapsed.remove(&place) {
              this.collapsed.insert(place.clone());
            }
            cx.notify();
          }))
      });
    let checkbox = (row.depth == 0 && !is_missing).then(|| {
      let path = row.place.source.clone();
      div()
        .id(("search-in", index))
        .flex_none()
        .h_full()
        .flex()
        .items_center()
        .pr(px(7.0))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, window, cx| {
          cx.stop_propagation();
          this
            .library
            .update(cx, |library, cx| library.set_checked(&path, !checked, cx));
          window.focus(&this.photos_focus, cx);
        }))
        .child(check(checked))
    });
    let before = div()
      .flex_none()
      .h_full()
      .flex()
      .items_center()
      .children(guides)
      // As wide as the checkbox above it, so that names go in with each folder.
      .when(row.depth > 0, |before| before.child(div().w(px(18.0))))
      .child(toggle)
      .children(checkbox)
      // In the checkbox's place: there's nothing to search.
      .when(is_missing && row.depth == 0, |before| {
        before.child(div().pr(px(5.0)).child(missing_drive()))
      });
    let place = row.place;
    let count = (!is_missing).then_some(row.count);
    Self::sidebar_row(("folder", index).into(), before, row.name, count, current)
      .when(row.count == 0, |row| row.text_color(rgb(DIM)))
      // Where the selected photos are looks like their names do, and nothing like the folder that was chosen.
      .when(row.is_located, |line| {
        let dot = div().absolute().left(px(5.0)).top(px(9.0)).size(px(4.0)).bg(rgb(BLUE));
        line.text_color(rgb(BLUE)).child(dot)
      })
      .on_mouse_down(MouseButton::Right, {
        let place = place.clone();
        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
          this.show_folder_menu(place.clone(), event.position, window, cx)
        })
      })
      .when(missing.is_some() && !is_missing, |row| {
        row.child(div().pl(px(6.0)).child(missing_drive()))
      })
      .when_some(missing, |row, missing| {
        let hint = if can_locate {
          " Click if it's somewhere else now."
        } else {
          ""
        };
        row.tooltip(label(missing.explain() + hint))
      })
      .when(can_locate, |row| {
        let source = place.source.clone();
        row.on_click(cx.listener(move |this, _, window, cx| this.locate_source(source.clone(), window, cx)))
      })
      .when(!is_missing, |row| {
        row.on_click(cx.listener(move |this, _, window, cx| this.show_folder(Some(place.clone()), window, cx)))
      })
  }

  fn sidebar(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
    let selected = self.targets(cx);
    let current = self.current_photo(cx);
    let library = self.library.read(cx);
    let condensed = library.settings().condensed;
    let tree = folders::tree(
      &library.sources,
      &library.settings().unchecked,
      library.results(),
      &selected,
      (!condensed).then_some(&self.collapsed),
    );
    let selects = library.collections.selects.len();
    let galleries = library.collections.galleries.iter();
    let galleries: Vec<_> = galleries
      .map(|gallery| (gallery.id, gallery.name.clone(), gallery.photos.len()))
      .collect();
    if std::mem::take(&mut self.locate)
      && let Some(photo) = current
    {
      // Search, Selects, people, and two headings are above the sources, besides the galleries.
      let above = 5 + galleries.len();
      let rows = tree.iter().enumerate().rev();
      let located = rows.filter(|(_, row)| row.is_located && row.place.contains(&library.sources, &photo));
      if let Some((index, _)) = located.max_by_key(|(_, row)| row.depth) {
        self.sidebar_scroll.scroll_to_item(above + index);
      }
    }
    let results = library.results().len();
    let people = library.people.shown().count();
    let folders: Vec<_> = tree
      .into_iter()
      .enumerate()
      .map(|(index, row)| self.folder_row(index, row, cx))
      .collect();
    let galleries: Vec<_> = galleries
      .into_iter()
      .map(|(id, name, count)| {
        self.collection_row(Some(id), name, count, cx).on_mouse_down(
          MouseButton::Right,
          cx.listener(move |this, event: &MouseDownEvent, window, cx| {
            this.show_gallery_menu(id, event.position, window, cx)
          }),
        )
      })
      .collect();
    let heading = |name: &'static str| {
      div()
        .flex()
        .items_center()
        .justify_between()
        .pl(px(12.0))
        .pr(px(6.0))
        .pt(px(12.0))
        .pb(px(3.0))
        .text_color(rgb(DIM))
        .child(name)
    };
    let plus = |id: &'static str| {
      div()
        .id(id)
        .size(px(20.0))
        .flex()
        .items_center()
        .justify_center()
        .hover(|plus| plus.bg(rgb(HOVER)).text_color(rgb(INK)))
        .child("+")
    };
    let condense = div()
      .id("condense")
      .size(px(20.0))
      .flex()
      .items_center()
      .justify_center()
      .hover(|button| button.bg(rgb(HOVER)))
      .child(icon("icons/list-tree.svg").text_color(rgb(if condensed { BLUE } else { DIM })))
      .tooltip(label(if condensed {
        "show all folders"
      } else {
        "show only the selected photos' folders"
      }))
      .on_click(cx.listener(move |this, _, _, cx| {
        this.locate = true;
        this
          .library
          .update(cx, |library, cx| library.set_condensed(!condensed, cx));
      }));
    let search = Self::sidebar_row(
      "search".into(),
      div().w(px(16.0)).flex_none(),
      "search".into(),
      (results > 0).then_some(results),
      self.view == View::Search && self.shown_folder(cx).is_none(),
    )
    .on_click(cx.listener(|this, _, window, cx| this.show_folder(None, window, cx)));
    let people = Self::sidebar_row(
      "people".into(),
      div().w(px(16.0)).flex_none(),
      "people".into(),
      (people > 0).then_some(people),
      matches!(self.view, View::People | View::Person(_)),
    )
    .on_click(cx.listener(|this, _, window, cx| {
      this.show(View::People, cx);
      window.focus(&this.photos_focus, cx);
    }));
    div()
      .w(px(SIDEBAR))
      .flex_none()
      .h_full()
      .flex()
      .flex_col()
      .bg(rgb(PANEL))
      .border_r_1()
      .border_color(rgb(LINE))
      .child(Self::moves_window(
        div()
          .id("sidebar-top")
          .flex_none()
          .h(px(TOP))
          .border_b_1()
          .border_color(rgb(LINE)),
        cx,
      ))
      .child(
        div()
          .id("sidebar")
          .flex_1()
          .min_h_0()
          .overflow_y_scroll()
          .track_scroll(&self.sidebar_scroll)
          .py(px(8.0))
          .child(search)
          .child(self.collection_row(None, "selects".into(), selects, cx))
          .child(people)
          .child(
            heading("galleries").child(plus("new-gallery").tooltip(label("new gallery from selects")).on_click(
              cx.listener(|this, _, window, cx| {
                // Made from Selects. Without any, their view says how to pick some.
                this.show(View::Selects, cx);
                if this.library.read(cx).collections.selects.is_empty() {
                  window.focus(&this.photos_focus, cx);
                } else {
                  this.name_gallery(window, cx);
                }
              }),
            )),
          )
          .children(galleries)
          .child(
            heading("sources").child(div().flex().child(condense).child(
              plus("add").tooltip(label("add a source")).on_click(cx.listener(
                |this, event: &ClickEvent, window, cx| {
                  let menu = NativeMenu::new()
                    .menu("Folder…", Box::new(AddFolder))
                    .menu("Lightroom Catalog…", Box::new(AddCatalog))
                    .menu("Apple Photos Library", Box::new(AddPhotosLibrary));
                  this.show_header_menu(menu, event, window, cx);
                },
              )),
            )),
          )
          .children(folders),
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

  /// The search field. A search for photos like a gallery's shows as a badge in it, and words beside it narrow that.
  fn search_field(&self, window: &Window, cx: &mut Context<Self>) -> Div {
    let focused = self.input.focus_handle(cx).is_focused(window);
    let badge = self.library.read(cx).query.like.as_ref().map(|like| {
      div()
        .id("like")
        // Its name is cut off before there's no room for words.
        .min_w_0()
        .h(px(18.0))
        .flex()
        .items_center()
        .max_w(px(260.0))
        .ml(px(2.0))
        .pl(px(6.0))
        .border_1()
        .border_color(rgb(BLUE))
        .bg(rgb(BLUE_BACK))
        .tooltip(label(format!("photos like {}", like.name)))
        .child(div().min_w_0().truncate().child(format!("like:{}", like.name)))
        .child(
          div()
            .id("no-like")
            .flex_none()
            .px(px(6.0))
            .hover(|cross| cross.text_color(rgb(BLUE)))
            .child("×")
            .on_click(cx.listener(|this, _, window, cx| {
              this.search_like(None, window, cx);
              this.input.update(cx, |input, cx| input.focus(window, cx));
            })),
        )
    });
    div()
      .h(px(24.0))
      .flex()
      .items_center()
      .border_1()
      .border_color(rgb(if focused { BLUE } else { EDGE }))
      // Deleting back past the start of the words deletes the badge.
      .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
        if event.keystroke.key == "backspace"
          && this.library.read(cx).query.like.is_some()
          && this.input.read(cx).value().is_empty()
        {
          this.search_like(None, window, cx);
        }
      }))
      .children(badge)
      .child(
        div()
          .flex_1()
          .min_w(px(90.0))
          .child(Input::new(&self.input).xsmall().appearance(false)),
      )
  }

  /// What's above the photos: the search field, or the name of what's shown and what can be done with it.
  fn header(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
    let header = div()
      .id("header")
      .flex_none()
      .flex()
      .items_center()
      .gap(px(8.0))
      .h(px(TOP))
      .px(px(12.0))
      .border_b_1()
      .border_color(rgb(LINE));
    let title = |name: String| div().flex_1().min_w_0().truncate().child(name);
    let settings = self.library.read(cx).settings();
    let (results, order) = (settings.results, settings.order);
    let (hide_blank, hide_duplicates) = (settings.hide_blank, settings.hide_duplicates);
    let header = match (self.view, &self.naming) {
      (View::Search, _) => header
        .child(Self::control(self.search_field(window, cx)).flex_1().min_w_0())
        .child(Self::control(button("results", format!("top {results} ▾")).on_click(
          cx.listener(|this, event: &ClickEvent, window, cx| {
            this.show_header_menu(this.results_menu(cx), event, window, cx)
          }),
        )))
        .child(Self::control(
          button("order", format!("sort: {} ▾", order.names().1)).on_click(cx.listener(
            |this, event: &ClickEvent, window, cx| this.show_header_menu(this.order_menu(cx), event, window, cx),
          )),
        ))
        .child(Self::control(self.grouping_button(window, cx)))
        .child(Self::control(
          icon_switch("hide-blank", "icons/square-slash.svg", "hide blank photos", hide_blank)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_hide_blank(cx))),
        ))
        .child(Self::control(
          icon_switch("hide-dupes", "icons/copy-slash.svg", "hide duplicates", hide_duplicates)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_hide_duplicates(cx))),
        )),
      (View::Selects, Some(input)) => header
        .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
          if event.keystroke.key == "escape" {
            this.naming = None;
            window.focus(&this.photos_focus, cx);
            cx.notify();
          }
        }))
        .child(
          Self::control(Input::new(input).xsmall().appearance(false))
            .w(px(260.0))
            .h(px(24.0))
            .flex()
            .items_center()
            .border_1()
            .border_color(rgb(BLUE)),
        )
        .child(Self::control(button("save", "save").on_click(cx.listener(
          |this, _, window, cx| {
            if let Some(input) = &this.naming {
              this.save_gallery(&input.read(cx).value(), window, cx);
            }
          },
        )))),
      (View::Selects, None) => {
        let some = !self.library.read(cx).collections.selects.is_empty();
        header.child(title("selects".into())).when(some, |header| {
          header
            .child(Self::control(self.grouping_button(window, cx)))
            .child(Self::control(button("export", "export…").on_click(cx.listener(
              |this, _, window, cx| {
                let photos = this.library.read(cx).collections.selects.clone();
                let name = "selects".to_string();
                this.open_export(Named { name, photos }, window, cx);
              },
            ))))
            .child(Self::control(button("move", "move to gallery ▾").on_click(
              cx.listener(|this, event: &ClickEvent, window, cx| {
                this.show_galleries_menu(event.position(), window, cx)
              }),
            )))
        })
      }
      (View::People, _) => header.child(title("people".into())),
      (View::Person(face), _) => {
        let person = self.library.read(cx).people.of(face);
        let (name, count) = person.map_or((None, 0), |person| (person.name.clone(), person.photos.len()));
        let exported = name.clone().unwrap_or_else(|| "person".into());
        header
          .child(Self::control(
            button("back-to-people", "←")
              .w(px(24.0))
              .px_0()
              .justify_center()
              .tooltip(label("all people"))
              .on_click(cx.listener(|this, _, _, cx| this.show(View::People, cx))),
          ))
          .child(
            Self::control(self.person_name(face, name.as_deref(), window, cx))
              .max_w(px(260.0))
              .when(self.naming_person.is_some(), |field| field.w(px(200.0))),
          )
          .child(div().flex_1())
          .when(count > 0, |header| {
            header
              .child(Self::control(self.grouping_button(window, cx)))
              .child(Self::control(button("export", "export…").on_click(cx.listener(
                move |this, _, window, cx| {
                  let photos = this.shown_person(cx).map(|person| person.photos.clone());
                  let (name, photos) = (exported.clone(), photos.unwrap_or_default());
                  this.open_export(Named { name, photos }, window, cx);
                },
              ))))
          })
      }
      (View::Gallery(id), _) => {
        let gallery = self.library.read(cx).collections.gallery(id);
        header
          .children(gallery.map(|gallery| title(gallery.name.clone())))
          .when(gallery.is_some_and(|gallery| !gallery.photos.is_empty()), |header| {
            header
              .child(Self::control(self.grouping_button(window, cx)))
              .child(Self::control(button("like", "more like this").on_click(cx.listener(
                move |this, _, window, cx| this.search_like_gallery(id, window, cx),
              ))))
              .child(Self::control(button("export", "export…").on_click(
                cx.listener(move |this, _, window, cx| this.export_gallery(id, window, cx)),
              )))
          })
      }
    };
    Self::moves_window(header, cx)
  }

  /// What to show when there are no photos.
  fn empty(&self, cx: &mut Context<Self>) -> Div {
    let library = self.library.read(cx);
    let line = div().flex().items_center().gap(px(8.0)).text_color(rgb(DIM));
    match self.view {
      View::Search if library.folders.is_empty() => line
        .text_color(rgb(INK))
        .child(button("first-folder", "add folder…").on_click(cx.listener(|this, _, _, cx| this.add(false, cx))))
        .child(
          button("first-catalog", "add lightroom catalog…").on_click(cx.listener(|this, _, _, cx| this.add(true, cx))),
        ),
      // Nothing asked for, or not answered yet.
      View::Search if library.query.is_empty() || library.results_query != library.query => line,
      View::Search if library.folders.iter().all(|folder| !library.is_checked(folder)) => {
        line.child("no sources checked")
      }
      View::Search
        if library
          .folders
          .iter()
          .all(|folder| !library.is_checked(folder) || library.is_missing(folder)) =>
      {
        line.child(missing_drive()).child("the checked sources are missing")
      }
      View::Search => line.child("no results"),
      View::Selects => line.child(check(true)).child("or").child(key("B")).child("on a photo"),
      View::Gallery(_) => line.child("empty"),
      View::People if library.is_busy() => line.child("no faces found yet"),
      View::People => line.child("no faces found"),
      View::Person(_) => line.child("no photos"),
    }
  }

  /// The selected photo, over the whole window.
  fn viewer(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
    let photos = self.photos(cx);
    let count = photos.len();
    let inside = self.inside(cx);
    let is_inside = inside.is_some();
    let (photos, index) = inside.unwrap_or((photos, self.selected));
    let photo = PhotoPath::clone(photos.get(index)?);
    let near = [index.checked_add(1), index.checked_sub(1)];
    let near: Vec<PhotoPath> = near
      .into_iter()
      .flatten()
      .filter_map(|index| photos.get(index).map(|photo| PhotoPath::clone(photo)))
      .collect();
    // Until the photo has been read, its thumbnail stands in. Never another photo.
    let image = self.library.update(cx, |library, cx| {
      let full = library.full_image(&photo, cx);
      for photo in near {
        library.full_image(&photo, cx);
      }
      full.or_else(|| library.tile_image(&photo, cx))
    });

    let is_color = image.as_deref().is_some_and(thumbs::is_color);
    let black_and_white = self.black_and_white;

    let library = self.library.read(cx);
    let picked = library.collections.is_select(&photo);
    let group = &self.grid.group;
    // Among the selected ones, if there are several.
    let (position, count) = if group.len() > 1 {
      let before = photos_before(&self.photos(cx), self.selected, group);
      (before + 1, group.len())
    } else {
      (self.selected + 1, count)
    };
    let size = library.size(&photo).map(|(width, height)| format!("{width}×{height}"));
    let score = self.score(&photo, cx);
    let path = library.short_path(&photo).to_string();
    let folder = &path[..path.len() - file_name(&path).len()];
    let viewer = div()
      .id("viewer")
      .track_focus(&self.viewer)
      .absolute()
      .inset_0()
      .flex()
      .flex_col()
      .bg(rgb(0x000000))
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
      .child(Self::moves_window(
        div()
          .id("viewer-top")
          .flex_none()
          .h(px(TOP))
          .flex()
          .items_center()
          .gap(px(8.0))
          // Beside the window's buttons.
          .pl(px(84.0))
          .pr(px(12.0))
          .border_b_1()
          .border_color(rgb(LINE))
          .child(Self::control(
            button("back", "←")
              .w(px(24.0))
              .px_0()
              .justify_center()
              .tooltip(tip("back", &CloseViewer))
              .on_click(cx.listener(|this, _, window, cx| this.close_viewer(window, cx))),
          ))
          .child(
            div()
              .min_w_0()
              .flex()
              .child(
                div()
                  .min_w_0()
                  .truncate()
                  .text_color(rgb(DIM))
                  .child(folder.to_string()),
              )
              .child(div().flex_none().child(file_name(&path))),
          )
          .children(size.map(|size| div().flex_none().text_color(rgb(DIM)).child(size)))
          .child(div().flex_1())
          .children(
            self
              .export_status(cx)
              .map(|status| div().min_w_0().pr(px(8.0)).child(status)),
          )
          .children(score.map(|score| div().flex_none().pr(px(8.0)).text_color(rgb(DIM)).child(score)))
          .children(self.stack_position(cx).map(|stack| {
            Self::control(
              button("stack", format!("{} {stack}", if is_inside { "↑" } else { "↓" }))
                .when(is_inside, |button| button.text_color(rgb(BLUE)))
                .tooltip(if is_inside {
                  tip("back to all photos", &SelectUp)
                } else {
                  tip("only this stack", &SelectDown)
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                  if is_inside {
                    this.leave_stack(cx)
                  } else {
                    this.enter_stack(cx)
                  }
                })),
            )
          }))
          .child(
            div()
              .flex_none()
              .flex()
              .pr(px(8.0))
              .child(
                div()
                  .when(group.len() > 1, |position| position.text_color(rgb(BLUE)))
                  .child(position.to_string()),
              )
              .child(div().text_color(rgb(DIM)).child(format!("/{count}"))),
          )
          // Before the others, which stay in place when there's none.
          .when(is_color, |top| {
            top.child(Self::control(
              switch("black-and-white", "b&w", black_and_white)
                .tooltip(tip(
                  if black_and_white {
                    "show in color"
                  } else {
                    "show in black and white"
                  },
                  &ToggleBlackAndWhite,
                ))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_black_and_white(cx))),
            ))
          })
          .child(Self::control(
            turn_button("turn-left", "↺")
              .tooltip(tip("rotate left", &TurnLeft))
              .on_click(cx.listener(|this, _, window, cx| this.turn(Turns::Thrice, window, cx))),
          ))
          .child(Self::control(
            turn_button("turn-right", "↻")
              .tooltip(tip("rotate right", &TurnRight))
              .on_click(cx.listener(|this, _, window, cx| this.turn(Turns::Once, window, cx))),
          ))
          .child(Self::control(
            switch("in-selects", "selects", picked)
              .tooltip(tip(
                if picked {
                  "remove from selects"
                } else {
                  "add to selects"
                },
                &ToggleSelect,
              ))
              .on_click(cx.listener(|this, _, window, cx| this.pick(&this.targets(cx), window, cx))),
          )),
        cx,
      ))
      .child(
        div()
          .flex_1()
          .min_h_0()
          .p(px(12.0))
          .child(div().relative().size_full().when_some(image, |frame, image| {
            frame.child(
              img(image)
                .absolute()
                .inset_0()
                .size_full()
                .grayscale(black_and_white)
                .object_fit(ObjectFit::Contain),
            )
          })),
      );
    let viewer = viewer.when(is_color, |viewer| {
      viewer.on_action(cx.listener(|this, _: &ToggleBlackAndWhite, _, cx| this.toggle_black_and_white(cx)))
    });
    Some(Self::photo_actions(viewer, cx))
  }

  /// Has the viewer show photos without their colors, or with them again.
  fn toggle_black_and_white(&mut self, cx: &mut Context<Self>) {
    self.black_and_white = !self.black_and_white;
    cx.notify();
  }

  fn score(&self, photo: &Photo, cx: &App) -> Option<String> {
    let score = self
      .library
      .read(cx)
      .score(photo)
      .filter(|_| self.view == View::Search)?;
    Some(format!("score {score:.3}"))
  }

  fn toggle_hide_blank(&mut self, cx: &mut Context<Self>) {
    self.change_search(cx, |settings| settings.hide_blank = !settings.hide_blank);
  }

  fn toggle_hide_duplicates(&mut self, cx: &mut Context<Self>) {
    self.change_search(cx, |settings| settings.hide_duplicates = !settings.hide_duplicates);
  }

  fn extend(&mut self, to: Option<usize>, cx: &mut Context<Self>) {
    if let Some(index) = to
      && !self.viewing
    {
      self.select_to(index, false, cx);
      self.grid.reveal = true;
    }
  }

  /// Sets the photos' size from where the pointer is on the control.
  fn slide(&mut self, x: Pixels, cx: &mut Context<Self>) {
    let part = f32::from(x - self.slider.get().origin.x) / SLIDER;
    let (least, most) = (*ROW_HEIGHTS.start(), *ROW_HEIGHTS.end());
    self.stop_pinching();
    self.library.update(cx, |library, cx| {
      library.set_row_height(least + (most - least) * part.clamp(0.0, 1.0), cx)
    });
  }

  fn slider(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
    let (least, most) = (*ROW_HEIGHTS.start(), *ROW_HEIGHTS.end());
    let part = (self.library.read(cx).settings().row_height - least) / (most - least);
    let place = self.slider.clone();
    div()
      .id("size")
      .relative()
      .flex_none()
      .w(px(SLIDER))
      .h(px(20.0))
      .child(
        canvas(move |bounds, _, _| place.set(bounds), |_, _, _, _| {})
          .absolute()
          .size_full(),
      )
      .child(div().absolute().top(px(10.0)).w_full().h(px(1.0)).bg(rgb(EDGE)))
      .child(
        div()
          .absolute()
          .top(px(5.0))
          .left(px((SLIDER - 5.0) * part))
          .w(px(5.0))
          .h(px(11.0))
          .bg(rgb(if self.sliding { BLUE } else { INK })),
      )
      .on_mouse_down(
        MouseButton::Left,
        cx.listener(|this, event: &MouseDownEvent, _, cx| {
          this.sliding = true;
          this.slide(event.position.x, cx);
        }),
      )
  }

  /// Follows drags that go on outside of what they began in: the marquee's, and the size control's.
  fn drags(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
    let this = cx.entity();
    canvas(
      |_, _, _| (),
      move |_, _, window, _| {
        let moved = this.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
          if phase == DispatchPhase::Capture {
            moved.update(cx, |this, cx| {
              if this.sliding && event.pressed_button == Some(MouseButton::Left) {
                this.slide(event.position.x, cx);
              }
              if event.pressed_button == Some(MouseButton::Left) {
                this.drag_range(event.position.x, cx);
              }
              this.drag_marquee(event, cx);
            });
          }
        });
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
          if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
            this.update(cx, |this, cx| {
              if std::mem::take(&mut this.sliding) {
                this.library.update(cx, |library, _| library.save_settings());
                cx.notify();
              }
              this.end_range(cx);
              this.end_marquee(cx);
            });
          }
        });
      },
    )
    .absolute()
  }

  /// How exporting or copying is going.
  fn export_status(&self, cx: &App) -> Option<impl IntoElement + use<>> {
    let export = self.library.read(cx).export_status.clone()?;
    let color = if export.is_done { DIM } else { AMBER };
    Some(
      div()
        .id("export-status")
        .min_w_0()
        .truncate()
        .text_color(rgb(color))
        .child(export.text)
        .when_some(export.folder, |status, folder| {
          status
            .cursor_pointer()
            .hover(|status| status.text_color(rgb(INK)))
            .on_click(move |_, _, _| native::reveal(std::slice::from_ref(&folder)))
        }),
    )
  }

  /// The line at the bottom: the selection, and what's going on if anything is.
  fn status(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
    let library = self.library.read(cx);
    let count = self.photos(cx).len();
    let photo = self.selected_photo(cx);
    let position = photo.is_some().then(|| match self.grid.group.len() {
      0 | 1 => format!("{}/{count}", self.selected + 1),
      _ => format!("{} selected", self.targets(cx).len()),
    });
    let several = self.grid.group.len() > 1;
    // About one photo, which several aren't.
    let photo = photo.filter(|_| !several);
    let path = photo.as_ref().map(|photo| library.short_path(photo).to_string());
    let score = photo.as_ref().and_then(|photo| self.score(photo, cx));
    let stack = photo.as_ref().and_then(|_| self.stack_position(cx));
    let status = library.status();
    let has_failed = library.has_failed();
    div()
      .flex_none()
      .h(px(26.0))
      .flex()
      .items_center()
      .gap(px(16.0))
      .px(px(12.0))
      .border_t_1()
      .border_color(rgb(LINE))
      .bg(rgb(PANEL))
      .text_color(rgb(DIM))
      .children(position.map(|position| {
        div()
          .flex_none()
          .text_color(rgb(if several { BLUE } else { INK }))
          .child(position)
      }))
      .children(path.map(|path| div().min_w_0().truncate().child(path)))
      .children(score.map(|score| div().flex_none().child(score)))
      .children(stack.map(|stack| div().flex_none().child(stack)))
      .child(div().flex_1())
      .children(self.export_status(cx))
      .when(library.is_busy(), |line| {
        line.child(div().min_w_0().truncate().text_color(rgb(AMBER)).child(status))
      })
      .when(has_failed, |line| {
        line.child(
          button("retry", "try again")
            .h(px(20.0))
            .text_color(rgb(INK))
            .on_click(cx.listener(|this, _, _, cx| this.library.update(cx, |library, cx| library.retry(cx)))),
        )
      })
      .when(self.view != View::People, |line| line.child(self.slider(cx)))
  }
}

/// A tooltip.
fn label(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
  let text = text.into();
  move |window, cx| {
    Tooltip::new(text.clone())
      .font_family(style::FONT)
      .text_size(TEXT)
      .build(window, cx)
  }
}

/// How many of the group's photos come before this one.
fn photos_before(photos: &[&PhotoPath], index: usize, group: &HashSet<PhotoPath>) -> usize {
  photos
    .iter()
    .take(index)
    .filter(|photo| group.contains(**photo))
    .count()
}

/// What a control does, and its key, for when the pointer rests on it.
fn tip(text: &'static str, action: &dyn Action) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
  let action = action.boxed_clone();
  move |window, cx| {
    Tooltip::new(text)
      .action(&*action, Some("Photos"))
      .font_family(style::FONT)
      .text_size(TEXT)
      .build(window, cx)
  }
}

/// A button that's on or off.
fn switch(id: &'static str, label: &'static str, on: bool) -> Stateful<Div> {
  button(id, label).flex_row_reverse().child(check(on))
}

/// The same with an icon, and what it does in a tooltip.
fn icon_switch(id: &'static str, path: &'static str, text: &'static str, on: bool) -> Stateful<Div> {
  button(id, "")
    .px(px(5.0))
    .gap(px(0.0))
    .when(on, |button| button.border_color(rgb(BLUE)).bg(rgb(BLUE_BACK)))
    .child(icon(path).text_color(rgb(if on { BLUE } else { DIM })))
    .tooltip(label(format!("{text}: {}", if on { "on" } else { "off" })))
}

fn icon(path: &'static str) -> Svg {
  svg().path(path).flex_none().size(px(13.0)).text_color(rgb(DIM))
}

/// A drive, crossed out.
fn missing_drive() -> Div {
  let slash = canvas(
    |_, _, _| (),
    |bounds, _, window, _| {
      // With a gap around it.
      for (width, color) in [(3.5, PANEL), (1.2, AMBER)] {
        let mut path = PathBuilder::stroke(px(width));
        path.move_to(bounds.origin + point(px(1.5), px(1.5)));
        path.line_to(bounds.origin + point(bounds.size.width - px(1.5), bounds.size.height - px(1.5)));
        if let Ok(path) = path.build() {
          window.paint_path(path, rgb(color));
        }
      }
    },
  );
  div()
    .relative()
    .flex_none()
    .size(px(13.0))
    .child(svg().path("icons/hard-drive.svg").size_full().text_color(rgb(AMBER)))
    .child(slash.absolute().inset_0().size_full())
}

fn turn_button(id: &'static str, label: &'static str) -> Stateful<Div> {
  button(id, label)
    .w(px(24.0))
    .px_0()
    .justify_center()
    .text_color(rgb(INK))
}

fn file_name(path: &str) -> String {
  path.rsplit('/').next().unwrap_or(path).to_string()
}

impl Render for SearchWindow {
  fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
    self.library.update(cx, |library, _| library.begin_frame());
    self.lay_out(window, cx);
    if !cx.has_active_drag() {
      // They left the window.
      self.dropping.clear();
    }
    let hint = self.hint();
    if let Some(drop_hint) = &mut self.drop_hint {
      drop_hint.show(hint);
    }

    let grid = match self.view {
      View::People => self.people_pane(window, cx),
      _ => self.grid(window, cx).into_any_element(),
    };
    let viewer = if self.viewing { self.viewer(cx) } else { None };
    div()
      .on_action(cx.listener(|this, _: &ToggleSearch, window, cx| {
        this.viewing = false;
        this.exporting = None;
        this.settings_open = false;
        this.grouping.is_open = false;
        if this.view == View::Search && this.input.focus_handle(cx).is_focused(window) {
          window.focus(&this.photos_focus, cx);
        } else {
          if this.view != View::Search {
            this.show(View::Search, cx);
          }
          this.input.update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
      }))
      .on_action(cx.listener(|this, &AddSelectsTo(id): &AddSelectsTo, _, cx| {
        this.library.update(cx, |library, cx| {
          library.edit_collections(cx, |collections| collections.move_selects(id))
        });
        this.show(View::Gallery(id), cx);
      }))
      .on_action(cx.listener(|this, &SetResults(count): &SetResults, _, cx| {
        this.change_search(cx, |settings| settings.results = count);
      }))
      .on_action(cx.listener(|this, &SetOrder(order): &SetOrder, _, cx| {
        this.change_search(cx, |settings| settings.order = order);
      }))
      .on_action(cx.listener(|this, &SetLayer(index, layer): &SetLayer, _, cx| this.set_layer(index, layer, cx)))
      .on_action(cx.listener(|this, LocateSource(source): &LocateSource, window, cx| {
        this.locate_source(source.clone(), window, cx)
      }))
      .on_action(|OpenFolder(folder): &OpenFolder, _, _| native::open_folder(folder))
      .on_action(cx.listener(|this, IgnoreFolder(folder): &IgnoreFolder, _, cx| {
        this
          .library
          .update(cx, |library, cx| library.ignore(folder.clone(), cx));
      }))
      .on_action(cx.listener(|this, _: &ShowIgnored, window, cx| this.open_settings(window, cx)))
      .on_action(cx.listener(|this, RemoveSource(source): &RemoveSource, window, cx| {
        this.remove_source(source.clone(), window, cx)
      }))
      .on_action(cx.listener(|this, _: &NewGallery, window, cx| {
        this.show(View::Selects, cx);
        this.name_gallery(window, cx);
      }))
      .on_action(
        cx.listener(|this, &SearchLikeGallery(id): &SearchLikeGallery, window, cx| {
          this.search_like_gallery(id, window, cx)
        }),
      )
      .on_action(
        cx.listener(|this, &ExportGallery(id): &ExportGallery, window, cx| this.export_gallery(id, window, cx)),
      )
      .on_action(
        cx.listener(|this, &DeleteGallery(id): &DeleteGallery, window, cx| this.delete_gallery(id, window, cx)),
      )
      .on_action(cx.listener(|this, _: &AddFolder, _, cx| this.add(false, cx)))
      .on_action(cx.listener(|this, _: &AddCatalog, _, cx| this.add(true, cx)))
      .on_action(cx.listener(|this, _: &AddPhotosLibrary, _, cx| {
        let library = photos_library::usual().filter(|path| {
          let folders = &this.library.read(cx).folders;
          !folders.iter().any(|folder| path.as_os_str() == folder.as_str())
        });
        match library {
          Some(path) => this
            .library
            .update(cx, |library, cx| library.add_folders(vec![path], cx)),
          // Which other one?
          None => this.add(true, cx),
        }
      }))
      .on_action(cx.listener(|this, _: &FocusGrid, window, cx| window.focus(&this.photos_focus, cx)))
      .on_drag_move(cx.listener(|this, event: &DragMoveEvent<ExternalPaths>, _, cx| {
        let files = event.drag(cx).clone();
        this.drag_files(&files, cx);
      }))
      // One if the pointer counts as over it, the other if not.
      .capture_any_mouse_up(cx.listener(|this, _, window, cx| this.drop_files(window, cx)))
      .on_mouse_up_out(
        MouseButton::Left,
        cx.listener(|this, _, window, cx| this.drop_files(window, cx)),
      )
      .relative()
      .size_full()
      .flex()
      .bg(rgb(BACK))
      .text_color(rgb(INK))
      .font_family(style::FONT)
      .text_size(TEXT)
      .line_height(px(16.0))
      .child(self.drags(cx))
      .child(self.sidebar(cx))
      .child(
        div()
          .flex_1()
          .min_w_0()
          .flex()
          .flex_col()
          .child(self.header(window, cx))
          .child(grid)
          .child(self.status(cx)),
      )
      .children(viewer)
      .children(self.grouping_panel(window, cx))
      .children(self.export_dialog(cx))
      .children(self.settings_dialog(window, cx))
  }
}

#[cfg(test)]
mod tests {
  // GPUI's glob import would otherwise replace the `test` that its own macro expands to.
  use core::prelude::v1::test;
  use std::ops::Range;
  use std::sync::mpsc;

  use super::*;
  use crate::group::Found;
  use crate::promises::Files;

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
    library.set_found((1..=5).map(photo).collect::<Vec<_>>());
    let library = cx.new(|_| library);
    let (window, cx) = cx.add_window_view(|window, cx| SearchWindow::new(library, window, cx));
    window.update_in(cx, |this, window, cx| window.focus(&this.photos_focus, cx));
    cx.run_until_parked();
    (window, directory, cx)
  }

  #[::gpui::test]
  fn the_sidebar_scrolls_to_the_selected_photos_folder(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    window.update(cx, |this, cx| {
      this.library.update(cx, |library, cx| {
        library.set_found((100..300).map(|n| photo(format!("{n}/a"))).collect::<Vec<_>>());
        cx.notify();
      })
    });
    cx.run_until_parked();
    let scrolled = |cx: &mut ::gpui::VisualTestContext| {
      cx.run_until_parked();
      window.read_with(cx, |this, _| f32::from(-this.sidebar_scroll.offset().y))
    };
    assert_eq!(scrolled(cx), 0.0);
    window.update(cx, |this, cx| this.select(150, cx));
    let there = scrolled(cx);
    // It's the 151st folder, at 22 points each, and somewhere in view.
    let height = window.read_with(cx, |this, _| f32::from(this.sidebar_scroll.bounds().size.height));
    assert!(there < 151.0 * 22.0 + 150.0 && there + height > 151.0 * 22.0, "{there}");
    // Choosing a folder selects a photo too, but doesn't move what was clicked.
    window.update_in(cx, |this, window, cx| {
      this.show_folder(Some(place("/photos/240")), window, cx)
    });
    assert_eq!(scrolled(cx), there);
    window.update(cx, |this, cx| {
      this.library.update(cx, |library, cx| library.set_condensed(true, cx));
    });
    // Two added folders, and the one that's chosen.
    assert_eq!(scrolled(cx), 0.0);
  }

  #[::gpui::test]
  fn another_order_keeps_the_selection_in_view(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    let set_results = |order: Order, count: std::ops::RangeInclusive<usize>, cx: &mut ::gpui::VisualTestContext| {
      let mut results: Vec<_> = count.map(photo).collect();
      if order == Order::Folder {
        results.reverse();
      }
      window.update(cx, |this, cx| {
        this.library.update(cx, |library, cx| {
          library.set_found(results);
          library.results_order = order;
          cx.notify();
        })
      });
      cx.run_until_parked();
    };
    set_results(Order::Match, 1..=200, cx);
    window.update(cx, |this, cx| this.select(2, cx));
    cx.run_until_parked();
    assert_eq!(window.read_with(cx, |this, _| this.grid.scroll.offset().y), px(0.0));
    set_results(Order::Folder, 1..=200, cx);
    window.read_with(cx, |this, cx| {
      assert_eq!(this.selected_photo(cx), Some(photo(3)));
      assert_eq!(this.selected, 197);
      assert!(this.grid.scroll.offset().y < px(-500.0));
    });
  }

  fn photo(name: impl std::fmt::Display) -> PhotoPath {
    format!("/photos/{name}.jpg").into()
  }

  /// The first gallery.
  fn gallery(window: &SearchWindow, cx: &App) -> GalleryId {
    window.library.read(cx).collections.galleries[0].id
  }

  fn place(folder: &str) -> Place {
    Place {
      source: "/photos".into(),
      folder: folder.into(),
    }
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
      assert_eq!(window.view, View::Gallery(gallery(window, cx)));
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
    cx.simulate_keystrokes("right alt-cmd-c");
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
      assert_eq!(window.library.read(cx).query.text, "b b");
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
      assert!(this.photos_focus.is_focused(window));
      assert_eq!(this.library.read(cx).collections.selects, ["/photos/2.jpg"]);
    });
  }

  #[::gpui::test]
  fn clicking_a_circle_picks_the_photo_without_scrolling(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    many(&window, cx);
    let index = scroll_to_row_20(&window, cx);
    let offset = |window: &SearchWindow| window.grid.scroll.offset();
    let before = window.read_with(cx, |window, _| offset(window));
    assert!(before.y < px(-1000.0));
    // In the top right corner of the first photo showing. It only appears under the pointer.
    let circle = window.read_with(cx, |this, _| {
      let rect = this.grid.layout.rect(index);
      on_screen(this, rect.left + rect.width - 12.0, rect.top + 12.0)
    });
    cx.simulate_mouse_move(circle, None, Modifiers::default());
    cx.simulate_click(circle, Modifiers::default());
    cx.run_until_parked();
    window.read_with(cx, |window, cx| {
      assert_eq!(window.library.read(cx).collections.selects, [photo(index)]);
      assert_eq!(window.selected, index);
      assert_eq!(offset(window), before);
    });
  }

  /// The middle of a line of the sidebar: search, selects, the "galleries" heading, and so on, counting from 0.
  fn sidebar_line(line: usize) -> Point<Pixels> {
    point(px(120.0), px(TOP + 19.0 + 22.0 * line as f32))
  }

  /// Where something in the grid is in the window.
  fn on_screen(window: &SearchWindow, left: f32, top: f32) -> Point<Pixels> {
    window.grid.scroll.bounds().origin + window.grid.scroll.offset() + point(px(left), px(top))
  }

  /// The middle of a photo.
  fn middle(window: &Entity<SearchWindow>, index: usize, cx: &mut ::gpui::VisualTestContext) -> Point<Pixels> {
    window.read_with(cx, |this, _| {
      let rect = this.grid.layout.rect(index);
      on_screen(this, rect.left + rect.width / 2.0, rect.top + rect.height / 2.0)
    })
  }

  /// Shows 400 photos.
  fn many(window: &Entity<SearchWindow>, cx: &mut ::gpui::VisualTestContext) {
    window.update(cx, |this, cx| {
      this.library.update(cx, |library, _| {
        library.set_found((0..400).map(photo).collect::<Vec<_>>())
      });
      cx.notify();
    });
    cx.run_until_parked();
  }

  /// Scrolls row 20 to the top, and returns its first photo.
  fn scroll_to_row_20(window: &Entity<SearchWindow>, cx: &mut ::gpui::VisualTestContext) -> usize {
    let first = window.update(cx, |this, cx| {
      let first = this.grid.layout.rows[20].start;
      let top = this.grid.layout.rect(first).top - crate::layout::TOP;
      this.grid.scroll.set_offset(point(px(0.0), px(-top)));
      cx.notify();
      first
    });
    cx.run_until_parked();
    first
  }

  /// The photos in the top row showing.
  fn top_row(window: &Entity<SearchWindow>, cx: &mut ::gpui::VisualTestContext) -> Range<usize> {
    window.read_with(cx, |this, _| {
      let top = -f32::from(this.grid.scroll.offset().y) + crate::layout::TOP + 1.0;
      this.grid.layout.between(top, top)
    })
  }

  fn selected(window: &Entity<SearchWindow>, cx: &mut ::gpui::VisualTestContext) -> Vec<String> {
    window.read_with(cx, |this, cx| {
      let name = |photo: &PhotoPath| file_name(photo.as_str()).replace(".jpg", "");
      this.targets(cx).iter().map(name).collect()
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
        let results = ["/photos/a/1.jpg", "/photos/b/2.jpg", "/photos/a/c/3.jpg"];
        library.set_found(results.map(PhotoPath::from).to_vec());
        cx.notify();
      });
      this.show_folder(Some(place("/photos/a")), window, cx);
      assert_eq!(this.photos(cx), ["/photos/a/1.jpg", "/photos/a/c/3.jpg"]);
    });
    cx.simulate_keystrokes("right b");
    window.update(cx, |this, cx| {
      assert_eq!(this.library.read(cx).collections.selects, ["/photos/a/c/3.jpg"]);
      this.library.update(cx, |library, cx| {
        library.set_found(vec![photo("b/2")]);
        cx.notify();
      });
    });
    cx.run_until_parked();
    window.read_with(cx, |this, cx| assert_eq!(this.shown_folder(cx), Some(place("/photos"))));
    // Once there are results in it again, it's back.
    window.update(cx, |this, cx| {
      this
        .library
        .update(cx, |library, _| library.set_found(["b/2", "a/1"].map(photo).to_vec()));
      assert_eq!(this.photos(cx), ["/photos/a/1.jpg"]);
    });
  }

  #[::gpui::test]
  fn dragging_a_photo_adds_it_to_selects_and_galleries(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    let photo = middle(&window, 0, cx);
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
      this.library.update(cx, |library, _| {
        let mut results = library.results().to_vec();
        results.rotate_left(1);
        library.set_found(results);
      });
    });
    cx.run_until_parked();
    window.update(cx, |this, cx| {
      this.grid.finish_moving();
      cx.notify();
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
    let taxis = window.read_with(cx, gallery);
    cx.dispatch_action(AddSelectsTo(taxis));
    window.read_with(cx, |this, cx| {
      assert_eq!(this.view, View::Gallery(gallery(this, cx)));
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
    many(&window, cx);
    let top = scroll_to_row_20(&window, cx);
    for height in [155.0, 200.0, 300.0, 240.0, 90.0, 150.0] {
      window.update(cx, |this, cx| {
        this
          .library
          .update(cx, |library, cx| library.set_row_height(height, cx))
      });
      cx.run_until_parked();
      let row = top_row(&window, cx);
      assert!(row.contains(&top), "at {height}, {top} isn't in {row:?}");
    }
  }

  #[::gpui::test]
  fn the_selection_stays_on_its_photo_until_another_search(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    cx.simulate_keystrokes("right space");
    let mut find = |photos: &[&str], query: &str| {
      window.update(cx, |this, cx| {
        this.library.update(cx, |library, cx| {
          library.set_found(photos.iter().map(|photo| PhotoPath::from(*photo)).collect::<Vec<_>>());
          library.results_query = Query {
            text: query.into(),
            like: None,
          };
          cx.notify();
        });
      });
      cx.run_until_parked();
      window.update_in(cx, |this, window, cx| {
        (
          this.selected_photo(cx),
          this.viewing,
          this.photos_focus.is_focused(window),
        )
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
    many(&window, cx);
    let top = scroll_to_row_20(&window, cx);
    window.update(cx, |this, cx| {
      this.library.update(cx, |library, cx| {
        let version = crate::facts::Version {
          modified_at: 1,
          size: 1,
        };
        let portrait = crate::thumbs::Shape {
          width: 7,
          height: 10,
          version,
        };
        let portraits = (0..400).map(|n| (photo(n), portrait)).collect();
        library.apply(crate::library::Update::Shapes(portraits), cx);
      });
    });
    cx.run_until_parked();
    let row = top_row(&window, cx);
    assert!(row.contains(&top) && window.read_with(cx, |this, _| this.grid.layout.row_of(top)) < 20);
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
      assert!(this.naming.is_none() && this.photos_focus.is_focused(window));
      this.library.update(cx, |library, cx| {
        library.edit_collections(cx, |collections| {
          collections.save_selects("Taxis");
          collections.toggle_selects(&["/photos/2.jpg".into()]);
        });
      });
      this.name_gallery(window, cx);
      let taxis = gallery(this, cx);
      this.delete_gallery(taxis, window, cx);
      // It may change while that's asked.
      this.library.update(cx, |library, cx| {
        library.edit_collections(cx, |collections| {
          collections.add(&["/photos/3.jpg".into()], Some(taxis))
        });
      });
    });
    cx.simulate_prompt_answer("Delete");
    cx.run_until_parked();
    window.update_in(cx, |this, window, cx| {
      assert!(this.library.read(cx).collections.galleries.is_empty());
      assert!(this.photos_focus.is_focused(window));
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

  #[::gpui::test]
  fn a_gallery_search_is_a_badge_that_words_narrow(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    let gallery = Named {
      name: "Taxis".into(),
      photos: vec!["/photos/1.jpg".into()],
    };
    window.update_in(cx, |this, window, cx| {
      this.show(View::Selects, cx);
      this.search_like(Some(gallery.clone()), window, cx);
      assert_eq!(this.view, View::Search);
      this.input.update(cx, |input, cx| input.focus(window, cx));
    });
    let query = |cx: &mut ::gpui::VisualTestContext| {
      cx.run_until_parked();
      window.read_with(cx, |this, cx| this.library.read(cx).query.clone())
    };
    assert_eq!(
      query(cx),
      Query {
        text: "".into(),
        like: Some(gallery.clone())
      }
    );
    cx.simulate_input("at");
    assert_eq!(
      query(cx),
      Query {
        text: "at".into(),
        like: Some(gallery.clone())
      }
    );
    // Backspace takes out the words first, and then the badge.
    cx.simulate_keystrokes("backspace backspace");
    assert_eq!(
      query(cx),
      Query {
        text: "".into(),
        like: Some(gallery)
      }
    );
    cx.simulate_keystrokes("backspace");
    assert_eq!(query(cx), Query::default());
  }

  #[::gpui::test]
  fn dropped_photos_are_searched_for(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    let drop = |files: &[&str], cx: &mut ::gpui::VisualTestContext| {
      let position = point(px(400.0), px(300.0));
      let paths = ExternalPaths(files.iter().map(PathBuf::from).collect());
      cx.simulate_event(FileDropEvent::Entered { position, paths });
      cx.simulate_event(FileDropEvent::Pending { position });
      cx.simulate_event(FileDropEvent::Submit { position });
      cx.simulate_event(FileDropEvent::Exited);
      cx.run_until_parked();
      window.read_with(cx, |this, cx| this.library.read(cx).query.like.clone())
    };
    assert_eq!(drop(&["/elsewhere/notes.txt", "/elsewhere/folder"], cx), None);
    // Nor do photos that only pass over.
    let (position, paths) = (
      point(px(400.0), px(300.0)),
      ExternalPaths([PathBuf::from("/a.jpg")].into_iter().collect()),
    );
    cx.simulate_event(FileDropEvent::Entered { position, paths });
    assert_eq!(window.read_with(cx, |this, _| this.dropping.len()), 1);
    cx.simulate_event(FileDropEvent::Exited);
    cx.simulate_click(position, Modifiers::default());
    assert_eq!(
      window.read_with(cx, |this, cx| this.library.read(cx).query.like.clone()),
      None
    );
    // The viewer is over the photos. After a key was pressed, GPUI says nothing is hovered.
    cx.simulate_keystrokes("space");
    assert!(window.read_with(cx, |this, _| this.viewing));
    let gallery = |name: &str, photos: &[&str]| {
      Some(Named {
        name: name.into(),
        photos: photos.iter().map(|photo| PhotoPath::from(*photo)).collect(),
      })
    };
    assert_eq!(drop(&["/elsewhere/a.JPG"], cx), gallery("a.JPG", &["/elsewhere/a.JPG"]));
    assert!(!window.read_with(cx, |this, _| this.viewing));
    assert_eq!(
      drop(&["/elsewhere/b.jpg", "/elsewhere/notes.txt", "/elsewhere/c.png"], cx),
      gallery("2 photos", &["/elsewhere/b.jpg", "/elsewhere/c.png"])
    );
  }

  #[::gpui::test]
  fn promised_photos_are_searched_for_and_kept_until_another_search(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    let hear = |promised: Promised, cx: &mut ::gpui::VisualTestContext| {
      window.update_in(cx, |this, window, cx| this.hear_of_promises(promised, window, cx));
      cx.run_until_parked();
    };
    let files = || {
      let folder = tempfile::tempdir().unwrap();
      let photos = vec![folder.path().join("a.png").to_str().unwrap().into()];
      Files { photos, folder }
    };
    let like = |cx: &mut ::gpui::VisualTestContext| {
      let like = window.read_with(cx, |this, cx| this.library.read(cx).query.like.clone());
      like.map(|like| like.photos)
    };
    hear(Promised::Over(1), cx);
    assert_eq!(window.read_with(cx, |this, _| this.promised), 1);
    let mut last = DropNumber::default();
    let drops = [last.advance(), last.advance(), last.advance()];
    hear(Promised::Dropped(drops[0]), cx);
    hear(Promised::Dropped(drops[1]), cx);
    assert_eq!(window.read_with(cx, |this, _| this.promised), 0);
    let (first, second) = (files(), files());
    let (photos, folder) = (second.photos.clone(), second.folder.path().to_path_buf());
    // The later drop is what counts, whichever is there first.
    hear(Promised::Written(drops[1], Ok(second)), cx);
    hear(Promised::Written(drops[0], Ok(first)), cx);
    assert_eq!(like(cx), Some(photos.clone()));
    // Words narrow it, and it's searched for again when the index changes.
    window.update_in(cx, |this, window, cx| {
      this.input.update(cx, |input, cx| input.focus(window, cx))
    });
    cx.simulate_input("at");
    assert_eq!(like(cx), Some(photos));
    assert!(folder.exists());
    window.update_in(cx, |this, window, cx| this.search_like(None, window, cx));
    assert!(!folder.exists());
    hear(Promised::Dropped(drops[2]), cx);
    hear(Promised::Written(drops[2], Err(anyhow::anyhow!("offline"))), cx);
    let status = window.read_with(cx, |this, cx| this.library.read(cx).export_status.clone().unwrap());
    assert!(status.is_done && status.text.contains("offline"));
  }

  #[::gpui::test]
  fn turning_a_photo_is_remembered_and_changes_its_shape(cx: &mut ::gpui::TestAppContext) {
    let (window, directory, cx) = open(cx);
    let turns = || -> std::collections::HashMap<PhotoPath, Turns> {
      crate::store::load(&directory.path().join("turns.json")).unwrap()
    };
    cx.simulate_keystrokes("right space cmd-[");
    assert_eq!(turns(), [(photo(2), Turns::Thrice)].into());
    window.read_with(cx, |this, cx| {
      assert_eq!(this.library.read(cx).aspect(&photo(2)), 1.0 / 1.5);
      assert_eq!(this.library.read(cx).aspect(&photo(1)), 1.5);
    });
    cx.simulate_keystrokes("cmd-]");
    assert!(turns().is_empty());
  }

  #[::gpui::test]
  fn the_menu_sets_how_searches_work(cx: &mut ::gpui::TestAppContext) {
    let (window, directory, cx) = open(cx);
    cx.dispatch_action(SetResults(250));
    window.update(cx, |this, cx| this.toggle_hide_duplicates(cx));
    let saved: Settings = crate::store::load(&directory.path().join("settings.json")).unwrap();
    assert_eq!(
      (saved.results, saved.hide_blank, saved.hide_duplicates),
      (250, false, true)
    );
  }

  /// Results in stacks of 1, 2 and 3 with their covers in one group, and then 7 in a stack and 8, 9 in none.
  fn stacks(window: &Entity<SearchWindow>, cx: &mut ::gpui::VisualTestContext) {
    let photos = ["a/1", "b/2", "a/3", "a/4", "a/5", "b/6", "b/7", "a/8", "a/9"];
    let places = [0, 1, 1, 2, 2, 2, 3, 4, 5].map(|stack| crate::group::Place {
      stack,
      group: (stack < 3).then_some(0),
    });
    window.update(cx, |this, cx| {
      this.library.update(cx, |library, cx| {
        let photos = photos.map(photo);
        library.set_found(Found::grouped(photos.into_iter().zip(places).collect(), None));
        cx.notify();
      })
    });
    cx.run_until_parked();
  }

  /// The photos in the grid, without their folders.
  fn shown(window: &Entity<SearchWindow>, cx: &mut ::gpui::VisualTestContext) -> String {
    cx.run_until_parked();
    window.read_with(cx, |this, cx| {
      let name = |photo: &PhotoPath| file_name(photo.as_str()).replace(".jpg", "");
      this.photos(cx).into_iter().map(name).collect()
    })
  }

  fn targets(window: &Entity<SearchWindow>, cx: &mut ::gpui::VisualTestContext) -> String {
    cx.run_until_parked();
    window.read_with(cx, |this, cx| {
      let name = |photo: &PhotoPath| file_name(photo.as_str()).replace(".jpg", "");
      this.targets(cx).iter().map(name).collect()
    })
  }

  #[::gpui::test]
  fn a_closed_stack_is_all_of_its_photos(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    stacks(&window, cx);
    assert_eq!(shown(&window, cx), "124789");
    cx.simulate_keystrokes("right right");
    assert_eq!(targets(&window, cx), "456");
    window.read_with(cx, |this, cx| {
      assert_eq!(this.stack_position(cx).unwrap(), "3 in stack")
    });
    cx.simulate_keystrokes("b");
    let selects = |cx: &mut ::gpui::VisualTestContext| {
      window.read_with(cx, |this, cx| this.library.read(cx).collections.selects.len())
    };
    assert_eq!(selects(cx), 3);
    cx.simulate_keystrokes("shift-left");
    assert_eq!(targets(&window, cx), "23456");
    cx.simulate_keystrokes("cmd-a");
    assert_eq!(targets(&window, cx), "123456789");
    // The box on a photo that isn't selected is for its whole stack too.
    cx.simulate_keystrokes("escape left left left");
    let tile = window.read_with(cx, |this, _| this.grid.layout.rect(2));
    let place = window.read_with(cx, |this, _| {
      on_screen(this, tile.left + tile.width - 12.0, tile.top + 12.0)
    });
    cx.simulate_click(place, Modifiers::default());
    assert_eq!(selects(cx), 0);
  }

  #[::gpui::test]
  fn stacks_open_and_close(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    stacks(&window, cx);
    let button = |index: usize, cx: &mut ::gpui::VisualTestContext| {
      // Photos on their way to their places are clicked where they are.
      window.update(cx, |this, cx| {
        this.grid.finish_moving();
        cx.notify();
      });
      cx.run_until_parked();
      let place = window.read_with(cx, |this, _| {
        let tile = this.grid.layout.rect(index);
        on_screen(this, tile.left + 14.0, tile.top + tile.height - 14.0)
      });
      cx.simulate_click(place, Modifiers::default());
      cx.run_until_parked();
    };
    button(1, cx);
    assert_eq!(shown(&window, cx), "1234789");
    assert_eq!(targets(&window, cx), "2");
    cx.simulate_keystrokes("right");
    window.read_with(cx, |this, cx| {
      assert_eq!(this.stack_position(cx).unwrap(), "2/2 in stack")
    });
    // The one under the button of a closed stack is selected with it, and when it's closed by its last photo.
    cx.simulate_keystrokes("s");
    assert_eq!(
      (shown(&window, cx), targets(&window, cx)),
      ("124789".into(), "23".into())
    );
    // A photo that isn't in one has nothing to open.
    cx.simulate_keystrokes("left s");
    assert_eq!(shown(&window, cx), "124789");
  }

  #[::gpui::test]
  fn the_viewer_goes_into_stacks_and_back(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    stacks(&window, cx);
    let mut after = |keys: &str| {
      cx.simulate_keystrokes(keys);
      targets(&window, cx)
    };
    // It goes through what the grid shows, a stack being one photo of that.
    assert_eq!(after("space right"), "2");
    assert_eq!(after("right"), "4");
    assert_eq!(after("right"), "7");
    // This one isn't in a stack, so there's nothing to go into, and nothing around it.
    assert_eq!(after("down up"), "7");
    assert_eq!(after("left down"), "4");
    assert_eq!(after("right"), "5");
    // It stays in there.
    assert_eq!(after("right right right"), "6");
    assert_eq!(after("up"), "4");
    assert_eq!(after("right left down right b"), "5");
    // Closing it leaves the stack as it was.
    assert_eq!(after("space"), "456");
    // The photos of an open one are among the others, and it can still be only about them.
    assert_eq!(after("s space right right right"), "7");
    assert_eq!(after("left left down right right"), "6");
    assert_eq!(after("up right"), "7");
    cx.simulate_keystrokes("escape");
    assert_eq!(shown(&window, cx), "12456789");
    window.read_with(cx, |this, cx| {
      assert_eq!(this.library.read(cx).collections.selects, ["/photos/a/5.jpg"])
    });
  }

  #[::gpui::test]
  fn galleries_are_grouped_like_results(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    let photos = |names: &str| -> Vec<PhotoPath> { names.chars().map(photo).collect() };
    window.update(cx, |this, cx| {
      this.library.update(cx, |library, cx| {
        library.edit_collections(cx, |collections| collections.add(&photos("12345"), None));
      });
      this.show(View::Selects, cx);
    });
    // The button is there too, and turns it on.
    assert_eq!(shown(&window, cx), "12345");
    let button = window.read_with(cx, |this, _| this.grouping.button_place());
    cx.simulate_click(button, Modifiers::default());
    // As they are, until they're grouped.
    assert_eq!(shown(&window, cx), "12345");
    window.update(cx, |this, cx| {
      let places = [0, 0, 0, 1, 2].map(|stack| crate::group::Place { stack, group: None });
      let found = Found::grouped(photos("15423").into_iter().zip(places).collect(), Some(vec![None]));
      this.library.update(cx, |library, cx| library.set_grouped(found, cx));
    });
    assert_eq!((shown(&window, cx), targets(&window, cx)), ("123".into(), "154".into()));
    cx.simulate_keystrokes("escape s right");
    assert_eq!((shown(&window, cx), targets(&window, cx)), ("15423".into(), "5".into()));
    // Taking one out leaves the others where they are.
    cx.simulate_keystrokes("b");
    assert_eq!((shown(&window, cx), targets(&window, cx)), ("1423".into(), "4".into()));
    // A closed stack is taken out as a whole.
    cx.simulate_keystrokes("s b");
    assert_eq!(shown(&window, cx), "23");
    window.update(cx, |this, cx| {
      this.library.update(cx, |library, cx| {
        assert_eq!(library.collections.selects, photos("23"));
        library.change_search(cx, |settings| settings.layers.clear());
      });
    });
    assert_eq!(shown(&window, cx), "23");
  }

  #[::gpui::test]
  fn stacks_only_have_the_photos_in_the_chosen_folder(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    stacks(&window, cx);
    let show = |folder: &str, cx: &mut ::gpui::VisualTestContext| {
      let place = place(folder);
      window.update_in(cx, |this, window, cx| this.show_folder(Some(place), window, cx));
      shown(&window, cx)
    };
    assert_eq!(show("/photos/a", cx), "13489");
    cx.simulate_keystrokes("right right");
    assert_eq!(targets(&window, cx), "45");
    assert_eq!(show("/photos/b", cx), "267");
    assert_eq!(targets(&window, cx), "2");
  }

  #[::gpui::test]
  fn grouping_keeps_the_selection(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    stacks(&window, cx);
    window.update(cx, |this, cx| {
      this.library.update(cx, |library, _| {
        let photos = library.results().to_vec();
        library.set_found(photos);
      });
      this.select(5, cx);
    });
    assert_eq!(targets(&window, cx), "6");
    // It's under the top of its stack now.
    stacks(&window, cx);
    assert_eq!(targets(&window, cx), "456");
    window.read_with(cx, |this, _| assert_eq!(this.selected, 2));
  }

  #[::gpui::test]
  fn the_panel_sets_the_layers(cx: &mut ::gpui::TestAppContext) {
    let (window, directory, cx) = open(cx);
    let saved = || -> Settings { crate::store::load(&directory.path().join("settings.json")).unwrap() };
    let click = |place: Point<Pixels>, cx: &mut ::gpui::VisualTestContext| {
      cx.simulate_click(place, Modifiers::default());
      cx.run_until_parked();
    };
    let button = window.read_with(cx, |this, _| this.grouping.button_place());
    click(button, cx);
    assert_eq!(saved().layers, [Layer::next(0)]);
    // The first layer is 172 high, and "+ add layer" is under it.
    let (left, top) = window.read_with(cx, |this, _| this.grouping.panel_place());
    let at = |x: f32, y: f32| point(left + px(x), top + px(y));
    let mut added = false;
    for y in (150..230).step_by(8) {
      click(at(30.0, y as f32), cx);
      if saved().layers.len() == 2 {
        added = true;
        break;
      }
    }
    assert!(added);
    // Dragging the lower end of the second one's range.
    let on_track = |percent: u8, cx: &mut ::gpui::VisualTestContext| {
      window.read_with(cx, |this, _| this.grouping.on_track(1, percent))
    };
    let (from, to) = (on_track(60, cx), on_track(52, cx));
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::default());
    assert_eq!(saved().layers[1], Layer::next(1));
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    assert_eq!((saved().layers[1].least, saved().layers[1].most), (52, 75));
    // The ends can't pass each other.
    let far = on_track(100, cx);
    let from = on_track(52, cx);
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(far, Some(MouseButton::Left), Modifiers::default());
    cx.simulate_mouse_up(far, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    assert_eq!((saved().layers[1].least, saved().layers[1].most), (74, 75));
    cx.simulate_keystrokes("escape");
    window.read_with(cx, |this, _| assert!(!this.grouping.is_open));
  }

  #[test]
  fn older_settings_still_hide_black_photos() {
    let settings: Settings = serde_json::from_str(r#"{"hide_black": true}"#).unwrap();
    assert!(settings.hide_blank && settings.layers.is_empty());
  }

  fn command() -> Modifiers {
    Modifiers::command()
  }

  #[::gpui::test]
  fn clicks_with_shift_and_command_select_several(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    many(&window, cx);
    let mut click = |index: usize, modifiers: Modifiers| {
      let place = middle(&window, index, cx);
      cx.simulate_click(place, modifiers);
      cx.run_until_parked();
      selected(&window, cx)
    };
    assert_eq!(click(2, Modifiers::default()), ["2"]);
    assert_eq!(click(5, Modifiers::shift()), ["2", "3", "4", "5"]);
    // The range starts from the same photo.
    assert_eq!(click(1, Modifiers::shift()), ["1", "2"]);
    assert_eq!(click(7, command()), ["1", "2", "7"]);
    assert_eq!(click(1, command()), ["2", "7"]);
    let both = command() | Modifiers::shift();
    assert_eq!(click(4, both), ["1", "2", "3", "4", "7"]);
    assert_eq!(click(3, Modifiers::default()), ["3"]);
    // The last one stays.
    assert_eq!(click(3, command()), ["3"]);
  }

  #[::gpui::test]
  fn dragging_with_shift_selects_what_it_touches(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    many(&window, cx);
    let drag = |from: Point<Pixels>, to: Point<Pixels>, modifiers, cx: &mut ::gpui::VisualTestContext| {
      cx.simulate_mouse_down(from, MouseButton::Left, modifiers);
      cx.simulate_mouse_move(to, Some(MouseButton::Left), modifiers);
      cx.run_until_parked();
      cx.simulate_mouse_up(to, MouseButton::Left, modifiers);
      cx.run_until_parked();
      selected(&window, cx)
    };
    let below = window.read_with(cx, |this, _| this.grid.layout.beside(1, 1).unwrap());
    let (from, to) = (middle(&window, 0, cx), middle(&window, below, cx));
    let first = drag(from, to, Modifiers::shift(), cx);
    let expected: Vec<String> = [0, 1, below - 1, below].map(|index| index.to_string()).to_vec();
    assert_eq!(first, expected);
    // Nothing was dragged to where photos can be dropped, and B is for all of them.
    cx.simulate_keystrokes("b");
    window.read_with(cx, |this, cx| {
      assert_eq!(this.library.read(cx).collections.selects.len(), 4)
    });
    // Without Shift it starts beside the photos, and a click there leaves one selected.
    let beside = window.read_with(cx, |this, _| on_screen(this, 4.0, 60.0));
    assert_eq!(drag(beside, from, Modifiers::default(), cx), ["0"]);
    cx.simulate_keystrokes("cmd-a");
    assert_eq!(selected(&window, cx).len(), 400);
    cx.simulate_click(beside, Modifiers::default());
    assert_eq!(selected(&window, cx).len(), 1);
  }

  #[::gpui::test]
  fn keys_extend_the_selection_and_the_viewer_stays_in_it(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    cx.simulate_keystrokes("right shift-right shift-right");
    assert_eq!(selected(&window, cx), ["2", "3", "4"]);
    cx.simulate_keystrokes("shift-left alt-cmd-c");
    assert_eq!(
      cx.read_from_clipboard().and_then(|item| item.text()).as_deref(),
      Some("/photos/2.jpg\n/photos/3.jpg")
    );
    // In the viewer, it's about one photo, and there's nothing past the last selected.
    cx.simulate_keystrokes("space right right b");
    window.read_with(cx, |this, cx| {
      assert_eq!(this.library.read(cx).collections.selects, ["/photos/3.jpg"])
    });
    // The rest of the selection is still there, until Escape.
    cx.simulate_keystrokes("escape b");
    window.read_with(cx, |this, cx| {
      assert_eq!(
        this.library.read(cx).collections.selects,
        ["/photos/3.jpg", "/photos/2.jpg"]
      )
    });
    cx.simulate_keystrokes("escape");
    assert_eq!(selected(&window, cx), ["3"]);
  }

  #[::gpui::test]
  fn dragging_a_selected_photo_takes_the_others_along(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    cx.simulate_keystrokes("shift-right shift-right");
    let photo = middle(&window, 1, cx);
    drag(photo, sidebar_line(1), cx);
    window.read_with(cx, |this, cx| {
      assert_eq!(
        this.library.read(cx).collections.selects,
        ["/photos/1.jpg", "/photos/2.jpg", "/photos/3.jpg"]
      )
    });
    assert_eq!(selected(&window, cx).len(), 3);
  }

  #[::gpui::test]
  fn pinching_keeps_the_photo_under_the_pointer(cx: &mut ::gpui::TestAppContext) {
    let (window, directory, cx) = open(cx);
    many(&window, cx);
    let first = scroll_to_row_20(&window, cx);
    let index = window.read_with(cx, |this, _| this.grid.layout.beside(first, 2).unwrap());
    let position = middle(&window, index, cx);
    for (delta, phase) in [
      (0.0, TouchPhase::Started),
      (0.1, TouchPhase::Moved),
      (0.2, TouchPhase::Moved),
      (-0.4, TouchPhase::Moved),
      (0.0, TouchPhase::Ended),
    ] {
      cx.simulate_event(PinchEvent {
        position,
        delta,
        phase,
        ..Default::default()
      });
      cx.run_until_parked();
      let y = middle(&window, index, cx).y;
      assert!(
        (y - position.y).abs() < px(12.0),
        "after {delta}: {y:?}, not {:?}",
        position.y
      );
    }
    let saved: Settings = crate::store::load(&directory.path().join("settings.json")).unwrap();
    assert!((saved.row_height - 150.0 * 1.1 * 1.2 * 0.6).abs() < 0.1);
  }

  #[::gpui::test]
  fn the_size_control_follows_the_pointer_outside_it(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    let from = window.read_with(cx, |this, _| this.slider.get().center());
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    let height =
      |cx: &mut ::gpui::VisualTestContext| window.read_with(cx, |this, cx| this.library.read(cx).settings().row_height);
    assert_eq!(height(cx), 200.0);
    let to = from - point(px(300.0), px(200.0));
    cx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::default());
    assert_eq!(height(cx), 80.0);
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(from, None, Modifiers::default());
    assert_eq!(height(cx), 80.0);
  }

  #[::gpui::test]
  fn photos_move_to_their_new_places_and_new_ones_appear(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    window.update(cx, |this, cx| {
      this.grid.finish_moving();
      this
        .library
        .update(cx, |library, _| library.set_found([9, 1, 2, 5].map(photo).to_vec()));
      cx.notify();
    });
    cx.run_until_parked();
    // All but the new one were there. Animations are off if this Mac reduces motion.
    if !native::reduces_motion() {
      window.read_with(cx, |this, _| {
        assert_eq!(this.grid.moving(), [(0, true), (1, false), (2, false), (3, false)])
      });
    }
    std::thread::sleep(std::time::Duration::from_millis(200));
    window.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    window.read_with(cx, |this, _| assert!(this.grid.moving().is_empty()));
  }

  #[::gpui::test]
  fn quick_views_buttons_go_back_and_pick(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    cx.simulate_keystrokes("space");
    let right = cx.update(|window, _| window.viewport_size().width);
    cx.simulate_click(point(right - px(30.0), px(TOP / 2.0)), Default::default());
    window.read_with(cx, |this, cx| {
      assert!(this.viewing);
      assert_eq!(this.library.read(cx).collections.selects, ["/photos/1.jpg"]);
    });
    cx.simulate_click(point(px(96.0), px(TOP / 2.0)), Default::default());
    window.read_with(cx, |this, _| assert!(!this.viewing));
  }

  #[::gpui::test]
  fn the_viewer_shows_color_photos_in_black_and_white(cx: &mut ::gpui::TestAppContext) {
    let (window, directory, cx) = open(cx);
    let photos = [("red.png", [200, 30, 30, 255]), ("gray.png", [90, 90, 90, 255])].map(|(name, color)| {
      let file = directory.path().join(name);
      let photo = image::RgbaImage::from_pixel(300, 200, image::Rgba(color));
      photo.save(&file).unwrap();
      PhotoPath::from(file.to_str().unwrap())
    });
    window.update(cx, |this, cx| {
      this.library.update(cx, |library, _| library.set_found(photos.to_vec()))
    });
    let press = |keys: &str, cx: &mut ::gpui::VisualTestContext| {
      cx.simulate_keystrokes(keys);
      cx.run_until_parked();
      window.read_with(cx, |this, _| this.black_and_white)
    };
    assert!(!press("v", cx));
    press("space", cx);
    assert!(press("v", cx));
    // It stays on for the next photos. One without colors has nothing to change.
    assert!(press("right v", cx));
    assert!(!press("left v", cx));
    assert!(press("v", cx));
    assert!(!press("escape space", cx));
  }

  #[::gpui::test]
  fn a_finished_export_is_mentioned_for_a_while_and_a_failed_one_stays(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    let library = window.read_with(cx, |this, _| this.library.clone());
    for is_done in [true, false] {
      let status = ExportStatus {
        text: "over".into(),
        is_done,
        folder: None,
      };
      library.update(cx, |library, cx| library.apply(Update::Exporting(status), cx));
      cx.run_until_parked();
      library.read_with(cx, |library, _| assert!(library.export_status.is_some()));
      cx.executor().advance_clock(std::time::Duration::from_secs(11));
      cx.run_until_parked();
      library.read_with(cx, |library, _| assert_eq!(library.export_status.is_some(), !is_done));
    }
  }

  #[::gpui::test]
  fn quitting_during_an_export_is_asked_about(cx: &mut ::gpui::TestAppContext) {
    let (window, directory, cx) = open(cx);
    let library = window.read_with(cx, |this, _| this.library.clone());
    let (updates, mut received) = futures::channel::mpsc::unbounded();
    assert!(cx.simulate_close());
    // Its updates only arrive when they're applied here.
    let export = |library: &mut Library, cx: &mut Context<Library>| {
      library.export(&["/photos/1.jpg".into()], directory.path().join("export"), cx)
    };
    library.update(cx, |library, cx| {
      library.updates = updates;
      export(library, cx);
    });
    for _ in 0..2 {
      assert!(!cx.simulate_close());
    }
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    // It's only asked once at a time.
    assert!(!cx.has_pending_prompt());
    let mut finish = |cx: &mut ::gpui::VisualTestContext| {
      loop {
        let update = futures::executor::block_on(futures::StreamExt::next(&mut received)).unwrap();
        let is_last = matches!(update, Update::Exported(_));
        library.update(cx, |library, cx| library.apply(update, cx));
        if is_last {
          break;
        }
      }
    };
    finish(cx);
    assert!(cx.simulate_close());
    library.update(cx, export);
    assert!(!cx.simulate_close());
    cx.simulate_prompt_answer("Quit");
    cx.run_until_parked();
    assert!(cx.simulate_close());
  }

  #[::gpui::test]
  fn the_menu_makes_a_new_gallery_of_selects(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    cx.simulate_keystrokes("b");
    cx.dispatch_action(NewGallery);
    cx.simulate_input("Trip");
    cx.simulate_keystrokes("enter");
    window.read_with(cx, |this, cx| {
      let collections = &this.library.read(cx).collections;
      assert_eq!(collections.galleries[0].name, "Trip");
      assert!(collections.selects.is_empty());
      assert_eq!(this.view, View::Gallery(gallery(this, cx)));
    });
  }

  #[::gpui::test]
  fn the_export_dialog_remembers_what_was_chosen(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    cx.simulate_keystrokes("b");
    window.update_in(cx, |this, window, cx| {
      let photos = this.library.read(cx).collections.selects.clone();
      let name = "a/b".to_string();
      this.open_export(Named { name, photos }, window, cx);
    });
    cx.run_until_parked();
    // The dialog is 380 wide, in the middle: "originals" is in its first row of choices.
    let middle = cx.update(|window, _| window.viewport_size() / 2.0);
    cx.simulate_click(
      point(middle.width - px(20.0), middle.height - px(23.0)),
      Default::default(),
    );
    window.read_with(cx, |this, cx| {
      assert!(this.exporting.is_some());
      assert!(!this.library.read(cx).settings().export.jpeg);
    });
    // Keys for photos do nothing under it.
    cx.simulate_keystrokes("b escape");
    window.read_with(cx, |this, cx| {
      assert!(this.exporting.is_none());
      assert_eq!(this.library.read(cx).collections.selects.len(), 1);
    });
    cx.simulate_keystrokes("b");
    window.read_with(cx, |this, cx| {
      assert!(this.library.read(cx).collections.selects.is_empty())
    });
  }

  #[::gpui::test]
  fn copies_photos_from_the_grid_and_the_viewer(cx: &mut ::gpui::TestAppContext) {
    let (window, directory, cx) = open(cx);
    // 1.tga and 2.tga, two pixels each.
    let photos: Vec<PhotoPath> = (1..=2)
      .map(|n| {
        let file = directory.path().join(format!("{n}.tga"));
        let header = [0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 1, 0, 24, 0x20];
        std::fs::write(&file, [header.as_slice(), &[0, 0, 255, 255, 0, 0]].concat()).unwrap();
        file.to_str().unwrap().into()
      })
      .collect();
    let (updates, mut received) = futures::channel::mpsc::unbounded();
    let library = window.read_with(cx, |this, _| this.library.clone());
    library.update(cx, |library, cx| {
      library.set_found(photos.clone());
      library.updates = updates;
      library.turn(&photos[..1], Turns::Once, cx);
      cx.notify();
    });
    cx.run_until_parked();
    let mut copied = |keys: &str, cx: &mut ::gpui::VisualTestContext| {
      cx.simulate_keystrokes(keys);
      loop {
        let update = futures::executor::block_on(futures::StreamExt::next(&mut received)).unwrap();
        let is_last = matches!(update, Update::Copied(_));
        library.update(cx, |library, cx| library.apply(update, cx));
        if is_last {
          break;
        }
      }
      let status = library.read_with(cx, |library, _| library.export_status.clone().unwrap());
      assert!(status.is_done, "{}", status.text);
      native::clipboard().pasteboardItems().unwrap().to_vec()
    };
    let file = |item: &objc2_app_kit::NSPasteboardItem| {
      let url = item
        .stringForType(&objc2_foundation::NSString::from_str("public.file-url"))
        .unwrap();
      PathBuf::from(url.to_string().strip_prefix("file://").unwrap())
    };
    let picture =
      |item: &objc2_app_kit::NSPasteboardItem| item.dataForType(&objc2_foundation::NSString::from_str("public.jpeg"));

    let items = copied("space cmd-c", cx);
    assert_eq!(items.len(), 1);
    assert_eq!(file(&items[0]).file_name().unwrap(), "1.jpg");
    // Turned.
    assert_eq!(crate::thumbs::size(&file(&items[0])), Some((1, 2)));
    assert_eq!(
      picture(&items[0]).unwrap().to_vec(),
      std::fs::read(file(&items[0])).unwrap()
    );

    let items = copied("space cmd-a cmd-c", cx);
    let names: Vec<_> = items
      .iter()
      .map(|item| file(item).file_name().unwrap().to_owned())
      .collect();
    assert_eq!(names, ["1.jpg", "2.jpg"]);
    assert!(items.iter().all(|item| file(item).is_file() && picture(item).is_none()));
  }

  #[::gpui::test]
  fn the_settings_dialog_sets_the_schedule(cx: &mut ::gpui::TestAppContext) {
    let (window, directory, cx) = open(cx);
    window.update_in(cx, |this, window, cx| this.open_settings(window, cx));
    cx.run_until_parked();
    // From the middle, where the dialog is: "hourly", and the checkbox to analyze photos when they change.
    let middle = cx.update(|window, _| window.viewport_size() / 2.0);
    for (x, y) in [(-55.0, -155.0), (237.0, -121.0)] {
      cx.simulate_click(point(middle.width + px(x), middle.height + px(y)), Default::default());
    }
    window.read_with(cx, |this, cx| {
      assert!(this.settings_open);
      let settings = this.library.read(cx).settings();
      assert_eq!((settings.watch, settings.check_hours), (false, Some(1)));
    });
    assert!(
      std::fs::read_to_string(directory.path().join("settings.json"))
        .unwrap()
        .contains("check_hours")
    );
    cx.simulate_keystrokes("escape b");
    window.read_with(cx, |this, cx| {
      assert!(!this.settings_open);
      assert_eq!(this.library.read(cx).collections.selects.len(), 1);
    });
  }

  #[::gpui::test]
  fn the_settings_dialog_ignores_folders_and_patterns(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    window.update_in(cx, |this, window, cx| {
      // Only fields of an active window are left.
      window.activate_window();
      this.open_settings(window, cx);
    });
    // What there is now: whether the dialog is open, what's in its fields, what's ignored, and what's wrong.
    let state = |cx: &mut ::gpui::VisualTestContext| {
      cx.run_until_parked();
      window.read_with(cx, |this, cx| {
        let (fields, problems) = this.ignored_state(cx);
        let ignored = this.library.read(cx).settings().ignored.clone();
        (this.settings_open, fields, ignored, problems)
      })
    };
    let focus = |index: usize, cx: &mut ::gpui::VisualTestContext| {
      window.update_in(cx, |this, window, cx| this.focus_ignored(index, window, cx));
      cx.run_until_parked();
    };
    let strings = |texts: &[&str]| texts.iter().map(|text| text.to_string()).collect::<Vec<_>>();
    // There's an empty one to begin with.
    assert_eq!(state(cx), (true, strings(&[""]), vec![], 0));
    focus(0, cx);
    cx.simulate_input("*_framed.*");
    assert_eq!(state(cx), (true, strings(&["*_framed.*"]), vec![], 0));
    cx.simulate_keystrokes("enter");
    let framed = strings(&["*_framed.*"]);
    assert_eq!(state(cx), (true, framed.clone(), framed.clone(), 0));
    // Leaving a field is enough. What can't be ignored stays there, and keeps the dialog open.
    window.update_in(cx, |this, window, cx| this.add_ignored_field(None, window, cx));
    focus(1, cx);
    cx.simulate_input("/nowhere");
    focus(0, cx);
    let both = strings(&["*_framed.*", "/nowhere"]);
    assert_eq!(state(cx), (true, both.clone(), framed.clone(), 1));
    window.update_in(cx, |this, window, cx| {
      window.focus(&this.dialog_focus, cx);
      this.close_settings(window, cx);
    });
    assert_eq!(state(cx), (true, both, framed, 1));
    focus(1, cx);
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("/photos/in/");
    window.update_in(cx, |this, window, cx| {
      window.focus(&this.dialog_focus, cx);
      this.close_settings(window, cx);
    });
    assert_eq!(state(cx), (false, vec![], strings(&["*_framed.*", "/photos/in"]), 0));
    // An empty field ignores nothing, and neither does one that's removed.
    window.update_in(cx, |this, window, cx| this.open_settings(window, cx));
    focus(0, cx);
    cx.simulate_keystrokes("cmd-a backspace enter");
    assert_eq!(
      state(cx),
      (true, strings(&["", "/photos/in"]), strings(&["/photos/in"]), 0)
    );
    window.update(cx, |this, cx| {
      let input = this.ignored_fields[1].input.clone();
      this.remove_ignored_field(&input, cx);
    });
    assert_eq!(state(cx), (true, strings(&[""]), vec![], 0));
  }

  /// Shows three people in the pane: 1 and 2 have the same face, and so do 3 and 4, and 5, 6 and 7.
  fn show_people(window: &Entity<SearchWindow>, cx: &mut ::gpui::VisualTestContext) {
    window.update(cx, |this, cx| {
      this.show(View::People, cx);
      find_people(this, cx);
    });
    cx.run_until_parked();
  }

  /// What the thread for that does.
  fn find_people(this: &mut SearchWindow, cx: &mut Context<SearchWindow>) {
    let faces = [1, 1, 2, 2, 3, 3, 3].into_iter().zip(1..);
    let faces: Vec<_> = faces
      .map(|(who, id)| crate::people::tests::face(id, photo(id).as_str(), who, 0.3))
      .collect();
    this.library.update(cx, |library, _| library.set_people(&faces));
    cx.notify();
  }

  /// Everyone's names, and in how many photos they are.
  fn names(window: &Entity<SearchWindow>, cx: &mut ::gpui::VisualTestContext) -> Vec<String> {
    window.update(cx, find_people);
    cx.run_until_parked();
    window.read_with(cx, |this, cx| {
      let people = this.library.read(cx).people.shown();
      let names = people.map(|person| format!("{} {}", person.name.as_deref().unwrap_or("?"), person.photos.len()));
      names.collect()
    })
  }

  /// The middle of someone's name in the pane, if nobody has one yet.
  fn name_of(index: usize) -> Point<Pixels> {
    point(
      px(SIDEBAR + 16.0 + 120.0 * index as f32 + 52.0),
      px(TOP + 16.0 + 40.0 + 104.0 + 10.0),
    )
  }

  #[::gpui::test]
  fn people_get_names_that_others_have_too(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    show_people(&window, cx);
    assert_eq!(names(&window, cx), ["? 3", "? 2", "? 2"]);
    cx.simulate_click(name_of(0), Default::default());
    cx.simulate_input("Ann Lee");
    // Tab goes on to the next.
    cx.simulate_keystrokes("tab");
    cx.simulate_input("Bob");
    cx.simulate_keystrokes("enter");
    assert_eq!(names(&window, cx), ["Ann Lee 3", "Bob 2", "? 2"]);
    window.read_with(cx, |this, _| assert!(this.naming_person.is_none()));

    // The beginning of a name is enough for someone who has it already.
    let last = FaceId(3);
    let naming = |keys: &str, face: FaceId, cx: &mut ::gpui::VisualTestContext| {
      window.update_in(cx, |this, window, cx| this.start_naming(face, window, cx));
      cx.run_until_parked();
      cx.simulate_keystrokes(keys);
    };
    naming("l e enter", last, cx);
    assert_eq!(names(&window, cx), ["Ann Lee 5", "Bob 2"]);
    // Escape changes nothing, and an empty field takes the name away.
    naming("x escape", last, cx);
    assert_eq!(names(&window, cx), ["Ann Lee 5", "Bob 2"]);
    naming("backspace enter", last, cx);
    assert_eq!(names(&window, cx), ["Bob 2", "? 3", "? 2"]);
    // Down goes on to what was typed: it's someone else.
    naming("b o down enter", last, cx);
    assert_eq!(names(&window, cx), ["Bob 2", "bo 2", "? 3"]);
    let saved = window.read_with(cx, |this, cx| this.library.read(cx).people.shown().count());
    assert_eq!(saved, 3);
  }

  #[::gpui::test]
  fn two_people_with_names_are_only_made_one_after_asking(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    show_people(&window, cx);
    for (face, name) in [(5, "Ann"), (1, "Bob")] {
      window.update_in(cx, |this, window, cx| this.start_naming(FaceId(face), window, cx));
      cx.run_until_parked();
      cx.simulate_input(name);
      cx.simulate_keystrokes("enter");
      names(&window, cx);
    }
    for (answer, expected) in [
      ("Cancel", vec!["Ann 3", "Bob 2", "? 2"]),
      ("Same Person", vec!["Ann 5", "? 2"]),
    ] {
      window.update_in(cx, |this, window, cx| this.start_naming(FaceId(1), window, cx));
      cx.run_until_parked();
      cx.simulate_input("ann");
      cx.simulate_keystrokes("enter");
      cx.simulate_prompt_answer(answer);
      cx.run_until_parked();
      assert_eq!(names(&window, cx), expected);
    }
  }

  #[::gpui::test]
  fn a_persons_photos_are_shown_and_can_be_someone_elses(cx: &mut ::gpui::TestAppContext) {
    let (window, _directory, cx) = open(cx);
    show_people(&window, cx);
    // Their face, and then a name for them where their photos are.
    cx.simulate_click(name_of(0) - point(px(0.0), px(50.0)), Default::default());
    window.read_with(cx, |this, cx| {
      assert_eq!(this.photos(cx), [&photo(5), &photo(6), &photo(7)])
    });
    cx.simulate_click(point(px(SIDEBAR + 60.0), px(TOP / 2.0)), Default::default());
    cx.simulate_input("Ann");
    cx.simulate_keystrokes("enter");
    assert_eq!(names(&window, cx)[0], "Ann 3");
    window.update_in(cx, |this, window, cx| {
      this.select(0, cx);
      window.focus(&this.photos_focus, cx);
    });
    cx.dispatch_action(NotThisPerson);
    assert_eq!(names(&window, cx), ["Ann 2", "? 2", "? 2"]);
    window.read_with(cx, |this, cx| assert_eq!(this.photos(cx), [&photo(6), &photo(7)]));
    // Nothing is left of them.
    cx.dispatch_action(SelectAll);
    cx.dispatch_action(NotThisPerson);
    window.read_with(cx, |this, _| assert_eq!(this.view, View::People));
  }
}
