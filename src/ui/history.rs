//! Undo/redo history with coalescing.
//!
//! Each entry stores the state *before* an edit. Undo hands the entry to an
//! `apply` function, which restores it and returns the state it replaced; that
//! goes on the redo stack (and vice versa), so one stack serves every kind of edit.
//!
//! Edits pushed with the same coalescing key within `COALESCE` of the previous
//! one (a slider drag, a burst of typing) merge into a single undo step.

use std::time::{Duration, Instant};

const COALESCE: Duration = Duration::from_millis(1000);

pub struct History<E> {
    past: Vec<E>,
    future: Vec<E>,
    limit: usize,
    /// Key and time of the last coalescable push.
    coalesce: Option<(String, Instant)>,
}

impl<E> History<E> {
    pub fn new(limit: usize) -> Self {
        Self { past: Vec::new(), future: Vec::new(), limit, coalesce: None }
    }

    /// Record the state before an edit. Returns false if it merged into the
    /// previous step instead.
    pub fn push(&mut self, before: E, key: Option<&str>) -> bool {
        self.push_at(before, key, Instant::now())
    }

    fn push_at(&mut self, before: E, key: Option<&str>, now: Instant) -> bool {
        let merges = matches!(
            (key, &self.coalesce),
            (Some(key), Some((last, t))) if key == last && now.duration_since(*t) < COALESCE
        );
        if merges {
            self.coalesce = key.map(|k| (k.to_string(), now));
            return false;
        }
        self.coalesce = key.map(|k| (k.to_string(), now));
        self.past.push(before);
        if self.past.len() > self.limit {
            self.past.remove(0);
        }
        self.future.clear();
        true
    }

    /// Undo one step. `apply` restores the entry and returns the replaced state.
    pub fn undo(&mut self, apply: impl FnOnce(E) -> E) -> bool {
        self.coalesce = None;
        let Some(e) = self.past.pop() else { return false };
        self.future.push(apply(e));
        true
    }

    pub fn redo(&mut self, apply: impl FnOnce(E) -> E) -> bool {
        self.coalesce = None;
        let Some(e) = self.future.pop() else { return false };
        self.past.push(apply(e));
        true
    }

    /// Next undo/redo entries, e.g. to decide what to refresh.
    pub fn peek_undo(&self) -> Option<&E> { self.past.last() }
    pub fn peek_redo(&self) -> Option<&E> { self.future.last() }

    pub fn clear(&mut self) {
        self.past.clear();
        self.future.clear();
        self.coalesce = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Edits to a single integer; the closure swaps in the stored value.
    fn undo(h: &mut History<i32>, v: &mut i32) -> bool {
        h.undo(|e| std::mem::replace(v, e))
    }
    fn redo(h: &mut History<i32>, v: &mut i32) -> bool {
        h.redo(|e| std::mem::replace(v, e))
    }

    #[test]
    fn undo_redo_roundtrip() {
        let (mut h, mut v) = (History::new(10), 0);
        for next in [1, 2, 3] {
            h.push(v, None);
            v = next;
        }
        assert!(undo(&mut h, &mut v)); assert_eq!(v, 2);
        assert!(undo(&mut h, &mut v)); assert_eq!(v, 1);
        assert!(redo(&mut h, &mut v)); assert_eq!(v, 2);
        assert!(redo(&mut h, &mut v)); assert_eq!(v, 3);
        assert!(!redo(&mut h, &mut v));
    }

    #[test]
    fn new_edit_clears_redo() {
        let (mut h, mut v) = (History::new(10), 0);
        h.push(v, None); v = 1;
        undo(&mut h, &mut v);
        h.push(v, None); v = 5;
        assert!(!redo(&mut h, &mut v));
        assert!(undo(&mut h, &mut v)); assert_eq!(v, 0);
    }

    #[test]
    fn same_key_coalesces_within_window() {
        let mut h = History::new(10);
        let t0 = Instant::now();
        assert!(h.push_at(0, Some("size"), t0));
        assert!(!h.push_at(1, Some("size"), t0 + Duration::from_millis(300)));
        // the window slides with each push
        assert!(!h.push_at(2, Some("size"), t0 + Duration::from_millis(1200)));
        assert!(h.push_at(3, Some("size"), t0 + Duration::from_millis(2500)));
        assert!(h.push_at(4, Some("hue"), t0 + Duration::from_millis(2600)));
        assert!(h.push_at(5, None, t0 + Duration::from_millis(2700)));
        assert_eq!(h.past, vec![0, 3, 4, 5]);
    }

    #[test]
    fn undo_breaks_coalescing() {
        let (mut h, mut v) = (History::new(10), 0);
        h.push(v, Some("k")); v = 1;
        undo(&mut h, &mut v);
        assert!(h.push(v, Some("k")));
    }

    #[test]
    fn limit_drops_oldest() {
        let mut h = History::new(2);
        for i in 0..5 { h.push(i, None); }
        assert_eq!(h.past, vec![3, 4]);
    }
}
