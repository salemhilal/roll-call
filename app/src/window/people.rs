//! The people in the photos: a pane with a face of each, to give them names, and the photos of one of them.

use super::*;
use crate::people::{Person, Portrait};
use crate::style::SMALL;

/// How wide and tall a face is, and how much room there is for the name below it.
const FACE: f32 = 104.0;
const BELOW: f32 = 42.0;
const GAP: f32 = 16.0;
/// The line between people with names and those without.
const HEADING: f32 = 40.0;

/// Giving a person a name.
pub(super) struct Naming {
  /// One of their faces.
  face: FaceId,
  input: Entity<InputState>,
  /// Which choice Return takes, if someone picked one with the arrows.
  picked: Option<usize>,
}

/// A name that a person can get.
#[derive(Clone, Debug, PartialEq)]
enum Choice {
  /// They're this person too.
  Known(Portrait, String, usize),
  /// Nobody has it.
  New(String),
}

impl Choice {
  fn name(&self) -> &str {
    match self {
      Choice::Known(_, name, _) | Choice::New(name) => name,
    }
  }
}

/// Where the faces are: rows of them, first of people with names, and then of the others below a line.
struct Rows {
  columns: usize,
  named: usize,
}

impl Rows {
  fn new(width: f32, named: usize) -> Self {
    let columns = ((width - GAP) / (FACE + GAP)).floor().max(1.0) as usize;
    Rows { columns, named }
  }

  /// Where the line is, or the end if everyone has a name.
  fn heading(&self) -> f32 {
    GAP + self.named.div_ceil(self.columns) as f32 * (FACE + BELOW)
  }

  /// The left and top of someone's face.
  fn place(&self, index: usize) -> (f32, f32) {
    let (index, top) = match index.checked_sub(self.named) {
      Some(index) => (index, self.heading() + HEADING),
      None => (index, GAP),
    };
    let (row, column) = (index / self.columns, index % self.columns);
    (GAP + column as f32 * (FACE + GAP), top + row as f32 * (FACE + BELOW))
  }
}

/// How many photos someone is in.
fn photos(count: usize) -> String {
  match count {
    1 => "1 photo".into(),
    count => format!("{count} photos"),
  }
}

