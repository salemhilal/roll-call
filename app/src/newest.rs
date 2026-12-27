//! Requests for a thread that only cares about the newest one.

use std::cell::RefCell;
use std::sync::mpsc::Receiver;

/// Requests as they come in. Only the newest one counts: those before it are dropped, and work on one can stop once
/// it's outdated.
pub struct Requests<T> {
  received: Receiver<T>,
  newest: RefCell<Option<T>>,
}

impl<T> Requests<T> {
  pub fn new(received: Receiver<T>) -> Self {
    Requests {
      received,
      newest: RefCell::new(None),
    }
  }

  /// The newest request, once there is one. Nothing if there won't be any more.
  pub fn next(&self) -> Option<T> {
    if !self.is_outdated() {
      let next = self.received.recv().ok()?;
      self.newest.replace(Some(next));
      // Others may have come in with it.
      self.is_outdated();
    }
    self.newest.take()
  }

  /// Whether there's a newer request than the one that `next` returned last.
  pub fn is_outdated(&self) -> bool {
    let mut newest = self.newest.borrow_mut();
    if let Some(last) = self.received.try_iter().last() {
      *newest = Some(last);
    }
    newest.is_some()
  }
}

#[cfg(test)]
mod tests {
  use std::sync::mpsc::channel;

  use super::*;

  #[test]
  fn only_the_newest_request_counts() {
    let (sender, received) = channel();
    let requests = Requests::new(received);
    for request in 1..=3 {
      sender.send(request).unwrap();
    }
    assert_eq!(requests.next(), Some(3));
    assert!(!requests.is_outdated());
    sender.send(4).unwrap();
    // It isn't lost by asking.
    assert!(requests.is_outdated() && requests.is_outdated());
    sender.send(5).unwrap();
    assert_eq!(requests.next(), Some(5));
    // One that came in before the app was gone is still done.
    sender.send(6).unwrap();
    drop(sender);
    assert_eq!((requests.next(), requests.next()), (Some(6), None));
  }
}
