//! Fixed-capacity FIFO ring with inline storage (01 §17, e.g. `RtState.triggers_pending`).
//!
//! Single-threaded (owned by one RT thread); for cross-thread queues use the channels in 01 §9.

use std::fmt;
use std::mem::MaybeUninit;

/// FIFO ring buffer holding at most `N` items inline. Never allocates.
pub struct FixedRing<T, const N: usize> {
    buf: [MaybeUninit<T>; N],
    /// Index of the oldest element.
    head: usize,
    len: usize,
}

impl<T, const N: usize> FixedRing<T, N> {
    /// Empty ring.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            buf: [const { MaybeUninit::uninit() }; N],
            head: 0,
            len: 0,
        }
    }

    /// Capacity `N`.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        N
    }

    /// Number of items.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    /// True if empty.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// True if full.
    #[must_use]
    pub const fn is_full(&self) -> bool {
        self.len == N
    }

    #[inline]
    fn slot(&self, i: usize) -> usize {
        // N > 0 whenever this is called (len > 0 or len < N).
        (self.head + i) % N
    }

    /// Appends at the back. Returns the item back if full.
    ///
    /// # Errors
    /// `Err(item)` when the ring is full.
    pub fn push(&mut self, item: T) -> Result<(), T> {
        if self.len == N {
            return Err(item);
        }
        let i = self.slot(self.len);
        self.buf[i].write(item);
        self.len += 1;
        Ok(())
    }

    /// Appends at the back, evicting (and returning) the oldest item if full.
    /// With `N == 0` the item itself is returned.
    pub fn push_overwrite(&mut self, item: T) -> Option<T> {
        if N == 0 {
            return Some(item);
        }
        if self.len == N {
            let old = self.pop();
            // Cannot fail: one slot was just freed.
            let _ = self.push(item);
            old
        } else {
            let _ = self.push(item);
            None
        }
    }

    /// Removes the oldest item.
    pub fn pop(&mut self) -> Option<T> {
        if self.len == 0 {
            return None;
        }
        let i = self.head;
        // SAFETY: slots `head .. head+len` (mod N) are initialised; we take ownership of the
        // oldest and advance `head`, so it is never read again.
        let item = unsafe { self.buf[i].assume_init_read() };
        self.head = (self.head + 1) % N;
        self.len -= 1;
        Some(item)
    }

    /// The oldest item.
    #[must_use]
    pub fn front(&self) -> Option<&T> {
        self.get(0)
    }

    /// The `i`-th oldest item.
    #[must_use]
    pub fn get(&self, i: usize) -> Option<&T> {
        if i >= self.len {
            return None;
        }
        // SAFETY: `i < len`, so the slot is initialised.
        Some(unsafe { self.buf[self.slot(i)].assume_init_ref() })
    }

    /// Iterates oldest → newest.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = &T> + '_ {
        (0..self.len).map(move |i| {
            // SAFETY: `i < len`, so the slot is initialised.
            unsafe { self.buf[self.slot(i)].assume_init_ref() }
        })
    }

    /// Removes all items (dropping them).
    pub fn clear(&mut self) {
        while self.pop().is_some() {}
        self.head = 0;
    }
}

impl<T, const N: usize> Default for FixedRing<T, N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T, const N: usize> Drop for FixedRing<T, N> {
    fn drop(&mut self) {
        self.clear();
    }
}

impl<T: fmt::Debug, const N: usize> fmt::Debug for FixedRing<T, N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl<T: Clone, const N: usize> Clone for FixedRing<T, N> {
    fn clone(&self) -> Self {
        let mut out = Self::new();
        for x in self.iter() {
            let _ = out.push(x.clone());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::rc::Rc;

    use proptest::prelude::*;

    use super::*;

    #[test]
    fn basic_fifo() {
        let mut r: FixedRing<u32, 3> = FixedRing::new();
        assert!(r.is_empty());
        r.push(1).unwrap();
        r.push(2).unwrap();
        r.push(3).unwrap();
        assert_eq!(r.push(4), Err(4));
        assert_eq!(r.push_overwrite(4), Some(1));
        assert_eq!(r.iter().copied().collect::<Vec<_>>(), [2, 3, 4]);
        assert_eq!(r.pop(), Some(2));
        assert_eq!(r.front(), Some(&3));
        assert_eq!(format!("{r:?}"), "[3, 4]");
    }

    #[test]
    fn zero_capacity() {
        let mut r: FixedRing<u8, 0> = FixedRing::new();
        assert_eq!(r.push(1), Err(1));
        assert_eq!(r.push_overwrite(1), Some(1));
        assert_eq!(r.pop(), None);
    }

    #[test]
    fn drops_remaining_items() {
        let rc = Rc::new(());
        {
            let mut r: FixedRing<Rc<()>, 4> = FixedRing::new();
            for _ in 0..6 {
                let _ = r.push_overwrite(Rc::clone(&rc));
            }
            assert_eq!(Rc::strong_count(&rc), 5);
        }
        assert_eq!(Rc::strong_count(&rc), 1);
    }

    #[derive(Debug, Clone)]
    enum Op {
        Push(u16),
        PushOver(u16),
        Pop,
        Clear,
    }

    fn op() -> impl Strategy<Value = Op> {
        prop_oneof![
            4 => any::<u16>().prop_map(Op::Push),
            2 => any::<u16>().prop_map(Op::PushOver),
            3 => Just(Op::Pop),
            1 => Just(Op::Clear),
        ]
    }

    proptest! {
        #[test]
        fn matches_vecdeque(ops in proptest::collection::vec(op(), 0..200)) {
            const N: usize = 7;
            let mut r: FixedRing<u16, N> = FixedRing::new();
            let mut m: VecDeque<u16> = VecDeque::new();
            for o in ops {
                match o {
                    Op::Push(v) => {
                        let res = r.push(v);
                        if m.len() < N { m.push_back(v); prop_assert_eq!(res, Ok(())); }
                        else { prop_assert_eq!(res, Err(v)); }
                    }
                    Op::PushOver(v) => {
                        let ev = r.push_overwrite(v);
                        let exp = if m.len() == N { m.pop_front() } else { None };
                        m.push_back(v);
                        prop_assert_eq!(ev, exp);
                    }
                    Op::Pop => prop_assert_eq!(r.pop(), m.pop_front()),
                    Op::Clear => { r.clear(); m.clear(); }
                }
                prop_assert_eq!(r.len(), m.len());
                prop_assert!(r.iter().eq(m.iter()));
            }
        }
    }
}
