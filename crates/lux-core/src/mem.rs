//! Aligned fixed-size heap buffers (03 §8.1 SoA columns, render arenas).

use std::alloc::{self, Layout};
use std::fmt;
use std::ops::{Deref, DerefMut};
use std::ptr::NonNull;

/// Alignment of every [`AlignedBuf`] (one cache line; enough for 512-bit SIMD).
pub const ALIGN: usize = 64;

/// Error creating an [`AlignedBuf`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AlignedBufError {
    /// The requested size overflows `isize`.
    #[error("buffer of {0} elements is too large")]
    TooLarge(usize),
    /// The allocator returned null.
    #[error("allocation of {0} bytes failed")]
    AllocFailed(usize),
}

/// A fixed-length, 64-byte-aligned heap slice of `Copy` elements.
///
/// Allocated once (non-RT), then used allocation-free. Not resizable by design.
pub struct AlignedBuf<T: Copy> {
    ptr: NonNull<T>,
    len: usize,
}

// SAFETY: `AlignedBuf` owns its allocation uniquely, like `Box<[T]>`.
unsafe impl<T: Copy + Send> Send for AlignedBuf<T> {}
// SAFETY: shared access only hands out `&[T]`.
unsafe impl<T: Copy + Sync> Sync for AlignedBuf<T> {}

impl<T: Copy> AlignedBuf<T> {
    fn layout(len: usize) -> Result<Layout, AlignedBufError> {
        let align = ALIGN.max(align_of::<T>());
        Layout::array::<T>(len)
            .and_then(|l| l.align_to(align))
            .map_err(|_| AlignedBufError::TooLarge(len))
    }

    /// Buffer of `len` copies of `value`.
    ///
    /// # Errors
    /// [`AlignedBufError`] if the size overflows or allocation fails.
    pub fn try_filled(len: usize, value: T) -> Result<Self, AlignedBufError> {
        let layout = Self::layout(len)?;
        if layout.size() == 0 {
            // Zero-sized: a dangling, suitably aligned pointer that is never dereferenced.
            let ptr = std::ptr::without_provenance_mut::<T>(ALIGN.max(align_of::<T>()));
            let ptr = NonNull::new(ptr).ok_or(AlignedBufError::AllocFailed(0))?;
            return Ok(Self { ptr, len });
        }
        // SAFETY: `layout` has non-zero size.
        let raw = unsafe { alloc::alloc(layout) }.cast::<T>();
        let ptr = NonNull::new(raw).ok_or(AlignedBufError::AllocFailed(layout.size()))?;
        for i in 0..len {
            // SAFETY: `i < len` and the allocation holds `len` elements.
            unsafe { ptr.as_ptr().add(i).write(value) };
        }
        Ok(Self { ptr, len })
    }

    /// Buffer of `len` copies of `value`; aborts on allocation failure like `Vec`.
    #[must_use]
    pub fn filled(len: usize, value: T) -> Self {
        match Self::try_filled(len, value) {
            Ok(b) => b,
            Err(_) => match Self::layout(len) {
                Ok(l) => alloc::handle_alloc_error(l),
                Err(_) => alloc::handle_alloc_error(Layout::new::<T>()),
            },
        }
    }

    /// Buffer copied from `src`.
    #[must_use]
    pub fn from_slice(src: &[T]) -> Self
    where
        T: Default,
    {
        let mut b = Self::filled(src.len(), T::default());
        b.copy_from_slice(src);
        b
    }

    /// Number of elements.
    #[must_use]
    pub fn len(&self) -> usize {
        self.len
    }

    /// True if empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Sets every element to `value`. RT-safe.
    pub fn fill(&mut self, value: T) {
        self.deref_mut().fill(value);
    }
}

impl<T: Copy> Deref for AlignedBuf<T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        // SAFETY: `ptr` is valid and aligned for `len` initialised elements.
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }
}

impl<T: Copy> DerefMut for AlignedBuf<T> {
    fn deref_mut(&mut self) -> &mut [T] {
        // SAFETY: as above, and `&mut self` guarantees uniqueness.
        unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len) }
    }
}

impl<T: Copy> Drop for AlignedBuf<T> {
    fn drop(&mut self) {
        if let Ok(layout) = Self::layout(self.len)
            && layout.size() != 0
        {
            // SAFETY: allocated in `try_filled` with exactly this layout.
            unsafe { alloc::dealloc(self.ptr.as_ptr().cast(), layout) };
        }
    }
}

impl<T: Copy> Clone for AlignedBuf<T> {
    fn clone(&self) -> Self {
        let Some(&first) = self.first() else {
            return Self {
                ptr: self.ptr,
                len: 0,
            };
        };
        let mut b = Self::filled(self.len, first);
        b.copy_from_slice(self);
        b
    }
}

impl<T: Copy + fmt::Debug> fmt::Debug for AlignedBuf<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl<T: Copy + PartialEq> PartialEq for AlignedBuf<T> {
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aligned_and_filled() {
        for len in [0usize, 1, 3, 100, 4097] {
            let mut b = AlignedBuf::filled(len, 1.5f32);
            assert_eq!(b.len(), len);
            assert_eq!(b.as_ptr() as usize % ALIGN, 0);
            assert!(b.iter().all(|&x| x == 1.5));
            b.fill(0.0);
            assert!(b.iter().all(|&x| x == 0.0));
            let c = b.clone();
            assert_eq!(c, b);
        }
    }

    #[test]
    fn from_slice_roundtrip() {
        let b = AlignedBuf::from_slice(&[1u8, 2, 3]);
        assert_eq!(&*b, &[1, 2, 3]);
        assert_eq!(format!("{b:?}"), "[1, 2, 3]");
    }

    #[test]
    fn too_large() {
        assert!(matches!(
            AlignedBuf::<u64>::try_filled(usize::MAX, 0),
            Err(AlignedBufError::TooLarge(_))
        ));
    }
}
