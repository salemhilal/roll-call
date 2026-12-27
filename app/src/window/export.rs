//! The dialog that asks what to export photos as.

use super::dialog::{choice, last_row, row};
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
    window.focus(&self.dialog_focus, cx);
    cx.notify();
  }

  /// Asks where to, and exports.
  fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    let Some(gallery) = self.exporting.take() else { return };
    self.close_dialog(window, cx);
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
      let turned = count(&|photo| library.turns(photo) != Turns::Zero);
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
    let formats = row("format").children([("jpeg", true), ("originals", false)].map(|(label, jpeg)| {
      choice(label, label, options.jpeg == jpeg).on_click(cx.listener(move |this, _, _, cx| {
        let options = Options { jpeg, ..options };
        this.library.update(cx, |library, cx| library.set_export(options, cx));
      }))
    }));
    let sizes = options.jpeg.then(|| {
      row("longest side").children(LONGEST.map(|(label, longest)| {
        choice(label, label, options.longest == longest).on_click(cx.listener(move |this, _, _, cx| {
          let options = Options { longest, ..options };
          this.library.update(cx, |library, cx| library.set_export(options, cx));
        }))
      }))
    });
    let note = self.export_note(&gallery.photos, options, cx).unwrap_or_default();
    let title = div()
      .flex()
      .gap(px(8.0))
      .pb(px(4.0))
      .child(div().min_w_0().truncate().child(gallery.name.clone()))
      .child(
        div()
          .flex_none()
          .text_color(rgb(DIM))
          .child(gallery.photos.len().to_string()),
      );
    let buttons = last_row(note)
      .child(
        button("cancel-export", "cancel").on_click(cx.listener(|this, _, window, cx| this.close_dialog(window, cx))),
      )
      .child(
        button("start-export", "export…")
          .border_color(rgb(BLUE))
          .on_click(cx.listener(|this, _, window, cx| this.export(window, cx))),
      );
    let lines = vec![
      title.into_any_element(),
      formats.into_any_element(),
      // Its place stays, so that the dialog doesn't jump.
      div().h(px(24.0)).children(sizes).into_any_element(),
      buttons.into_any_element(),
    ];
    Some(self.dialog(lines, Self::export, cx))
  }
}
