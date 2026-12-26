//! The app: its window, menus, and menu bar item.

use std::borrow::Cow;

use futures::StreamExt;
use futures::channel::mpsc::unbounded;
use gpui_kit::*;

use crate::drop_hint::DropHint;
use crate::library::Library;
use crate::login::LoginItem;
use crate::native::{MenuBarItem, MenuCommand};
use crate::window::{
  self, AddCatalog, AddFolder, AddPhotosLibrary, CloseViewer, Copy, CopyPath, FocusGrid, SearchWindow, SelectAll,
  SelectRight, ShowInFinder, ToggleSearch, ToggleSelect, ToggleStack, ToggleViewer, TurnLeft, TurnRight,
};
use crate::{native, promises, style};

actions!(rclip_mac, [Quit, CloseWindow, ShowSettings, UpdateIndex]);

fn open_window(library: &Entity<Library>, cx: &mut App) {
  if let Some(window) = cx.windows().first().copied() {
    let _ = window.update(cx, |_, window, _| window.activate_window());
  } else {
    let options = WindowOptions {
      titlebar: Some(TitlebarOptions {
        title: Some("Photo search".into()),
        appears_transparent: true,
        traffic_light_position: Some(window::TRAFFIC_LIGHTS),
      }),
      app_owns_titlebar_drag: true,
      window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
        None,
        size(px(1100.0), px(760.0)),
        cx,
      ))),
      window_min_size: Some(size(px(940.0), px(480.0))),
      ..Default::default()
    };
    let library = library.clone();
    if let Err(error) = cx.open_window(options, |window, cx| {
      let hint = DropHint::new(window);
      // Over the hint, which would be in the way of drags.
      let promised = promises::accept(window);
      let search = cx.new(|cx| SearchWindow::new(library, window, cx));
      match hint {
        Ok(hint) => search.update(cx, |search, _| search.drop_hint = Some(hint)),
        Err(error) => eprintln!("can't show where to drop photos: {error:#}"),
      }
      match promised {
        Ok(promised) => search.update(cx, |search, cx| search.follow_promises(promised, window, cx)),
        Err(error) => eprintln!("can't take photos from Apple Photos: {error:#}"),
      }
      search
    }) {
      eprintln!("couldn't open the window: {error:#}");
    }
  }
  cx.activate(true);
}

/// Opens the viewer and moves in it, for looking at the window without touching the mouse or keyboard.
fn demo(cx: &mut App) {
  cx.spawn(async move |cx| {
    let steps: [(u64, Box<dyn Action>); 5] = [
      (8, Box::new(FocusGrid)),
      (1, Box::new(ToggleSelect)),
      (1, Box::new(ToggleViewer)),
      (3, Box::new(SelectRight)),
      (3, Box::new(CloseViewer)),
    ];
    for (seconds, action) in steps {
      cx.background_executor()
        .timer(std::time::Duration::from_secs(seconds))
        .await;
      eprintln!("demo: {action:?}", action = action.name());
      cx.update(|cx| {
        for window in cx.windows() {
          let action = action.boxed_clone();
          // To the window itself, because the app may not be the active one.
          let _ = window.update(cx, |_, window, cx| window.dispatch_action(action, cx));
        }
      });
    }
  })
  .detach();
}

assets::icon_assets!(OwnIcons, [ListTree]);

/// The components' icons, such as a checkbox's tick, and those that only this app uses.
struct Icons;

impl AssetSource for Icons {
  fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
    match OwnIcons.load(path)? {
      Some(icon) => Ok(Some(icon)),
      None => assets::Assets.load(path),
    }
  }

  fn list(&self, path: &str) -> Result<Vec<SharedString>> {
    Ok([OwnIcons.list(path)?, assets::Assets.list(path)?].concat())
  }
}

