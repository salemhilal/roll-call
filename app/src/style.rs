//! How the window looks: one size of a monospaced font, thin lines, and few colors. Blue is what's selected, checked
//! or focused, amber is work in progress or a problem, and the rest is gray, so that the photos stand out. Buttons are
//! gray too, and white when they're on.

use std::borrow::Cow;

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

pub const BACK: u32 = 0x0b0c0e;
pub const PANEL: u32 = 0x0e1012;
pub const HOVER: u32 = 0x171a1e;
pub const LINE: u32 = 0x22262b;
/// Around what can be clicked.
pub const EDGE: u32 = 0x363c44;
/// Around an empty checkbox, which has to be seen on its own.
const BOX: u32 = 0x626b76;
pub const INK: u32 = 0xd3d7dc;
pub const DIM: u32 = 0x868e98;
pub const BLUE: u32 = 0x4d8dff;
/// Behind a button that's on.
pub const ON_BACK: u32 = LINE;
/// Behind what's selected.
pub const BLUE_BACK: u32 = 0x14213a;
pub const AMBER: u32 = 0xe0a84a;

pub const FONT: &str = "Iosevka";
pub const FONT_FILE: &[u8] = include_bytes!("../fonts/Iosevka-Regular.ttf");
pub const TEXT: Pixels = px(12.0);
/// For photos' names.
pub const SMALL: Pixels = px(11.0);

/// Sets up the font, and the colors of the text fields.
pub fn init(cx: &mut App) {
  let font = Cow::Borrowed(FONT_FILE);
  if let Err(error) = cx.text_system().add_fonts(vec![font]) {
    eprintln!("couldn't load the font: {error:#}");
  }
  Theme::change(ThemeMode::Dark, None, cx);
  let theme = Theme::global_mut(cx);
  theme.font_family = FONT.into();
  theme.font_size = TEXT;
  theme.radius = px(0.0);
  theme.radius_lg = px(0.0);
  theme.caret = rgb(BLUE).into();
  theme.foreground = rgb(INK).into();
  theme.muted_foreground = rgb(DIM).into();
}

/// The box of a checkbox. What's around it is clicked.
pub fn check(checked: bool) -> Div {
  check_in(BLUE, checked)
}

fn check_in(color: u32, checked: bool) -> Div {
  div()
    .flex_none()
    .size(px(11.0))
    .border_1()
    .border_color(rgb(if checked { color } else { BOX }))
    .when(checked, |check| check.bg(rgb(color)).child(tick(px(9.0))))
}

pub fn tick(size: Pixels) -> impl IntoElement {
  canvas(
    |_, _, _| (),
    |bounds, _, window, _| {
      let at = |x: f32, y: f32| bounds.origin + point(bounds.size.width * x, bounds.size.height * y);
      let mut path = PathBuilder::stroke(px(1.5));
      path.move_to(at(0.17, 0.52));
      path.line_to(at(0.4, 0.76));
      path.line_to(at(0.84, 0.25));
      if let Ok(path) = path.build() {
        window.paint_path(path, rgb(BACK));
      }
    },
  )
  .size(size)
}

pub fn button(id: &'static str, label: impl Into<SharedString>) -> Stateful<Div> {
  div()
    .id(id)
    .flex_none()
    .h(px(24.0))
    .flex()
    .items_center()
    .gap(px(7.0))
    .px(px(9.0))
    .border_1()
    .border_color(rgb(EDGE))
    .hover(|button| button.bg(rgb(HOVER)))
    .active(|button| button.border_color(rgb(INK)))
    .child(label.into())
}

/// A button that's on or off, with a box that says so.
pub fn switch(id: &'static str, label: &'static str, on: bool) -> Stateful<Div> {
  button(id, label).flex_row_reverse().child(check_in(INK, on))
}

/// A key to press.
pub fn key(key: &'static str) -> Div {
  div()
    .flex_none()
    .px(px(4.0))
    .border_1()
    .border_color(rgb(EDGE))
    .text_color(rgb(INK))
    .child(key)
}
