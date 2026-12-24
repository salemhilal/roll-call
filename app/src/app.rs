//! The app: the search window, the folders it searches, and the threads and processes behind them.

use std::collections::{HashMap, VecDeque};
use std::io::BufRead;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc;

use futures::StreamExt;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use rclip::search::SearchResult;

use crate::engine::{self, Engine};
use crate::indexer::Message;
use crate::native::{self, MenuBarItem, MenuCommand};
use crate::thumbs;

const RESULTS: usize = 100;
const TILE: f32 = 190.0;

actions!(rclip_mac, [Quit, CloseWindow, QuickLook, FocusSearch, FocusGrid]);

/// What the search thread and the indexer process report.
enum Update {
  Ready,
  Failed(String),
  Results(String, Result<Vec<SearchResult>, String>),
  Index(Message),
  /// The indexer process ended.
  IndexerExited,
}

/// The state that outlives the window.
struct Library {
  folders: Vec<String>,
  queue: VecDeque<String>,
  indexing: Option<(String, Child)>,
  index_status: String,
  engine_status: Option<String>,
  query: String,
  results: Vec<SearchResult>,
  thumbs: HashMap<String, Option<Arc<RenderImage>>>,
  searches: mpsc::Sender<String>,
  updates: UnboundedSender<Update>,
}

fn folders_file() -> anyhow::Result<PathBuf> {
  Ok(engine::datadir()?.join("folders.json"))
}

/// Keeps the models loaded, and runs the newest search asked for.
fn search_thread(searches: mpsc::Receiver<String>, updates: UnboundedSender<Update>) {
  let engine = match Engine::open().and_then(|engine| engine.model.load_text().map(|()| engine)) {
    Ok(engine) => engine,
    Err(error) => {
      let _ = updates.unbounded_send(Update::Failed(format!("{error:#}")));
      return;
    }
  };
  let _ = updates.unbounded_send(Update::Ready);
  while let Ok(mut query) = searches.recv() {
    while let Ok(newer) = searches.try_recv() {
      query = newer;
    }
    let results = engine.search(&query, RESULTS).map_err(|error| error.to_string());
    if updates.unbounded_send(Update::Results(query, results)).is_err() {
      return;
    }
  }
}

impl Library {
  fn new(cx: &mut Context<Self>) -> Self {
    let (updates, mut received) = unbounded();
    let (searches, searches_rx) = mpsc::channel();
    let thread_updates = updates.clone();
    std::thread::spawn(move || search_thread(searches_rx, thread_updates));
    cx.spawn(async move |this, cx| {
      while let Some(update) = received.next().await {
        if this.update(cx, |this, cx| this.apply(update, cx)).is_err() {
          break;
        }
      }
    })
    .detach();
    let folders = folders_file()
      .and_then(|file| Ok(serde_json::from_slice(&std::fs::read(file)?)?))
      .unwrap_or_default();
    Library {
      folders,
      queue: VecDeque::new(),
      indexing: None,
      index_status: String::new(),
      engine_status: Some("Getting ready… (the first time, this downloads about 1 GB)".into()),
      query: String::new(),
      results: Vec::new(),
      thumbs: HashMap::new(),
      searches,
      updates,
    }
  }

  fn apply(&mut self, update: Update, cx: &mut Context<Self>) {
    match update {
      Update::Ready => {
        self.engine_status = None;
        self.reindex();
        self.search(self.query.clone(), cx);
      }
      Update::Failed(error) => self.engine_status = Some(error),
      Update::Results(query, results) => {
        // An older search may finish after the query has changed.
        if query == self.query {
          match results {
            Ok(results) => {
              self.results = results;
              self.load_thumbs(cx);
            }
            Err(error) => self.index_status = error,
          }
        }
      }
      Update::Index(Message::Progress { scanned, total, .. }) => {
        self.index_status = match total {
          Some(total) => format!("Indexing: {scanned} of {total}"),
          None => format!("Indexing: {scanned}"),
        };
      }
      Update::Index(Message::Warning { message }) => eprintln!("{message}"),
      Update::Index(Message::Done) => self.index_status = "Up to date".into(),
      Update::Index(Message::Cancelled) => self.index_status = "Stopped".into(),
      Update::IndexerExited => {
        if let Some((folder, mut child)) = self.indexing.take()
          && !child.wait().is_ok_and(|status| status.success())
        {
          self.index_status = format!("Couldn't index {folder}");
        }
        self.index_next();
        self.search(self.query.clone(), cx);
      }
    }
    cx.notify();
  }

