//! The settings dialog: when the sources are checked for changes, and what's ignored in them.

use super::dialog::{choice, last_row, wide_row};
use super::*;
use crate::ignored;

/// The times between full checks that are offered, in hours. Any other can be set in settings.json.
const CHECKS: [(&str, Option<u32>); 4] = [
  ("hourly", Some(1)),
  ("every 6 hours", Some(6)),
  ("daily", Some(24)),
  ("only at launch", None),
];

/// What can be typed, while nothing's wrong with it.
const PATTERNS: &str = "a folder, or a pattern for names in any folder, like *_framed.* or exports";

/// A field with a folder or pattern to ignore.
pub(super) struct IgnoredField {
  pub(super) input: Entity<InputState>,
  /// What's ignored because of it.
  rule: Option<String>,
  /// Why what was typed isn't.
  problem: Option<String>,
}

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
  pub fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    self.exporting = None;
    self.settings_open = true;
    self.ignored_fields.clear();
    for rule in self.library.read(cx).settings().ignored.clone() {
      self.add_ignored_field(Some(rule), window, cx);
    }
    if self.ignored_fields.is_empty() {
      self.add_ignored_field(None, window, cx);
    }
    window.focus(&self.dialog_focus, cx);
    cx.notify();
  }

  pub(super) fn add_ignored_field(&mut self, rule: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
    let input = cx.new(|cx| {
      InputState::new(window, cx)
        .placeholder("folder or pattern")
        .default_value(rule.as_deref().map(from_home).unwrap_or_default())
    });
    cx.subscribe_in(&input, window, |this, input, event: &InputEvent, _, cx| match event {
      InputEvent::Change => {
        if let Some(field) = this.ignored_fields.iter_mut().find(|field| field.input == *input) {
          field.problem = None;
        }
        cx.notify();
      }
      InputEvent::PressEnter { .. } | InputEvent::Blur => {
        this.apply_ignored(input, cx);
      }
      InputEvent::Focus => {}
    })
    .detach();
    let problem = None;
    self.ignored_fields.push(IgnoredField { input, rule, problem });
    cx.notify();
  }

  /// Ignores what the field says now, instead of what it said before. Returns whether it could.
  fn apply_ignored(&mut self, input: &Entity<InputState>, cx: &mut Context<Self>) -> bool {
    let typed = ignored::tidy(&input.read(cx).value());
    let new = (!typed.is_empty()).then_some(typed);
    let is_taken = |field: &IgnoredField| field.input != *input && field.rule.is_some() && field.rule == new;
    let is_taken = self.ignored_fields.iter().any(is_taken);
    let Some(field) = self.ignored_fields.iter_mut().find(|field| field.input == *input) else {
      return true;
    };
    if field.rule == new {
      field.problem = None;
      return true;
    }
    field.problem = match &new {
      Some(_) if is_taken => Some("that's ignored already".into()),
      Some(rule) => self.library.read(cx).why_not_ignore(rule),
      None => None,
    };
    let can = field.problem.is_none();
    if can {
      let old = std::mem::replace(&mut field.rule, new.clone());
      self.library.update(cx, |library, cx| {
        if let Some(old) = old {
          library.stop_ignoring(&old, cx);
        }
        if let Some(new) = new {
          library.ignore(new, cx);
        }
      });
    }
    cx.notify();
    can
  }

  pub(super) fn remove_ignored_field(&mut self, input: &Entity<InputState>, cx: &mut Context<Self>) {
    let Some(index) = self.ignored_fields.iter().position(|field| field.input == *input) else {
      return;
    };
    if let Some(rule) = self.ignored_fields.remove(index).rule {
      self.library.update(cx, |library, cx| library.stop_ignoring(&rule, cx));
    }
    cx.notify();
  }

  fn choose_ignored(&mut self, input: Entity<InputState>, window: &mut Window, cx: &mut Context<Self>) {
    let chosen = cx.prompt_for_paths(PathPromptOptions {
      files: false,
      directories: true,
      multiple: false,
      prompt: Some("Ignore".into()),
    });
    cx.spawn_in(window, async move |this, cx| {
      let Ok(Ok(Some(paths))) = chosen.await else { return };
      let Some(folder) = paths.first().map(|path| from_home(&path.to_string_lossy())) else {
        return;
      };
      let _ = this.update_in(cx, |this, window, cx| {
        input.update(cx, |input, cx| input.set_value(folder, window, cx));
        this.apply_ignored(&input, cx);
      });
    })
    .detach();
  }

  /// Closes the dialog, unless something in it can't be ignored. Return in a field only applies that.
  pub(super) fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    let inputs: Vec<_> = self.ignored_fields.iter().map(|field| field.input.clone()).collect();
    let is_typing = inputs.iter().any(|input| input.focus_handle(cx).is_focused(window));
    let mut can_close = true;
    for input in &inputs {
      can_close &= self.apply_ignored(input, cx);
    }
    if can_close && !is_typing {
      self.close_dialog(window, cx);
    } else if can_close {
      window.focus(&self.dialog_focus, cx);
    }
  }

  fn ignored_field(&self, index: usize, field: &IgnoredField, window: &Window, cx: &mut Context<Self>) -> Div {
    let input = &field.input;
    let is_focused = input.focus_handle(cx).is_focused(window);
    let edge = match (&field.problem, is_focused) {
      (Some(_), _) => AMBER,
      (None, true) => BLUE,
      (None, false) => EDGE,
    };
    let choose = input.read(cx).value().is_empty().then(|| {
      let input = input.clone();
      div()
        .id(("choose-ignored", index))
        .flex_none()
        .px(px(6.0))
        .child(icon("icons/folder.svg"))
        .tooltip(label("choose a folder"))
        .on_click(cx.listener(move |this, _, window, cx| this.choose_ignored(input.clone(), window, cx)))
    });
    let remove = div()
      .id(("stop-ignoring", index))
      .flex_none()
      .px(px(6.0))
      .text_color(rgb(DIM))
      .hover(|cross| cross.text_color(rgb(BLUE)))
      .child("×")
      .tooltip(label("stop ignoring"))
      .on_click(cx.listener({
        let input = input.clone();
        move |this, _, _, cx| this.remove_ignored_field(&input, cx)
      }));
    let text = div()
      .flex_1()
      .min_w_0()
      .h(px(24.0))
      .flex()
      .items_center()
      .border_1()
      .border_color(rgb(edge))
      .child(
        div()
          .flex_1()
          .min_w_0()
          .child(Input::new(input).xsmall().appearance(false)),
      )
      .children(choose);
    div()
      .flex_none()
      .flex()
      .items_center()
      .gap(px(4.0))
      .child(text)
      .child(remove)
  }

  pub(super) fn settings_dialog(&self, window: &Window, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
    if !self.settings_open {
      return None;
    }
    let library = self.library.read(cx);
    let settings = library.settings();
    let (pause, watch, check_hours) = (settings.pause_in_low_power, settings.watch, settings.check_hours);
    let note = if library.is_busy() {
      library.status()
    } else {
      let checked = library.checked().and_then(|checked| checked.elapsed().ok());
      checked.map_or("not yet".into(), ago)
    };
    let heading = |text: &'static str| div().flex_1().child(text);
    let watching = wide_row("when photos change").children(
      [("check right away", true), ("wait for the next check", false)].map(|(label, on)| {
        choice(label, label, watch == on).on_click(cx.listener(move |this, _, _, cx| {
          this.library.update(cx, |library, cx| library.set_watch(on, cx));
        }))
      }),
    );
    let checks = wide_row("check everything").children(CHECKS.map(|(label, hours)| {
      choice(label, label, check_hours == hours).on_click(cx.listener(move |this, _, _, cx| {
        this
          .library
          .update(cx, |library, cx| library.set_check_hours(hours, cx));
      }))
    }));
    let power = wide_row("in low power mode").children([("pause", true), ("keep going", false)].map(|(label, on)| {
      choice(label, label, pause == on).on_click(cx.listener(move |this, _, _, cx| {
        this
          .library
          .update(cx, |library, cx| library.set_pause_in_low_power(on, cx));
      }))
    }));
    let checked = wide_row("last checked")
      .child(div().flex_1().min_w_0().truncate().child(note))
      .child(
        button("update-now", "check now").on_click(cx.listener(|this, _, _, cx| {
          this.library.update(cx, |library, cx| library.update_index(cx));
        })),
      );
    let ignored = div()
      .flex()
      .items_center()
      .pt(px(8.0))
      .child(heading("folders and files to leave out"))
      .child(
        div()
          .id("add-ignored")
          .px(px(6.0))
          .text_color(rgb(DIM))
          .hover(|plus| plus.text_color(rgb(BLUE)))
          .child("+")
          .tooltip(label("leave out something else"))
          .on_click(cx.listener(|this, _, window, cx| {
            this.add_ignored_field(None, window, cx);
            this.focus_ignored(this.ignored_fields.len() - 1, window, cx);
            this.ignored_scroll.scroll_to_bottom();
          })),
      );
    let fields: Vec<Div> = self
      .ignored_fields
      .iter()
      .enumerate()
      .map(|(index, field)| self.ignored_field(index, field, window, cx))
      .collect();
    let list = div()
      .id("ignored-list")
      .track_scroll(&self.ignored_scroll)
      // As high with few of them, so that the dialog doesn't jump. A cut off one shows that there are more.
      .h(px(94.0))
      .flex()
      .flex_col()
      .gap(px(4.0))
      .overflow_y_scroll()
      .children(fields);
    let problem = self.ignored_fields.iter().find_map(|field| field.problem.clone());
    let hint = div()
      .truncate()
      .text_color(rgb(if problem.is_some() { AMBER } else { DIM }))
      .child(problem.unwrap_or_else(|| PATTERNS.into()));
    let buttons = last_row(String::new()).child(button("close-settings", "done").border_color(rgb(BLUE)).on_click(
      cx.listener(|this, _, window, cx| {
        window.focus(&this.dialog_focus, cx);
        this.close_settings(window, cx);
      }),
    ));
    let lines = vec![
      heading("looking for new, changed and deleted photos").into_any_element(),
      watching.into_any_element(),
      checks.into_any_element(),
      power.into_any_element(),
      checked.into_any_element(),
      ignored.into_any_element(),
      hint.into_any_element(),
      list.into_any_element(),
      buttons.into_any_element(),
    ];
    Some(self.dialog(520.0, lines, Self::close_settings, cx))
  }

  /// What the fields say, and how many of them can't be ignored.
  #[cfg(test)]
  pub(super) fn ignored_state(&self, cx: &App) -> (Vec<String>, usize) {
    let fields = self.ignored_fields.iter();
    let texts = fields.map(|field| field.input.read(cx).value().to_string()).collect();
    let problems = self.ignored_fields.iter().filter(|field| field.problem.is_some());
    (texts, problems.count())
  }

  pub(super) fn focus_ignored(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
    if let Some(field) = self.ignored_fields.get(index) {
      field.input.update(cx, |input, cx| input.focus(window, cx));
    }
  }
}
