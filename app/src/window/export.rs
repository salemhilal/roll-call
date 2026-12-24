//! The dialog that asks what to export photos as.

use super::*;
use crate::export::Options;

/// The longest sides offered, in pixels. Any other can be set in settings.json.
const LONGEST: [(&str, Option<usize>); 4] = [
  ("1600", Some(1600)),
  ("2048", Some(2048)),
  ("3000", Some(3000)),
  ("full", None),
];

impl SearchWindow {
  pub(super) fn export_gallery(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
    if let Some(gallery) = self.library.read(cx).collections.galleries.get(index).cloned() {
      self.open_export(gallery, window, cx);
    }
  }

  pub(super) fn open_export(&mut self, gallery: Gallery, window: &mut Window, cx: &mut Context<Self>) {
    if gallery.photos.is_empty() {
      return;
    }
    // To say which are smaller than asked for.
    self.library.update(cx, |library, _| library.measure(&gallery.photos));
    self.exporting = Some(gallery);
    window.focus(&self.export_focus, cx);
    cx.notify();
  }

  fn close_export(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Gallery> {
    window.focus(&self.photos_focus, cx);
    cx.notify();
    self.exporting.take()
  }

  /// Asks where to, and exports.
  fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    let Some(gallery) = self.close_export(window, cx) else {
      return;
    };
    let name = gallery.name.replace(['/', ':'], "-");
    let chosen = cx.prompt_for_new_path(&std::env::home_dir().unwrap_or_default(), Some(&name));
    let library = self.library.clone();
    cx.spawn(async move |_, cx| {
      if let Ok(Ok(Some(folder))) = chosen.await {
        library.update(cx, |library, cx| library.export(&gallery.photos, folder, cx));
      }
    })
    .detach();
  }

  /// What the choice does to some of the photos that may not be expected.
  fn export_note(&self, photos: &[String], options: Options, cx: &App) -> Option<String> {
    let library = self.library.read(cx);
    let count = |is: &dyn Fn(&String) -> bool| photos.iter().filter(|photo| is(photo)).count();
    if !options.jpeg {
      let turned = count(&|photo| library.turns(photo) > 0);
      return (turned > 0).then(|| format!("{turned} rotated here, not in the file"));
    }
    let longest = options.longest?;
    let smaller = count(&|photo| {
      library
        .size(photo)
        .is_some_and(|(width, height)| (width.max(height) as usize) < longest)
    });
    (smaller > 0).then(|| format!("{smaller} smaller, not enlarged"))
  }

  pub(super) fn export_dialog(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
    let gallery = self.exporting.as_ref()?;
    let options = self.library.read(cx).settings().export;
    let choice = |id: &'static str, label: &'static str, chosen: bool, choose: Options, cx: &mut Context<Self>| {
      button(id, label)
        .when(chosen, |button| button.border_color(rgb(BLUE)).bg(rgb(BLUE_BACK)))
        .on_click(cx.listener(move |this, _, _, cx| {
          this.library.update(cx, |library, cx| library.set_export(choose, cx));
        }))
    };
    let row = |name: &'static str| {
      div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(div().w(px(84.0)).flex_none().text_color(rgb(DIM)).child(name))
    };
    let formats = row("format")
      .child(choice(
        "as-jpeg",
        "jpeg",
        options.jpeg,
        Options { jpeg: true, ..options },
        cx,
      ))
      .child(choice(
        "as-originals",
        "originals",
        !options.jpeg,
        Options { jpeg: false, ..options },
        cx,
      ));
    let sizes = options.jpeg.then(|| {
      row("longest side").children(LONGEST.map(|(label, longest)| {
        choice(
          label,
          label,
          options.longest == longest,
          Options { longest, ..options },
          cx,
        )
      }))
    });
    let note = self.export_note(&gallery.photos, options, cx).unwrap_or_default();
    let panel = div()
      .id("export-dialog")
      .occlude()
      .w(px(380.0))
      .flex()
      .flex_col()
      .gap(px(10.0))
      .p(px(16.0))
      .border_1()
      .border_color(rgb(EDGE))
      .bg(rgb(PANEL))
      // Not also a click beside it.
      .on_click(|_, _, cx| cx.stop_propagation())
      .child(
        div()
          .flex()
          .gap(px(8.0))
          .pb(px(4.0))
          .child(div().min_w_0().truncate().child(gallery.name.clone()))
          .child(
            div()
              .flex_none()
              .text_color(rgb(DIM))
              .child(gallery.photos.len().to_string()),
          ),
      )
      .child(formats)
      // Its place stays, so that the dialog doesn't jump.
      .child(div().h(px(24.0)).children(sizes))
      .child(
        div()
          .flex()
          .items_center()
          .gap(px(8.0))
          .pt(px(4.0))
          .child(div().flex_1().min_w_0().truncate().text_color(rgb(DIM)).child(note))
          .child(
            button("cancel-export", "cancel").on_click(cx.listener(|this, _, window, cx| {
              this.close_export(window, cx);
            })),
          )
          .child(
            button("start-export", "export…")
              .border_color(rgb(BLUE))
              .on_click(cx.listener(|this, _, window, cx| this.export(window, cx))),
          ),
      );
    Some(
      div()
        .id("export-backdrop")
        .track_focus(&self.export_focus)
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgba(0x000000a0))
        .on_key_down(cx.listener(
          |this, event: &KeyDownEvent, window, cx| match event.keystroke.key.as_str() {
            "escape" => {
              this.close_export(window, cx);
            }
            "enter" => this.export(window, cx),
            _ => {}
          },
        ))
        .on_click(cx.listener(|this, _, window, cx| {
          this.close_export(window, cx);
        }))
        .child(panel),
    )
  }
}
