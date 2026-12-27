//! The panel that sets how results are grouped: for each layer what photos are compared by, and how alike they are.

use super::*;
use crate::group::{LAYERS, Likeness, PERCENTS, PRESETS};
use crate::style::SMALL;

const WIDTH: f32 = 520.0;
/// The width of the line that a range is set on.
const TRACK: f32 = 390.0;
const KNOB: f32 = 6.0;
const EXAMPLE: f32 = 54.0;
/// In a window narrower than this, the button doesn't say how results are grouped.
const NARROW: f32 = 1240.0;

#[derive(Default)]
pub struct Grouping {
  pub is_open: bool,
  /// Where the button is, which the panel is under.
  button: Rc<Cell<Bounds<Pixels>>>,
  tracks: [Rc<Cell<Bounds<Pixels>>>; LAYERS],
  /// The layer whose range is being dragged, and whether it's the upper end.
  dragging: Option<(usize, bool)>,
}

#[cfg(test)]
impl Grouping {
  pub fn button_place(&self) -> Point<Pixels> {
    self.button.get().center()
  }

  pub fn panel_place(&self) -> (Pixels, Pixels) {
    let track = self.tracks[0].get().origin;
    (track.x - px(24.0), track.y - px(50.0))
  }

  pub fn on_track(&self, layer: usize, percent: u8) -> Point<Pixels> {
    self.tracks[layer].get().origin + point(px(TRACK * part(percent)), px(11.0))
  }
}

/// Where a percentage is on the line, from 0 to 1.
fn part(percent: u8) -> f32 {
  let (first, last) = (f32::from(*PERCENTS.start()), f32::from(*PERCENTS.end()));
  (f32::from(percent) - first) / (last - first)
}

impl SearchWindow {
  /// What's set with a click is saved at once.
  pub(super) fn set_layer(&mut self, index: usize, layer: Layer, cx: &mut Context<Self>) {
    self.change_search(cx, |settings| {
      if let Some(old) = settings.layers.get_mut(index) {
        *old = layer;
      }
    });
  }

  pub(super) fn grouping_button(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
    let layers = &self.library.read(cx).settings().layers;
    let is_on = !layers.is_empty();
    let names: Vec<String> = layers.iter().map(Layer::name).collect();
    let text = if is_on && f32::from(window.viewport_size().width) >= NARROW {
      format!("group: {} ▾", names.join(" + "))
    } else {
      "group ▾".into()
    };
    let place = self.grouping.button.clone();
    button("group", text)
      .relative()
      .when(is_on, |button| button.border_color(rgb(BLUE)))
      .when(self.grouping.is_open, |button| button.bg(rgb(BLUE_BACK)))
      .child(
        canvas(move |bounds, _, _| place.set(bounds), |_, _, _, _| {})
          .absolute()
          .inset_0(),
      )
      .on_click(cx.listener(|this, _, window, cx| {
        this.grouping.is_open = true;
        // Someone who opens it for the first time wants groups.
        if this.library.read(cx).settings().layers.is_empty() {
          this.add_layer(cx);
        }
        window.focus(&this.dialog_focus, cx);
        cx.notify();
      }))
  }

  fn add_layer(&mut self, cx: &mut Context<Self>) {
    self.change_search(cx, |settings| settings.layers.push(Layer::next(settings.layers.len())));
  }

  pub(super) fn close_grouping(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    self.grouping.is_open = false;
    window.focus(&self.photos_focus, cx);
    cx.notify();
  }

  /// The pointer moved with the button down.
  pub(super) fn drag_range(&mut self, x: Pixels, cx: &mut Context<Self>) {
    let Some((index, is_most)) = self.grouping.dragging else {
      return;
    };
    let Some(mut layer) = self.library.read(cx).settings().layers.get(index).copied() else {
      return;
    };
    let along = f32::from(x - self.grouping.tracks[index].get().origin.x) / TRACK;
    let (first, last) = (*PERCENTS.start(), *PERCENTS.end());
    let percent = f32::from(first) + along.clamp(0.0, 1.0) * f32::from(last - first);
    let percent = percent.round() as u8;
    if is_most {
      layer.most = percent.max(layer.least + 1);
    } else {
      layer.least = percent.min(layer.most - 1);
    }
    self
      .library
      .update(cx, |library, cx| library.try_layer(index, layer, cx));
  }