  fn search(&mut self, query: String, cx: &mut Context<Self>) {
    self.query = query;
    if self.query.trim().is_empty() {
      self.results.clear();
    } else {
      let _ = self.searches.send(self.query.clone());
    }
    cx.notify();
  }

  fn add_folders(&mut self, folders: Vec<PathBuf>, cx: &mut Context<Self>) {
    for folder in folders {
      let folder = folder.to_string_lossy().into_owned();
      if !self.folders.contains(&folder) {
        self.folders.push(folder.clone());
        self.queue.push_back(folder);
      }
    }
    let saved = folders_file().and_then(|file| Ok(std::fs::write(file, serde_json::to_vec(&self.folders)?)?));
    if let Err(error) = saved {
      self.index_status = format!("Couldn't save the folders: {error:#}");
    }
    self.index_next();
    cx.notify();
  }

  fn reindex(&mut self) {
    self.queue = self.folders.iter().cloned().collect();
    self.index_next();
  }

  /// Starts the indexer on the next folder, unless it's running.
  fn index_next(&mut self) {
    if self.indexing.is_some() || self.engine_status.is_some() {
      return;
    }
    let Some(folder) = self.queue.pop_front() else { return };
    match self.spawn_indexer(&folder) {
      Ok(child) => {
        self.index_status = "Checking for changes…".into();
        self.indexing = Some((folder, child));
      }
      Err(error) => self.index_status = format!("Couldn't index {folder}: {error:#}"),
    }
  }

  fn spawn_indexer(&self, folder: &str) -> anyhow::Result<Child> {
    // At "utility" priority it uses an idle Mac fully but gives way to apps. "Background" is over ten times slower.
    let mut child = Command::new("/usr/sbin/taskpolicy")
      .args(["-c", "utility"])
      .arg(std::env::current_exe()?)
      .args(["index", folder])
      // It stops once this closes, which happens when the app quits, however it quits.
      .stdin(Stdio::piped())
      .stdout(Stdio::piped())
      .spawn()?;
    if let Some(stdout) = child.stdout.take() {
      let updates = self.updates.clone();
      std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout).lines().map_while(Result::ok) {
          if let Ok(message) = serde_json::from_str(&line) {
            let _ = updates.unbounded_send(Update::Index(message));
          }
        }
        let _ = updates.unbounded_send(Update::IndexerExited);
      });
    }
    Ok(child)
  }

  fn load_thumbs(&mut self, cx: &mut Context<Self>) {
    let results = &self.results;
    self
      .thumbs
      .retain(|path, _| results.iter().any(|result| &result.filepath == path));
    for result in results {
      let path = result.filepath.clone();
      if self.thumbs.contains_key(&path) {
        continue;
      }
      self.thumbs.insert(path.clone(), None);
      let file = PathBuf::from(&path);
      let load = cx
        .background_executor()
        .spawn(async move { thumbs::load(&file, f64::from(TILE) * 2.0) });
      cx.spawn(async move |this, cx| {
        let image = load.await;
        let _ = this.update(cx, |this, cx| {
          if let Some(slot) = this.thumbs.get_mut(&path) {
            *slot = image;
            cx.notify();
          }
        });
      })
      .detach();
    }
  }
}

struct SearchWindow {
  library: Entity<Library>,
  input: Entity<InputState>,
  grid: FocusHandle,
  selected: usize,
}

