//! Allocation-free validation of native LLGo stackless frames.
//! The loader owns the immutable metadata for a pinned code instance.
//! The caller must stop the mutator before reading a suspended frame.
#![no_std]
#![forbid(unsafe_code)]

pub mod collector;
pub mod handoff;
pub mod heap;
pub mod lifecycle;

pub use lifecycle::exercise;

use core::mem::{align_of, offset_of, size_of};

#[repr(C)]
pub struct FrameHeader {
    pub child: u64,
    pub resume: u64,
    pub state: i32,
    pub flags: u32,
}

const _: () = {
    assert!(size_of::<FrameHeader>() == 24);
    assert!(align_of::<FrameHeader>() == 8);
    assert!(offset_of!(FrameHeader, child) == 0);
    assert!(offset_of!(FrameHeader, resume) == 8);
    assert!(offset_of!(FrameHeader, state) == 16);
    assert!(offset_of!(FrameHeader, flags) == 20);
};

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Pointer,
    Capacity,
    Layout,
    Stale,
    State,
    Flags,
}

/// Exact pointer map for a whole object. Bit zero covers word zero. Only
/// words in the declared pointer prefix may be marked as containing pointers.
#[derive(Clone, Copy)]
pub struct Layout<'a> {
    pub bytes: usize,
    pub pointer_bytes: usize,
    pub bitmap: &'a [u8],
}

impl Layout<'_> {
    fn pointer(self, index: usize) -> bool {
        index < self.pointer_bytes / 8 && self.bitmap[index / 8] & (1 << (index % 8)) != 0
    }

    fn validate(self, words: &[u64]) -> Result<(), Error> {
        let count = self.pointer_bytes / 8;
        if self.bytes != size_of_val(words)
            || self.pointer_bytes > self.bytes
            || !self.pointer_bytes.is_multiple_of(8)
            || self.bitmap.len() != count.div_ceil(8)
            || (!count.is_multiple_of(8) && self.bitmap[count / 8] >> (count % 8) != 0)
        {
            return Err(Error::Layout);
        }
        Ok(())
    }

    /// Enumerate non-null pointer slots only after validating the entire map.
    pub fn trace(self, words: &[u64], mut visit: impl FnMut(u64)) -> Result<(), Error> {
        self.validate(words)?;
        for (slot, &word) in words[..self.pointer_bytes / 8].iter().enumerate() {
            if word != 0 && self.pointer(slot) {
                visit(word);
            }
        }
        Ok(())
    }
}

/// A loader-verified resume address and its suspend states. Construct this
/// only from the metadata of the held module, never from frame contents.
pub struct Function<'a> {
    pub generation: u64,
    pub resume: u64,
    pub states: &'a [i32],
    pub layout: Layout<'a>,
}

impl Function<'_> {
    /// Check an immutable little-endian frame snapshot before tracing it.
    /// Managed frames must never be reclaimed through the cframe pool.
    pub fn trace_frame(
        &self,
        generation: u64,
        words: &[u64],
        visit: impl FnMut(u64),
    ) -> Result<(), Error> {
        self.trace_checked(generation, words, 0, visit)
    }

    fn trace_checked(
        &self,
        generation: u64,
        words: &[u64],
        flags: u32,
        visit: impl FnMut(u64),
    ) -> Result<(), Error> {
        let layout = self.layout;
        layout.validate(words)?;
        if words.len() < 3 || !layout.pointer(0) || layout.pointer(1) || layout.pointer(2) {
            return Err(Error::Layout);
        }
        if generation == 0
            || generation != self.generation
            || self.resume == 0
            || words[1] != self.resume
        {
            return Err(Error::Stale);
        }
        if words[2] >> 32 != u64::from(flags) {
            return Err(Error::Flags);
        }
        let state = words[2] as i32;
        if state <= 0 || !self.states.contains(&state) {
            return Err(Error::State);
        }
        layout.trace(words, visit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_live_slots() {
        let f = Function {
            generation: 2,
            resume: 4096,
            states: &[1, 3],
            layout: Layout {
                bytes: 40,
                pointer_bytes: 32,
                bitmap: &[9],
            },
        };
        let mut words = [64, 4096, 3, 128, 256];
        let mut roots = [0; 2];
        let mut n = 0;
        f.trace_frame(2, &words, |ptr| {
            roots[n] = ptr;
            n += 1;
        })
        .unwrap();
        assert_eq!(roots, [64, 128]);
        let reject = |_| panic!("invalid frame was visited");
        assert_eq!(f.trace_frame(3, &words, reject), Err(Error::Stale));
        words[1] += 1;
        assert_eq!(f.trace_frame(2, &words, reject), Err(Error::Stale));
        words[1] -= 1;
        for state in [0, 2, u32::MAX as u64] {
            words[2] = state;
            assert_eq!(f.trace_frame(2, &words, reject), Err(Error::State));
        }
        for flags in [1, 2, u32::MAX as u64] {
            words[2] = (flags << 32) | 1;
            assert_eq!(f.trace_frame(2, &words, reject), Err(Error::Flags));
        }
    }

    #[test]
    fn reject_imprecise_maps_before_scanning() {
        for bitmap in [&[][..], &[0], &[3], &[5], &[0x81], &[1, 0]] {
            let f = Function {
                generation: 1,
                resume: 1,
                states: &[1],
                layout: Layout {
                    bytes: 24,
                    pointer_bytes: 24,
                    bitmap,
                },
            };
            assert_eq!(
                f.trace_frame(1, &[9, 1, 1], |_| panic!()),
                Err(Error::Layout)
            );
        }
    }
}
