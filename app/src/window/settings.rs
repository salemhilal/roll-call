//! The settings dialog: when the folders are checked for changes, and opening at login.

use super::dialog::{choice, last_row, row};
use super::*;
use crate::library::UP_TO_DATE;
use crate::login::LoginItem;

/// The times between full checks that are offered, in hours. Any other can be set in settings.json.
const CHECKS: [(&str, Option<u32>); 4] = [
  ("hourly", Some(1)),
  ("6 hours", Some(6)),
  ("daily", Some(24)),
  ("never", None),
];

/// How long ago, roughly.
fn ago(time: Duration) -> String {
  match time.as_secs() / 60 {
    0 => "just now".into(),
    minutes @ 1..60 => format!("{minutes} min ago"),
    minutes => format!("{} h ago", minutes / 60),
  }
}

/// The path as people write it.
fn from_home(path: &str) -> String {
  let home = std::env::var("HOME").unwrap_or_default();
  match path.strip_prefix(&home) {
    Some(rest) if !home.is_empty() && rest.starts_with('/') => format!("~{rest}"),
    _ => path.to_string(),
  }
}

impl SearchWindow {
  fn choose_ignored(&mut self, cx: &mut Context<Self>) {
    let chosen = cx.prompt_for_paths(PathPromptOptions {
      files: false,
      directories: true,
      multiple: true,
      prompt: Some("Ignore".into()),
    });
    let library = self.library.clone();
    cx.spawn(async move |_, cx| {
      let Ok(Ok(Some(paths))) = chosen.await else { return };
      library.update(cx, |library, cx| {
        for path in paths {
          library.ignore(path.to_string_lossy().into_owned(), cx);
        }
      });
    })
    .detach();
  }

  pub fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    self.exporting = None;
    self.settings_open = true;
    window.focus(&self.dialog_focus, cx);
    cx.notify();
  }

  pub(super) fn settings_dialog(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
    if !self.settings_open {
      return None;
    }
    let library = self.library.read(cx);
    let pause = library.settings().pause_in_low_power;
    let (watch, check_hours) = (library.settings().watch, library.settings().check_hours);
    let library_ignored = library.settings().ignored.clone();
    let note = if library.is_busy() {
      library.engine_status.as_ref().unwrap_or(&library.index_status).clone()
    } else {
      let checked = library.checked.and_then(|checked| checked.elapsed().ok());
      checked.map_or(UP_TO_DATE.into(), |time| format!("checked {}", ago(time)))
    };
    let watching = row("on changes").children([("update", true), ("wait", false)].map(|(label, on)| {
      choice(label, label, watch == on).on_click(cx.listener(move |this, _, _, cx| {
        this.library.update(cx, |library, cx| library.set_watch(on, cx));
      }))
    }));
    let checks = row("check all").children(CHECKS.map(|(label, hours)| {
      choice(label, label, check_hours == hours).on_click(cx.listener(move |this, _, _, cx| {
        this
          .library
          .update(cx, |library, cx| library.set_check_hours(hours, cx));
      }))
    }));
    let power = row("low power").children([("pause", true), ("continue", false)].map(|(label, on)| {
      choice(label, label, pause == on).on_click(cx.listener(move |this, _, _, cx| {
        this
          .library
          .update(cx, |library, cx| library.set_pause_in_low_power(on, cx));
      }))
    }));
    let opens = LoginItem::new().is_ok_and(|item| item.is_on());
    let login = row("at login").children([("open", true), ("don't open", false)].map(|(label, on)| {
      choice(label, label, opens == on).on_click(cx.listener(move |this, _, _, cx| {
        if let Err(error) = LoginItem::new().and_then(|item| item.set(on)) {
          this.library.update(cx, |library, _| {
            library.index_status = format!("couldn't set that: {error:#}")
          });
        }
        cx.notify();
      }))
    }));
    let ignored = library_ignored.into_iter().enumerate().map(|(index, folder)| {
      let remove = div()
        .id(("stop-ignoring", index))
        .flex_none()
        .px(px(6.0))
        .text_color(rgb(DIM))
        .hover(|cross| cross.text_color(rgb(BLUE)))
        .child("×")
        .tooltip(label("stop ignoring"))
        .on_click(cx.listener({
          let folder = folder.clone();
          move |this, _, _, cx| {
            this
              .library
              .update(cx, |library, cx| library.stop_ignoring(&folder, cx));
          }
        }));
      let name = from_home(&folder);
      div()
        .id(("ignored", index))
        .h(px(22.0))
        .flex_none()
        .flex()
        .items_center()
        .child(
          div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis_start()
            .child(name),
        )
        .child(remove)
    });
    let ignored: Vec<_> = ignored.collect();
    let has_ignored = !ignored.is_empty();
    let ignore = row("ignored").child(
      button("ignore-folder", "ignore a folder…").on_click(cx.listener(|this, _, _, cx| this.choose_ignored(cx))),
    );
    // As far in as the choices above.
    let list = div()
      .id("ignored-list")
      .ml(px(90.0))
      .max_h(px(132.0))
      .flex()
      .flex_col()
      .overflow_y_scroll()
      .children(ignored);
    let buttons = last_row(note)
      .child(
        button("update-now", "update now").on_click(cx.listener(|this, _, _, cx| {
          this.library.update(cx, |library, cx| library.update_index(cx));
        })),
      )
      .child(
        button("close-settings", "done")
          .border_color(rgb(BLUE))
          .on_click(cx.listener(|this, _, window, cx| this.close_dialog(window, cx))),
      );
    let mut lines = vec![
      div().pb(px(4.0)).child("settings").into_any_element(),
      watching.into_any_element(),
      checks.into_any_element(),
      power.into_any_element(),
      login.into_any_element(),
      ignore.into_any_element(),
    ];
    if has_ignored {
      lines.push(list.into_any_element());
    }
    lines.push(buttons.into_any_element());
    Some(self.dialog(lines, Self::close_dialog, cx))
  }
}