impl SearchWindow {
  fn new(library: Entity<Library>, window: &mut Window, cx: &mut Context<Self>) -> Self {
    if let Err(error) = native::prepare_window(window) {
      eprintln!("Quick Look won't work: {error:#}");
    }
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
          this.selected = 0;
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
      grid: cx.focus_handle(),
      selected: 0,
    }
  }

  fn quick_look(&mut self, _: &QuickLook, _: &mut Window, cx: &mut Context<Self>) {
    let paths: Vec<PathBuf> = self
      .library
      .read(cx)
      .results
      .iter()
      .map(|r| PathBuf::from(&r.filepath))
      .collect();
    let selected = self.selected;
    if !paths.is_empty() {
      // Later: the panel takes focus from this window, which GPUI is busy updating now.
      cx.defer(move |_| native::toggle_quick_look(paths, selected));
    }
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

  fn tile(&self, index: usize, result: &SearchResult, cx: &mut Context<Self>) -> impl IntoElement + use<> {
    let path = PathBuf::from(&result.filepath);
    let name = path
      .file_name()
      .map(|name| name.to_string_lossy().into_owned())
      .unwrap_or_default();
    let image = self.library.read(cx).thumbs.get(&result.filepath).cloned().flatten();
    let reveal = result.filepath.clone();
    div()
      .id(index)
      .w(px(TILE))
      .p_1()
      .rounded_md()
      .when(index == self.selected, |tile| tile.bg(rgb(0xcfe2ff)))
      .child(
        div()
          .relative()
          .w_full()
          .h(px(TILE * 0.75))
          .overflow_hidden()
          .bg(rgb(0xeeeeee))
          .when_some(image, |frame, image| {
            frame.child(
              img(image)
                .absolute()
                .inset_0()
                .size_full()
                .object_fit(ObjectFit::Contain),
            )
          }),
      )
      .child(div().text_xs().truncate().child(name))
      .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
        this.selected = index;
        window.focus(&this.grid, cx);
        if event.modifiers().platform {
          native::reveal(&reveal);
        } else if event.click_count() == 2 {
          this.quick_look(&QuickLook, window, cx);
        }
        cx.notify();
      }))
      .on_drag(path, |path, _, _, cx| {
        let name = path
          .file_name()
          .map(|name| name.to_string_lossy().into_owned())
          .unwrap_or_default();
        cx.new(|_| DragLabel(name))
      })
      // Past the window's edge, macOS takes over, and other apps can take the file.
      .external_drag_payload(|path: &PathBuf, _, _| {
        Some(ExternalDragPayload::Files(FileDragPaths::new([(path.clone(), false)])))
      })
  }
}

/// What follows the pointer while a photo is dragged inside the window.
struct DragLabel(String);

impl Render for DragLabel {
  fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
    div()
      .px_2()
      .py_1()
      .rounded_md()
      .bg(rgb(0x333333))
      .text_color(rgb(0xffffff))
      .text_xs()
      .child(self.0.clone())
  }
}

impl Render for SearchWindow {
  fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
    let library = self.library.read(cx);
    let results = library.results.clone();
    let status = library
      .engine_status
      .clone()
      .unwrap_or_else(|| library.index_status.clone());
    let folders = library.folders.len();
    let tiles: Vec<_> = results
      .iter()
      .enumerate()
      .map(|(index, result)| self.tile(index, result, cx))
      .collect();
    div()
      .key_context("SearchWindow")
      .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
        this.input.update(cx, |input, cx| input.focus(window, cx));
      }))
      .on_action(cx.listener(|this, _: &FocusGrid, window, cx| window.focus(&this.grid, cx)))
      .size_full()
      .flex()
      .flex_col()
      .bg(rgb(0xffffff))
      .child(
        div()
          .flex()
          .items_center()
          .gap_2()
          .p_3()
          .child(div().flex_1().child(Input::new(&self.input)))
          .child(
            div()
              .id("add")
              .px_3()
              .py_1()
              .rounded_md()
              .bg(rgb(0xeeeeee))
              .text_sm()
              .child("Add folder…")
              .on_click(cx.listener(|this, _, _, cx| this.add_folder(cx))),
          ),
      )
      .child(
        div()
          .id("grid")
          .key_context("Grid")
          .track_focus(&self.grid)
          .on_action(cx.listener(Self::quick_look))
          .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
            let last = this.library.read(cx).results.len().saturating_sub(1);
            match event.keystroke.key.as_str() {
              "left" => this.selected = this.selected.saturating_sub(1),
              "right" => this.selected = (this.selected + 1).min(last),
              _ => return,
            }
            cx.notify();
          }))
          .flex_1()
          .min_h_0()
          .overflow_y_scroll()
          .child(div().flex().flex_wrap().gap_2().px_3().children(tiles)),
      )
      .child(
        div()
          .px_3()
          .py_2()
          .text_xs()
          .text_color(rgb(0x666666))
          .child(format!("{folders} folders. {status}")),
      )
  }
}

