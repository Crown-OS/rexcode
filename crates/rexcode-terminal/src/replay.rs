//! A bounded tail of the output stream, addressed by absolute byte offset.

use std::collections::VecDeque;

use anyhow::ensure;

#[derive(Debug)]
pub(crate) struct Replay {
    bytes: VecDeque<u8>,
    start: u64,
    capacity: usize,
}

impl Replay {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            bytes: VecDeque::new(),
            start: 0,
            capacity,
        }
    }

    pub(crate) fn start(&self) -> u64 {
        self.start
    }

    pub(crate) fn end(&self) -> u64 {
        self.start + self.bytes.len() as u64
    }

    pub(crate) fn push(&mut self, data: &[u8]) {
        self.bytes.extend(data);
        let excess = self.bytes.len().saturating_sub(self.capacity);
        self.bytes.drain(..excess);
        self.start += excess as u64;
    }

    /// Returns the offset of the first byte returned and up to `limit` bytes.
    pub(crate) fn read(&self, from: u64, limit: usize) -> anyhow::Result<(u64, Vec<u8>)> {
        ensure!(
            from <= self.end(),
            "offset {from} is beyond the end of output at {}",
            self.end()
        );
        let offset = from.max(self.start);
        let skip = (offset - self.start) as usize;
        let data = self.bytes.iter().skip(skip).take(limit).copied().collect();
        Ok((offset, data))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_newest_bytes_at_stable_offsets() -> anyhow::Result<()> {
        let mut replay = Replay::new(4);
        replay.push(b"ab");
        assert_eq!(replay.read(0, 10)?, (0, b"ab".to_vec()));
        replay.push(b"cdef");
        assert_eq!((replay.start(), replay.end()), (2, 6));
        assert_eq!(replay.read(0, 10)?, (2, b"cdef".to_vec()));
        assert_eq!(replay.read(3, 2)?, (3, b"de".to_vec()));
        assert_eq!(replay.read(6, 10)?, (6, Vec::new()));
        assert!(replay.read(7, 10).is_err());
        Ok(())
    }

    #[test]
    fn a_push_larger_than_capacity_keeps_its_tail() -> anyhow::Result<()> {
        let mut replay = Replay::new(3);
        replay.push(b"123456");
        assert_eq!(replay.read(0, 10)?, (3, b"456".to_vec()));
        Ok(())
    }
}