  pub(super) fn end_range(&mut self, cx: &mut Context<Self>) {
    if self.grouping.dragging.take().is_some() {
      self.library.update(cx, |library, _| library.save_settings());
      cx.notify();
    }
  }

  fn presets_menu(index: usize, layer: Layer) -> NativeMenu {
    PRESETS.into_iter().fold(NativeMenu::new(), |menu, preset| {
      let new = Layer {
        by: layer.by,
        ..Layer::new(preset)
      };
      menu.menu_with_check(
        format!("{}   {}", preset.0, new.range()),
        new == layer,
        Box::new(SetLayer(index, new)),
      )
    })
  }

  /// The line with both ends of a range on it.
  fn range(&self, index: usize, layer: Layer, cx: &mut Context<Self>) -> impl IntoElement + use<> {
    let place = self.grouping.tracks[index].clone();
    let knob = |percent: u8| {
      div()
        .absolute()
        .left(px(TRACK * part(percent) - KNOB / 2.0))
        .top(px(4.0))
        .w(px(KNOB))
        .h(px(15.0))
        .bg(rgb(INK))
    };
    let ticks = PERCENTS.step_by(10).map(|percent| {
      div()
        .absolute()
        .left(px(TRACK * part(percent) - 15.0))
        .top(px(22.0))
        .w(px(30.0))
        .flex()
        .justify_center()
        .text_size(SMALL)
        .text_color(rgb(DIM))
        .child(percent.to_string())
    });
    div()
      .id(("range", index))
      .relative()
      .flex_none()
      .w(px(TRACK))
      .h(px(38.0))
      .cursor_pointer()
      .child(
        canvas(move |bounds, _, _| place.set(bounds), |_, _, _, _| {})
          .absolute()
          .size_full(),
      )
      .child(div().absolute().top(px(11.0)).w_full().h(px(1.0)).bg(rgb(EDGE)))
      .child(
        div()
          .absolute()
          .top(px(10.0))
          .left(px(TRACK * part(layer.least)))
          .w(px(TRACK * (part(layer.most) - part(layer.least))))
          .h(px(3.0))
          .bg(rgb(BLUE)),
      )
      .child(knob(layer.least))
      .child(knob(layer.most))
      .children(ticks)
      .on_mouse_down(
        MouseButton::Left,
        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
          let x = f32::from(event.position.x - this.grouping.tracks[index].get().origin.x);
          // Whichever end is nearer.
          let middle = TRACK * (part(layer.least) + part(layer.most)) / 2.0;
          this.grouping.dragging = Some((index, x > middle));
          this.drag_range(event.position.x, cx);
        }),
      )
  }

  /// Two results at each end of the range, which say more than a percentage.
  fn examples(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
    let examples = self
      .library
      .read(cx)
      .found(self.view == View::Search)
      .examples()
      .get(index)
      .cloned()
      .flatten();
    let mut pairs = Vec::new();
    for (percent, a, b) in examples.into_iter().flatten() {
      let images = [a, b].map(|photo| {
        let image = self.library.update(cx, |library, cx| library.small_image(&photo, cx));
        div()
          .size(px(EXAMPLE))
          .bg(rgb(HOVER))
          .overflow_hidden()
          .children(image.map(|image| img(image).size_full().object_fit(ObjectFit::Cover)))
      });
      pairs.push(
        div()
          .flex()
          .items_center()
          .gap(px(8.0))
          .child(div().flex().gap(px(2.0)).children(images))
          .child(format!("{percent}%")),
      );
    }
    // Its place stays, so that the panel doesn't jump.
    div().h(px(EXAMPLE)).flex().gap(px(28.0)).children(pairs)
  }

  fn layer(&self, index: usize, layer: Layer, count: String, cx: &mut Context<Self>) -> Div {
    let kinds = Likeness::ALL.map(|(by, name)| {
      let is_this = layer.by == by;
      div()
        .id((name, index))
        .h_full()
        .flex()
        .items_center()
        .px(px(9.0))
        .map(|kind| {
          if is_this {
            kind.bg(rgb(BLUE_BACK))
          } else {
            kind.text_color(rgb(DIM)).hover(|kind| kind.text_color(rgb(INK)))
          }
        })
        .child(name)
        .on_click(cx.listener(move |this, _, _, cx| this.set_layer(index, Layer { by, ..layer }, cx)))
    });
    let preset = div()
      .id(("preset", index))
      .w(px(130.0))
      .h(px(24.0))
      .flex_none()
      .flex()
      .items_center()
      .justify_between()
      .px(px(9.0))
      .border_1()
      .border_color(rgb(EDGE))
      .hover(|button| button.bg(rgb(HOVER)))
      .child(layer.preset().unwrap_or("custom"))
      .child("▾")
      .on_click(cx.listener(move |_, event: &ClickEvent, window, cx| {
        Self::presets_menu(index, layer).show(event.position(), window, cx);
      }));
    let remove = div()
      .id(("remove-layer", index))
      .flex_none()
      .px(px(4.0))
      .text_color(rgb(DIM))
      .hover(|cross| cross.text_color(rgb(BLUE)))
      .child("×")
      .tooltip(label("remove"))
      .on_click(cx.listener(move |this, _, _, cx| {
        this.change_search(cx, |settings| {
          if index < settings.layers.len() {
            settings.layers.remove(index);
          }
        });
      }));
    div()
      .flex()
      .flex_col()
      .gap(px(12.0))
      .px(px(16.0))
      .pt(px(14.0))
      .pb(px(16.0))
      .border_b_1()
      .border_color(rgb(LINE))
      .child(
        div()
          .flex()
          .items_center()
          .gap(px(10.0))
          .child(preset)
          .child(
            div()
              .flex_none()
              .h(px(24.0))
              .flex()
              .border_1()
              .border_color(rgb(EDGE))
              .children(kinds),
          )
          .child(
            div()
              .flex_1()
              .min_w_0()
              .flex()
              .justify_end()
              .text_color(rgb(DIM))
              .child(count),
          )
          .child(remove),
      )
      .child(
        div()
          .flex()
          .justify_between()
          .pl(px(8.0))
          .child(self.range(index, layer, cx))
          .child(div().flex_none().pt(px(3.0)).child(layer.range())),
      )
      .child(self.examples(index, cx))
  }

  pub(super) fn grouping_panel(&self, window: &Window, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
    if !self.grouping.is_open || self.viewing {
      return None;
    }
    let library = self.library.read(cx);
    let layers = library.settings().layers.clone();
    let counts = library.found(self.view == View::Search).count_groups();
    let counts = counts.map(|(stacks, groups)| {
      let counts = [(stacks, "stack"), (groups, "group")];
      counts.map(|(count, name)| format!("{count} {name}{}", if count == 1 { "" } else { "s" }))
    });
    let rows: Vec<Div> = layers
      .iter()
      .zip(counts.unwrap_or_default())
      .enumerate()
      .map(|(index, (layer, count))| self.layer(index, *layer, count, cx))
      .collect();
    let link = |id: &'static str, text: &'static str| {
      div()
        .id(id)
        .h_full()
        .flex()
        .items_center()
        .hover(|link| link.text_color(rgb(BLUE)))
        .child(text)
    };
    let below = self.grouping.button.get();
    let left = below.origin.x.min(window.viewport_size().width - px(WIDTH + 12.0));
    let panel = div()
      .id("grouping")
      .occlude()
      .absolute()
      .left(left)
      .top(below.bottom() + px(4.0))
      .w(px(WIDTH))
      .border_1()
      .border_color(rgb(EDGE))
      .bg(rgb(PANEL))
      .shadow_lg()
      // Not also a click beside it.
      .on_click(|_, _, cx| cx.stop_propagation())
      .children(rows)
      .child(
        div()
          .h(px(40.0))
          .flex()
          .items_center()
          .justify_between()
          .px(px(16.0))
          .child(div().h_full().when(layers.len() < LAYERS, |add| {
            add.child(link("add-layer", "+ add layer").on_click(cx.listener(|this, _, _, cx| this.add_layer(cx))))
          }))
          .child(
            link("stop-grouping", "stop grouping")
              .text_color(rgb(DIM))
              .on_click(cx.listener(|this, _, window, cx| {
                this.change_search(cx, |settings| settings.layers.clear());
                this.close_grouping(window, cx);
              })),
          ),
      );
    Some(
      div()
        .id("grouping-backdrop")
        .track_focus(&self.dialog_focus)
        .absolute()
        .inset_0()
        .occlude()
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
          if matches!(event.keystroke.key.as_str(), "escape" | "enter") {
            this.close_grouping(window, cx);
          }
        }))
        .on_click(cx.listener(|this, _, window, cx| this.close_grouping(window, cx)))
        .child(panel),
    )
  }
}
