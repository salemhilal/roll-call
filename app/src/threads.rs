//! Work on threads: many photos read at once.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Reads each of these on up to this many threads, and returns what came of them, in their order. Each thread takes the
/// next one as soon as it's done with one. Nothing comes of one whose reading panics, and the others go on.
pub fn read<T: Sync, R: Send>(all: &[T], threads: usize, read: impl Fn(&T) -> Option<R> + Sync) -> Vec<Option<R>> {
  let next = AtomicUsize::new(0);
  let work = || {
    let mut done = Vec::new();
    loop {
      let index = next.fetch_add(1, Ordering::Relaxed);
      let Some(one) = all.get(index) else { return done };
      // What `read` has changed before it panicked is only its own.
      if let Some(result) = catch_unwind(AssertUnwindSafe(|| read(one))).ok().flatten() {
        done.push((index, result));
      }
    }
  };
  let mut results: Vec<Option<R>> = all.iter().map(|_| None).collect();
  std::thread::scope(|scope| {
    let threads: Vec<_> = (0..threads.max(1).min(all.len())).map(|_| scope.spawn(work)).collect();
    for (index, result) in threads.into_iter().filter_map(|thread| thread.join().ok()).flatten() {
      results[index] = Some(result);
    }
  });
  results
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn one_that_cant_be_read_doesnt_hold_up_the_others() {
    let numbers: Vec<usize> = (0..100).collect();
    let expected = |number: &usize| (number % 10 != 3).then_some(number * 2);
    for threads in [0, 1, 8, 200] {
      let results = read(&numbers, threads, |number| match number % 20 {
        3 => None,
        13 => std::panic::resume_unwind(Box::new("damaged")),
        _ => Some(number * 2),
      });
      assert_eq!(results, numbers.iter().map(expected).collect::<Vec<_>>());
    }
    assert_eq!(read(&[], 8, |number: &usize| Some(*number)), []);
  }
}