/// Runs the app, at login without its window.
pub fn run(in_background: bool) {
  let app = application().with_assets(Icons);
  let (commands, mut received) = unbounded();
  let reopen = commands.clone();
  app.on_reopen(move |_| {
    let _ = reopen.unbounded_send(MenuCommand::Search);
  });
  app.run(move |cx| {
    gpui_kit::init(cx);
    style::init(cx);
    if let Err(error) = native::set_icon() {
      eprintln!("no app icon: {error:#}");
    }
    // The title bar and menus too.
    cx.set_window_appearance(Some(WindowAppearance::Dark));
    cx.bind_keys([
      KeyBinding::new("cmd-q", Quit, None),
      KeyBinding::new("cmd-w", CloseWindow, None),
      KeyBinding::new("cmd-,", ShowSettings, None),
    ]);
    cx.bind_keys(window::key_bindings());
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &CloseWindow, cx| {
      if let Some(window) = cx.active_window() {
        cx.defer(move |cx| {
          let _ = window.update(cx, |_, window, _| window.remove_window());
        });
      }
    });
    // The only list of the keys. GPUI adds them, and turns off what can't be done at the moment.
    cx.set_menus(vec![
      Menu::new("Photo search").items([
        MenuItem::action("Settings…", ShowSettings),
        MenuItem::action("Update Index Now", UpdateIndex),
        MenuItem::separator(),
        MenuItem::action("Quit", Quit),
      ]),
      Menu::new("File").items([
        MenuItem::action("Add Folder…", AddFolder),
        MenuItem::action("Add Lightroom Catalog…", AddCatalog),
        MenuItem::action("Add Apple Photos Library", AddPhotosLibrary),
        MenuItem::separator(),
        MenuItem::action("Close", CloseWindow),
      ]),
      Menu::new("Edit").items([
        MenuItem::action("Copy", Copy),
        MenuItem::action("Copy Path", CopyPath),
        MenuItem::action("Select All", SelectAll),
        MenuItem::separator(),
        MenuItem::action("Find", ToggleSearch),
      ]),
      Menu::new("Photo").items([
        MenuItem::action("View", ToggleViewer),
        MenuItem::action("Add to or Remove from Selects", ToggleSelect),
        MenuItem::action("Open or Close Stack", ToggleStack),
        MenuItem::separator(),
        MenuItem::action("Rotate Left", TurnLeft),
        MenuItem::action("Rotate Right", TurnRight),
        MenuItem::separator(),
        MenuItem::action("Show in Finder", ShowInFinder),
      ]),
    ]);

    let library = match Library::open(cx) {
      Ok(library) => library,
      Err(error) => {
        eprintln!("{error:#}");
        cx.quit();
        return;
      }
    };
    if let Ok(query) = std::env::var("RCLIP_MAC_QUERY") {
      library.update(cx, |library, _| library.query.text = query);
    }
    let shown = library.clone();
    cx.on_action(move |_: &ShowSettings, cx| {
      let library = shown.clone();
      // The window is busy with this action until then.
      cx.defer(move |cx| {
        open_window(&library, cx);
        if let Some(window) = cx
          .windows()
          .first()
          .and_then(|window| window.downcast::<SearchWindow>())
        {
          let _ = window.update(cx, |this, window, cx| this.open_settings(window, cx));
        }
      });
    });
    let updated = library.clone();
    cx.on_action(move |_: &UpdateIndex, cx| updated.update(cx, |library, cx| library.update_index(cx)));
    let followed = LoginItem::new().and_then(|item| item.follow(&std::env::current_exe()?));
    if let Err(error) = followed {
      eprintln!("couldn't update the login item: {error:#}");
    }
    let shown = library.clone();
    cx.on_window_closed(move |cx, _| {
      if cx.windows().is_empty() {
        shown.update(cx, |library, _| library.release_images());
      }
    })
    .detach();
    let menu_bar = MenuBarItem::new(commands);
    if let Err(error) = &menu_bar {
      eprintln!("no menu bar item: {error:#}");
    }
    if !in_background {
      open_window(&library, cx);
    }
    if std::env::var_os("RCLIP_MAC_DEMO").is_some() {
      demo(cx);
    }
    cx.spawn(async move |cx| {
      if std::env::var_os("RCLIP_MAC_DEMO").is_some() {
        cx.background_executor().timer(std::time::Duration::from_secs(3)).await;
        eprintln!(
          "demo: menu bar item at {:?}",
          menu_bar.as_ref().ok().and_then(MenuBarItem::frame)
        );
      }
      // Kept here, so that it stays in the menu bar for as long as its commands are heard.
      let _menu_bar = menu_bar;
      while let Some(command) = received.next().await {
        cx.update(|cx| match command {
          MenuCommand::Search => open_window(&library, cx),
          MenuCommand::Reindex => library.update(cx, |library, cx| library.update_index(cx)),
          MenuCommand::Quit => cx.quit(),
        });
      }
    })
    .detach();
  });
}
