//! How far photos are turned from the way their files have them.

use std::ops::{Add, Sub};

use serde::{Deserialize, Serialize};

/// Quarter turns clockwise. They're kept as a number, of which only what's left after whole turns counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "u8", into = "u8")]
pub enum Turns {
  #[default]
  Zero,
  Once,
  Twice,
  Thrice,
}

impl Turns {
  /// Each at the index that is its number.
  pub const ALL: [Turns; 4] = [Turns::Zero, Turns::Once, Turns::Twice, Turns::Thrice];

  /// Whether what was wide is tall.
  pub fn is_sideways(self) -> bool {
    matches!(self, Turns::Once | Turns::Thrice)
  }
}

impl From<u8> for Turns {
  fn from(number: u8) -> Self {
    Turns::ALL[usize::from(number % 4)]
  }
}

impl From<Turns> for u8 {
  fn from(turns: Turns) -> Self {
    turns as u8
  }
}

/// Turned this far, and then that much further.
impl Add for Turns {
  type Output = Turns;

  fn add(self, further: Turns) -> Turns {
    Turns::from(self as u8 + further as u8)
  }
}

/// How much further this is than that.
impl Sub for Turns {
  type Output = Turns;

  fn sub(self, from: Turns) -> Turns {
    Turns::from(self as u8 + 4 - from as u8)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn four_quarter_turns_are_none() {
    for a in Turns::ALL {
      for b in Turns::ALL {
        assert_eq!(a + b - b, a);
        assert_eq!(a - b + b, a);
      }
    }
    assert_eq!(Turns::Thrice + Turns::Once, Turns::Zero);
    assert_eq!(Turns::Zero - Turns::Once, Turns::Thrice);
  }

  #[test]
  fn kept_turns_are_numbers_and_any_number_is_understood() {
    assert_eq!(serde_json::to_string(&Turns::ALL).unwrap(), "[0,1,2,3]");
    let read: Vec<Turns> = serde_json::from_str("[0,3,4,7,255]").unwrap();
    let expected = [Turns::Zero, Turns::Thrice, Turns::Zero, Turns::Thrice, Turns::Thrice];
    assert_eq!(read, expected);
  }
}
