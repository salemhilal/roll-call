//! What the dialogs share: a panel over the darkened window, and rows of choices.

use super::*;

/// One of several choices, of which one is chosen.
pub fn choice(id: &'static str, label: &'static str, chosen: bool) -> Stateful<Div> {
  button(id, label).when(chosen, |button| button.border_color(rgb(BLUE)).bg(rgb(BLUE_BACK)))
}

/// A line of the dialog, with its name before what's added to it.
pub fn row(name: &'static str) -> Div {
  named_row(name, 84.0)
}

fn named_row(name: &'static str, width: f32) -> Div {
  div()
    .h(px(24.0))
    .flex()
    .items_center()
    .gap(px(6.0))
    .child(div().w(px(width)).flex_none().text_color(rgb(DIM)).child(name))
}

/// The same, for longer names.
pub fn wide_row(name: &'static str) -> Div {
  named_row(name, 122.0)
}

/// The buttons at the bottom, after something to know.
pub fn last_row(note: String) -> Div {
  div()
    .flex()
    .items_center()
    .gap(px(8.0))
    .pt(px(4.0))
    .child(div().flex_1().min_w_0().truncate().text_color(rgb(DIM)).child(note))
}

impl SearchWindow {
  pub(super) fn close_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    self.exporting = None;
    self.settings_open = false;
    self.ignored_fields.clear();
    window.focus(&self.photos_focus, cx);
    cx.notify();
  }

  /// The dialog with these lines, this wide. Escape or a click beside it closes it, and Return does what `confirm` does.
  pub(super) fn dialog(
    &self,
    width: f32,
    lines: Vec<AnyElement>,
    confirm: fn(&mut Self, &mut Window, &mut Context<Self>),
    cx: &mut Context<Self>,
  ) -> impl IntoElement + use<> {
    let panel = div()
      .id("dialog")
      .occlude()
      .w(px(width))
      .flex()
      .flex_col()
      .gap(px(10.0))
      .p(px(16.0))
      .border_1()
      .border_color(rgb(EDGE))
      .bg(rgb(PANEL))
      // Not also a click beside it.
      .on_click(|_, _, cx| cx.stop_propagation())
      .children(lines);
    div()
      .id("dialog-backdrop")
      .track_focus(&self.dialog_focus)
      .absolute()
      .inset_0()
      .occlude()
      .flex()
      .items_center()
      .justify_center()
      .bg(rgba(0x000000a0))
      .on_key_down(cx.listener(
        move |this, event: &KeyDownEvent, window, cx| match event.keystroke.key.as_str() {
          "escape" => this.close_dialog(window, cx),
          "enter" => confirm(this, window, cx),
          _ => {}
        },
      ))
      .on_click(cx.listener(|this, _, window, cx| this.close_dialog(window, cx)))
      .child(panel)
  }
}
