//! The app: its window and menus. It runs for as long as the window is open.

use std::borrow::Cow;

use futures::StreamExt;
use gpui_kit::*;

use crate::drop_hint::DropHint;
use crate::library::Library;
use crate::window::{
  self, AddCatalog, AddFolder, AddPhotosLibrary, CloseViewer, Copy, CopyPath, FocusGrid, SearchWindow, SelectAll,
  SelectRight, ShowInFinder, ToggleBlackAndWhite, ToggleSearch, ToggleSelect, ToggleStack, ToggleViewer, TurnLeft,
  TurnRight,
};
use crate::{native, promises, store, style};

actions!(roll_call, [About, Quit, CloseWindow, ShowSettings, UpdateIndex]);

fn open_window(library: Entity<Library>, cx: &mut App) {
  let options = WindowOptions {
    titlebar: Some(TitlebarOptions {
      title: Some("Roll Call".into()),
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
    // GPUI only does once a window closes.
    cx.quit();
  }
  cx.activate(true);
}

/// Asks before quitting in the middle of an export, however that's done.
fn ask_before_quitting(library: &Entity<Library>, cx: &mut App) -> Result<()> {
  let mut held = native::held_quits()?;
  cx.observe(library, |library, cx| {
    native::hold_quitting(library.read(cx).is_exporting())
  })
  .detach();
  cx.spawn(async move |cx| {
    while held.next().await.is_some() {
      cx.update(|cx| {
        cx.activate(true);
        with_window(cx, |this, window, cx| {
          // The export may be over by now.
          if this.may_quit(window, cx) {
            cx.quit();
          }
        });
      });
    }
  })
  .detach();
  Ok(())
}

fn with_window(cx: &mut App, change: impl FnOnce(&mut SearchWindow, &mut Window, &mut Context<SearchWindow>)) {
  let windows = cx.windows();
  if let Some(window) = windows.first().and_then(|window| window.downcast::<SearchWindow>()) {
    let _ = window.update(cx, change);
  }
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

assets::icon_assets!(OwnIcons, [CopySlash, Folder, ListTree, SquareSlash]);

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

/// What to say about an error that keeps the app from opening.
fn why(error: &anyhow::Error) -> String {
  match error.downcast_ref::<store::Unreadable>() {
    Some(store::Unreadable(file)) => format!(
      "The file “{}” can't be read: {}.\n\nThe app leaves it as it is, so that nothing in it is lost. Repair it, or \
      move it somewhere else to start without what's in it, and then open the app again.",
      file.file_name().unwrap_or_default().display(),
      error.root_cause()
    ),
    None => format!("{error:#}"),
  }
}

/// Runs the app until its window is closed.
pub fn run() {
  let app = application()
    .with_assets(Icons)
    .with_quit_mode(QuitMode::LastWindowClosed);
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
    cx.on_action(|_: &About, _| native::show_about());
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &CloseWindow, cx| {
      if cx.active_window().is_some() {
        // The window is busy with this action until then.
        cx.defer(|cx| {
          with_window(cx, |this, window, cx| {
            if this.may_quit(window, cx) {
              window.remove_window();
            }
          });
        });
      }
    });
    // The only list of the keys. GPUI adds them, and turns off what can't be done at the moment.
    cx.set_menus(vec![
      Menu::new("Roll Call").items([
        MenuItem::action("About Roll Call", About),
        MenuItem::separator(),
        MenuItem::action("Settings…", ShowSettings),
        MenuItem::action("Analyze Now", UpdateIndex),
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
        MenuItem::action("Show in Black and White", ToggleBlackAndWhite),
        MenuItem::separator(),
        MenuItem::action("Show in Finder", ShowInFinder),
      ]),
    ]);

    let library = match Library::open(cx) {
      Ok(library) => library,
      Err(error) => {
        eprintln!("{error:#}");
        cx.activate(true);
        cx.spawn(async move |cx| {
          let file = error.downcast_ref::<store::Unreadable>().map(|file| file.0.as_path());
          native::explain_quitting(&why(&error), file);
          cx.update(|cx| cx.quit());
        })
        .detach();
        return;
      }
    };
    if let Ok(query) = std::env::var("ROLL_CALL_QUERY") {
      library.update(cx, |library, _| library.query.text = query);
    }
    cx.on_action(|_: &ShowSettings, cx| {
      // The window is busy with this action until then.
      cx.defer(|cx| with_window(cx, |this, window, cx| this.open_settings(window, cx)));
    });
    let updated = library.clone();
    cx.on_action(move |_: &UpdateIndex, cx| updated.update(cx, |library, cx| library.update_index(cx)));
    if let Err(error) = ask_before_quitting(&library, cx) {
      eprintln!("quitting won't wait for exports: {error:#}");
    }
    open_window(library, cx);
    if std::env::var_os("ROLL_CALL_DEMO").is_some() {
      demo(cx);
    }
  });
}

#[cfg(test)]
mod tests {
  use super::{Library, why};

  #[test]
  fn says_which_damaged_file_keeps_it_from_opening() {
    for name in ["folders.json", "collections.json", "turns.json", "people.json"] {
      let directory = tempfile::tempdir().unwrap();
      std::fs::write(directory.path().join(name), "{").unwrap();
      let (searches, updates) = (std::sync::mpsc::channel().0, futures::channel::mpsc::unbounded().0);
      let error = Library::load(directory.path(), searches, updates).err().unwrap();
      assert!(why(&error).starts_with(&format!("The file “{name}” can't be read: ")));
      assert_eq!(std::fs::read(directory.path().join(name)).unwrap(), b"{");
    }
  }
}