fn open_window(library: &Entity<Library>, cx: &mut App) {
  if let Some(window) = cx.windows().first().copied() {
    let _ = window.update(cx, |_, window, _| window.activate_window());
  } else {
    let options = WindowOptions {
      titlebar: Some(TitlebarOptions {
        title: Some("Photo search".into()),
        ..Default::default()
      }),
      window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
        None,
        size(px(1000.0), px(720.0)),
        cx,
      ))),
      ..Default::default()
    };
    let library = library.clone();
    if let Err(error) = cx.open_window(options, |window, cx| {
      cx.new(|cx| SearchWindow::new(library, window, cx))
    }) {
      eprintln!("couldn't open the window: {error:#}");
    }
  }
  cx.activate(true);
}

/// Exercises Quick Look and running without a window, for checking them without touching the mouse or keyboard.
fn demo(library: Entity<Library>, cx: &mut App) {
  cx.spawn(async move |cx| {
    let wait = async |cx: &mut AsyncApp, seconds| {
      cx.background_executor()
        .timer(std::time::Duration::from_secs(seconds))
        .await;
    };
    wait(cx, 8).await;
    eprintln!("demo: quick look");
    // Sent to the window itself, because the app may not be the active one.
    let send = |cx: &mut AsyncApp, action: Box<dyn Action>| {
      cx.update(|cx| {
        for window in cx.windows() {
          let action = action.boxed_clone();
          let _ = window.update(cx, |_, window, cx| window.dispatch_action(action, cx));
        }
      });
    };
    send(cx, Box::new(FocusGrid));
    wait(cx, 1).await;
    send(cx, Box::new(QuickLook));
    wait(cx, 5).await;
    send(cx, Box::new(QuickLook));
    wait(cx, 1).await;
    eprintln!("demo: closing the window");
    cx.update(|cx| {
      for window in cx.windows() {
        let _ = window.update(cx, |_, window, _| window.remove_window());
      }
    });
    wait(cx, 4).await;
    eprintln!("demo: reopening the window");
    cx.update(|cx| open_window(&library, cx));
  })
  .detach();
}

pub fn run() {
  let app = application();
  let (commands, mut received) = unbounded();
  let reopen = commands.clone();
  app.on_reopen(move |_| {
    let _ = reopen.unbounded_send(MenuCommand::Search);
  });
  app.run(move |cx| {
    gpui_kit::init(cx);
    cx.bind_keys([
      KeyBinding::new("cmd-q", Quit, None),
      KeyBinding::new("cmd-w", CloseWindow, None),
      KeyBinding::new("cmd-f", FocusSearch, None),
      KeyBinding::new("space", QuickLook, Some("Grid")),
    ]);
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &CloseWindow, cx| {
      if let Some(window) = cx.active_window() {
        cx.defer(move |cx| {
          let _ = window.update(cx, |_, window, _| window.remove_window());
        });
      }
    });
    cx.set_menus(vec![Menu::new("Photo search").items([MenuItem::action("Quit", Quit)])]);

    let library = cx.new(Library::new);
    if let Ok(query) = std::env::var("RCLIP_MAC_QUERY") {
      library.update(cx, |library, _| library.query = query);
    }
    let menu_bar = MenuBarItem::new(commands);
    if let Err(error) = &menu_bar {
      eprintln!("no menu bar item: {error:#}");
    }
    open_window(&library, cx);
    if std::env::var_os("RCLIP_MAC_DEMO").is_some() {
      demo(library.clone(), cx);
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
          MenuCommand::Reindex => library.update(cx, |library, cx| {
            library.reindex();
            cx.notify();
          }),
          MenuCommand::Quit => cx.quit(),
        });
      }
    })
    .detach();
  });
}
