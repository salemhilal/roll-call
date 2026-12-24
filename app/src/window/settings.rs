//! The settings dialog: when the folders are checked for changes.

use super::dialog::{choice, last_row, row};
use super::*;
use crate::library::UP_TO_DATE;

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

impl SearchWindow {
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
    let (watch, check_hours) = (library.settings().watch, library.settings().check_hours);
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
    let lines = vec![
      div().pb(px(4.0)).child("index").into_any_element(),
      watching.into_any_element(),
      checks.into_any_element(),
      buttons.into_any_element(),
    ];
    Some(self.dialog(lines, Self::close_dialog, cx))
  }
}