impl SearchWindow {
  /// The person whose photos are shown.
  pub(super) fn shown_person<'a>(&self, cx: &'a App) -> Option<&'a Person> {
    match self.view {
      View::Person(face) => self.library.read(cx).people.of(face),
      _ => None,
    }
  }

  /// The people in the pane: a face of each, their names, and how many photos they're in.
  fn everyone(&self, cx: &App) -> Vec<(Portrait, Option<String>, usize)> {
    let people = self.library.read(cx).people.shown();
    people
      .map(|person| (person.face().clone(), person.name.clone(), person.photos.len()))
      .collect()
  }

  /// Shows the field for a person's name.
  pub(super) fn start_naming(&mut self, face: FaceId, window: &mut Window, cx: &mut Context<Self>) {
    let Some(person) = self.library.read(cx).people.of(face) else {
      return;
    };
    let name = person.name.clone().unwrap_or_default();
    let input = cx.new(|cx| InputState::new(window, cx).placeholder("name").default_value(name));
    cx.subscribe_in(&input, window, |this, input, event: &InputEvent, window, cx| {
      if this.naming_person.as_ref().is_none_or(|naming| naming.input != *input) {
        return;
      }
      match event {
        InputEvent::Change => {
          if let Some(naming) = &mut this.naming_person {
            naming.picked = None;
          }
          cx.notify();
        }
        InputEvent::PressEnter { .. } => this.finish_naming(None, window, cx),
        // Clicking somewhere else keeps what was typed, as in Finder.
        InputEvent::Blur if window.is_window_active() => {
          let typed = input.read(cx).value().trim().to_string();
          if !typed.is_empty() {
            this.give_name(Choice::New(typed), window, cx);
          }
          this.naming_person = None;
          cx.notify();
        }
        _ => {}
      }
    })
    .detach();
    input.update(cx, |input, cx| {
      input.focus(window, cx);
      input.select_all(window, cx);
    });
    self.naming_person = Some(Naming {
      face,
      input,
      picked: None,
    });
    cx.notify();
  }

  /// The names on offer: of people that fit what was typed, and what was typed, if it's nobody's yet.
  fn choices(&self, naming: &Naming, cx: &App) -> Vec<Choice> {
    let people = &self.library.read(cx).people;
    let own = people.of(naming.face).and_then(|person| person.name.as_deref());
    let typed = naming.input.read(cx).value().trim().to_string();
    let typed = if own == Some(typed.as_str()) { "" } else { &typed };
    let is_typed = |name: &str| name.to_lowercase() == typed.to_lowercase();
    let known = people.suggest(naming.face, typed).into_iter().filter_map(|person| {
      let name = person.name.clone()?;
      Some(Choice::Known(person.face().clone(), name, person.photos.len()))
    });
    let mut choices: Vec<Choice> = known.collect();
    if let Some(index) = choices.iter().position(|choice| is_typed(choice.name())) {
      choices[..=index].rotate_right(1);
    } else if !typed.is_empty() {
      // Someone who has a name already is more likely to get another than to be someone else.
      let index = if own.is_some() { 0 } else { choices.len() };
      choices.insert(index, Choice::New(typed.to_string()));
    }
    choices
  }

  /// Which of them Return takes. None unless something was typed.
  fn picked(&self, naming: &Naming, cx: &App) -> Option<usize> {
    let typed = naming.input.read(cx).value().trim().to_string();
    let person = self.library.read(cx).people.of(naming.face);
    let is_changed = !typed.is_empty() && person.is_some_and(|person| person.name.as_deref() != Some(typed.as_str()));
    naming.picked.or(is_changed.then_some(0))
  }

  /// Gives the person the name that was chosen, or that's picked. An empty field takes away the one they have.
  fn finish_naming(&mut self, chosen: Option<Choice>, window: &mut Window, cx: &mut Context<Self>) {
    let Some(naming) = &self.naming_person else { return };
    let picked = || {
      self
        .picked(naming, cx)
        .and_then(|index| self.choices(naming, cx).into_iter().nth(index))
    };
    if let Some(choice) = chosen.or_else(picked) {
      self.give_name(choice, window, cx);
    } else if naming.input.read(cx).value().trim().is_empty() {
      self.give_name(Choice::New(String::new()), window, cx);
    }
    self.naming_person = None;
    window.focus(&self.photos_focus, cx);
    cx.notify();
  }

  fn give_name(&mut self, choice: Choice, window: &mut Window, cx: &mut Context<Self>) {
    let Some(naming) = &self.naming_person else { return };
    let people = &self.library.read(cx).people;
    let Some(person) = people.of(naming.face).cloned() else {
      return;
    };
    let name = choice.name().to_string();
    if person.name.as_deref().unwrap_or_default() == name {
      return;
    }
    let is_known = people
      .shown()
      .filter_map(|other| other.name.as_ref())
      .any(|other| Some(other) != person.name.as_ref() && other.to_lowercase() == name.to_lowercase());
    let (true, Some(old)) = (is_known, &person.name) else {
      return self
        .library
        .update(cx, |library, cx| library.name_person(&person, &name, cx));
    };
    // Both have names, and nobody could tell them apart again.
    let answer = window.prompt(
      PromptLevel::Warning,
      &format!("Are “{old}” and “{name}” the same person?"),
      Some(&format!("“{name}” gets all of the photos of both.")),
      &["Same Person", "Cancel"],
      cx,
    );
    cx.spawn_in(window, async move |this, cx| {
      if answer.await == Ok(0) {
        let _ = this.update(cx, |this, cx| {
          this
            .library
            .update(cx, |library, cx| library.name_person(&person, &name, cx));
        });
      }
    })
    .detach();
  }

  /// Goes on to the next person without a name.
  fn name_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    let Some(naming) = &self.naming_person else { return };
    let face = naming.face;
    let everyone = self.everyone(cx);
    let people = &self.library.read(cx).people;
    let is_this = |portrait: &Portrait| {
      people
        .of(portrait.id)
        .is_some_and(|person| person.faces.iter().any(|other| other.id == face))
    };
    let next = everyone
      .iter()
      .skip_while(|(portrait, ..)| !is_this(portrait))
      .skip(1)
      .find(|(_, name, _)| name.is_none())
      .map(|(portrait, ..)| portrait.id);
    self.finish_naming(None, window, cx);
    if let (Some(next), View::People) = (next, self.view) {
      self.start_naming(next, window, cx);
    }
  }

  /// Says that the selected photos don't show this person.
  pub(super) fn deny_person(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    let photos: HashSet<PhotoPath> = self.targets(cx).into_iter().collect();
    let Some(person) = self.shown_person(cx).cloned() else {
      return;
    };
    if person.name.is_none() || photos.is_empty() {
      return;
    }
    let left = person.faces.iter().find(|face| !photos.contains(&face.photo));
    self.view = left.map_or(View::People, |face| View::Person(face.id));
    self
      .library
      .update(cx, |library, cx| library.deny_person(&person, &photos, cx));
    self.photos_removed(window, cx);
  }

  /// A person's name, which can be clicked to change it, or the field for that.
  pub(super) fn person_name(
    &self,
    face: FaceId,
    name: Option<&str>,
    window: &Window,
    cx: &mut Context<Self>,
  ) -> AnyElement {
    let people = &self.library.read(cx).people;
    let is_this = |naming: &&Naming| match (people.of(naming.face), people.of(face)) {
      (Some(a), Some(b)) => std::ptr::eq(a, b),
      _ => false,
    };
    let Some(naming) = self.naming_person.as_ref().filter(is_this) else {
      return div()
        .id(("name", face.0 as u64))
        .h(px(20.0))
        .flex()
        .items_center()
        .min_w_0()
        .cursor_text()
        .hover(|label| label.bg(rgb(HOVER)))
        .child(
          div()
            .min_w_0()
            .truncate()
            .text_color(rgb(if name.is_some() { INK } else { DIM }))
            .child(name.unwrap_or("add name").to_string()),
        )
        .on_click(cx.listener(move |this, _, window, cx| {
          cx.stop_propagation();
          this.start_naming(face, window, cx);
        }))
        .into_any_element();
    };
    let (choices, picked) = (self.choices(naming, cx), self.picked(naming, cx));
    let count = choices.len();
    let is_focused = naming.input.focus_handle(cx).is_focused(window);
    let list = (count > 0 && is_focused).then(|| self.name_choices(choices, picked, cx));
    div()
      .h(px(20.0))
      .relative()
      .border_1()
      .border_color(rgb(BLUE))
      .bg(rgb(BACK))
      .flex()
      .items_center()
      .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
        let picked = this.naming_person.as_ref().and_then(|naming| this.picked(naming, cx));
        let next = match event.keystroke.key.as_str() {
          "down" => picked.map_or(0, |picked| picked + 1).min(count.saturating_sub(1)),
          "up" => picked.unwrap_or(0).saturating_sub(1),
          "tab" => {
            cx.stop_propagation();
            window.prevent_default();
            return this.name_next(window, cx);
          }
          "escape" => {
            cx.stop_propagation();
            this.naming_person = None;
            window.focus(&this.photos_focus, cx);
            return cx.notify();
          }
          _ => return,
        };
        cx.stop_propagation();
        if let Some(naming) = &mut this.naming_person {
          naming.picked = (count > 0).then_some(next);
        }
        cx.notify();
      }))
      .child(
        div()
          .flex_1()
          .min_w_0()
          .child(Input::new(&naming.input).xsmall().appearance(false)),
      )
      .children(list)
      .into_any_element()
  }

  /// The list below the field.
  fn name_choices(
    &self,
    choices: Vec<Choice>,
    picked: Option<usize>,
    cx: &mut Context<Self>,
  ) -> impl IntoElement + use<> {
    let mut lines = Vec::new();
    for (index, choice) in choices.into_iter().enumerate() {
      let before = match &choice {
        Choice::Known(portrait, ..) => self.face(portrait, 20.0, cx).into_any_element(),
        Choice::New(_) => div()
          .size(px(20.0))
          .flex_none()
          .flex()
          .items_center()
          .justify_center()
          .text_color(rgb(DIM))
          .child("+")
          .into_any_element(),
      };
      let after = match &choice {
        Choice::Known(_, _, count) => count.to_string(),
        Choice::New(_) => "new".into(),
      };
      let line = div()
        .id(index)
        .h(px(24.0))
        .px(px(4.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .when(picked == Some(index), |line| line.bg(rgb(BLUE_BACK)))
        .hover(|line| line.bg(rgb(HOVER)))
        .child(before)
        .child(div().flex_1().min_w_0().truncate().child(choice.name().to_string()))
        .child(div().flex_none().text_color(rgb(DIM)).child(after))
        // Before the field loses the focus, which keeps only what was typed.
        .on_mouse_down(
          MouseButton::Left,
          cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            window.prevent_default();
            this.finish_naming(Some(choice.clone()), window, cx);
          }),
        );
      lines.push(line);
    }
    let list = div()
      .id("names")
      .occlude()
      .w(px(200.0))
      .p(px(3.0))
      .border_1()
      .border_color(rgb(EDGE))
      .bg(rgb(PANEL))
      .children(lines);
    div()
      .absolute()
      .left(px(-1.0))
      .top(px(22.0))
      .child(deferred(anchored().snap_to_window_with_margin(px(8.0)).child(list)).with_priority(1))
  }

  /// The picture of a face, once it's there.
  fn face(&self, portrait: &Portrait, side: f32, cx: &mut Context<Self>) -> Div {
    let image = self.library.update(cx, |library, cx| library.portrait(portrait, cx));
    div()
      .flex_none()
      .size(px(side))
      .bg(rgb(PANEL))
      .children(image.map(|image| img(image).size_full().object_fit(ObjectFit::Cover)))
  }

  /// The pane with everyone's face.
  pub(super) fn people_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
    let everyone = self.everyone(cx);
    let named = everyone.iter().filter(|(_, name, _)| name.is_some()).count();
    let rows = Rows::new(f32::from(window.viewport_size().width) - SIDEBAR, named);
    let scrolled = -f32::from(self.people_scroll.offset().y);
    let height = f32::from(window.viewport_size().height);
    let end = everyone
      .len()
      .checked_sub(1)
      .map_or(0.0, |last| rows.place(last).1 + FACE + BELOW + GAP);
    let is_near = |top: f32| top + FACE + BELOW > scrolled - 200.0 && top < scrolled + height + 200.0;
    let mut tiles = Vec::new();
    for (index, (portrait, name, count)) in everyone.iter().enumerate() {
      let (left, top) = rows.place(index);
      if !is_near(top) {
        continue;
      }
      let id = portrait.id;
      let tile = div()
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(FACE))
        .flex()
        .flex_col()
        .child(
          self
            .face(portrait, FACE, cx)
            .id(("face", id.0 as u64))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| {
              this.show(View::Person(id), cx);
              window.focus(&this.photos_focus, cx);
            })),
        )
        .child(self.person_name(id, name.as_deref(), window, cx))
        .child(div().text_size(SMALL).text_color(rgb(DIM)).child(photos(*count)));
      tiles.push(tile);
    }
    let heading = (everyone.len() > named).then(|| {
      div()
        .absolute()
        .left(px(GAP))
        .top(px(rows.heading() + 12.0))
        .text_color(rgb(DIM))
        .child("who are they?")
    });
    div()
      .id("people-pane")
      .track_focus(&self.photos_focus)
      .flex_1()
      .min_h_0()
      .overflow_y_scroll()
      .track_scroll(&self.people_scroll)
      .child(if everyone.is_empty() {
        div()
          .size_full()
          .flex()
          .items_center()
          .justify_center()
          .child(self.empty(cx))
      } else {
        div().relative().w_full().h(px(end)).children(heading).children(tiles)
      })
      .into_any_element()
  }
}

#[cfg(test)]
mod tests {
  use core::prelude::v1::test;

  use super::*;

  #[test]
  fn people_without_names_come_below_a_line() {
    let rows = Rows::new(3.0 * (FACE + GAP) + GAP + 5.0, 4);
    assert_eq!(rows.columns, 3);
    assert_eq!(rows.place(0), (GAP, GAP));
    assert_eq!(rows.place(3), (GAP, GAP + FACE + BELOW));
    let below = GAP + 2.0 * (FACE + BELOW) + HEADING;
    assert_eq!(rows.place(4), (GAP, below));
    assert_eq!(rows.place(8), (GAP + FACE + GAP, below + FACE + BELOW));
    // However narrow it is.
    assert_eq!(Rows::new(20.0, 0).place(1), (GAP, GAP + HEADING + FACE + BELOW));
  }
}
