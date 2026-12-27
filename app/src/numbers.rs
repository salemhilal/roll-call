//! Numbers that tell the last request of a kind from those before it. Each kind has a type of its own, so that a
//! search isn't taken for a copy.

macro_rules! numbers {
  ($($(#[$doc:meta])* $name:ident)*) => {$(
    $(#[$doc])*
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct $name(u64);

    impl $name {
      /// Moves on to the next, and returns it. The first is after the default, which no request has.
      pub fn advance(&mut self) -> Self {
        self.0 += 1;
        *self
      }
    }
  )*};
}

numbers! {
  /// Of a search.
  SearchNumber
  /// Of having Selects or a gallery grouped.
  GroupingNumber
  /// Of copying photos to the clipboard.
  CopyNumber
  /// Of turning photos.
  TurnNumber
  /// Of a drop of photos that another app promised.
  DropNumber
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn each_request_has_another_number() {
    let mut last = SearchNumber::default();
    let first = last.advance();
    assert_eq!(first, last);
    assert_ne!(first, SearchNumber::default());
    assert_ne!(last.advance(), first);
  }
}
