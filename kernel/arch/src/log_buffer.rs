//! Bounded kernel log. Writes wrap after the oldest byte and never
//! allocate or block a nested exception on the console.
use core::fmt;

pub struct LogBuffer<const N: usize> {
    bytes: [u8; N],
    end: usize,
    len: usize,
}

impl<const N: usize> LogBuffer<N> {
    pub const fn new() -> Self {
        assert!(N > 0);
        Self {
            bytes: [0; N],
            end: 0,
            len: 0,
        }
    }

    pub fn last(&mut self, out: &mut [u8], clear: bool) -> usize {
        let n = out.len().min(self.len);
        let pos = (self.end + N - n) % N;
        let prefix = n.min(N - pos);
        out[..prefix].copy_from_slice(&self.bytes[pos..pos + prefix]);
        out[prefix..n].copy_from_slice(&self.bytes[..n - prefix]);
        if clear {
            self.len = 0
        }
        n
    }
}

impl<const N: usize> fmt::Write for LogBuffer<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let bytes = s.as_bytes();
        let tail = &bytes[bytes.len().saturating_sub(N)..];
        let n = tail.len().min(N - self.end);
        self.bytes[self.end..self.end + n].copy_from_slice(&tail[..n]);
        self.bytes[..tail.len() - n].copy_from_slice(&tail[n..]);
        self.end = (self.end + tail.len()) % N;
        self.len = (self.len + tail.len()).min(N);
        Ok(())
    }
}
