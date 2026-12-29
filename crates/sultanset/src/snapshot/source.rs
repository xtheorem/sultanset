//! Where the decoder gets its bytes: a verified slice or a bounded reader.
use super::{
    LoadError, Result,
    SnapshotError::{self, *},
};
use std::{
    borrow::Cow,
    io::{self, Read},
};

/// Input scratch for a reader. No single `take` may exceed this.
const CHUNK: usize = 64 * 1024;

// Yields the frame without its checksum. Asking for more than remains is
// a structural error, so callers need not check lengths separately.
pub(super) trait Source {
    type Error: From<SnapshotError>;
    fn remaining(&self) -> usize;
    fn take(&mut self, n: usize) -> std::result::Result<&[u8], Self::Error>;
    fn records(&mut self, m: usize) -> std::result::Result<Cow<'_, [[u8; 10]]>, Self::Error>;
}

impl Source for &[u8] {
    type Error = SnapshotError;
    fn remaining(&self) -> usize {
        self.len()
    }
    #[inline]
    fn take(&mut self, n: usize) -> Result<&[u8]> {
        self.split_off(..n).ok_or(Invalid)
    }
    fn records(&mut self, m: usize) -> Result<Cow<'_, [[u8; 10]]>> {
        let raw = Source::take(self, m.checked_mul(10).ok_or(Limit)?)?;
        Ok(Cow::Borrowed(raw.as_chunks().0))
    }
}

pub(super) struct Stream<R> {
    input: R,
    buf: Vec<u8>,
    // Bytes in buf[start..end] have been hashed but not consumed.
    start: usize,
    end: usize,
    // Payload bytes not yet requested from the reader.
    unread: usize,
    crc: crc32fast::Hasher,
}

impl<R: Read> Stream<R> {
    /// `payload` excludes the checksum.
    pub(super) fn new(input: R, payload: usize) -> Result<Self> {
        let size = payload.min(CHUNK);
        let mut buf = Vec::new();
        buf.try_reserve_exact(size).map_err(|_| Limit)?;
        buf.resize(size, 0);
        Ok(Self {
            input,
            buf,
            start: 0,
            end: 0,
            unread: payload,
            crc: crc32fast::Hasher::new(),
        })
    }

    // Move the unconsumed tail to the front, then read once behind it.
    fn fill(&mut self) -> io::Result<()> {
        self.buf.copy_within(self.start..self.end, 0);
        self.end -= self.start;
        self.start = 0;
        let stop = self.buf.len().min(self.end.saturating_add(self.unread));
        let got = loop {
            match self.input.read(&mut self.buf[self.end..stop]) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                other => break other?,
            }
        };
        self.crc.update(&self.buf[self.end..self.end + got]);
        self.end += got;
        self.unread -= got;
        Ok(())
    }

    /// Hash whatever the decoder left behind and compare the checksum.
    pub(super) fn verify(mut self) -> io::Result<bool> {
        while self.unread > 0 {
            self.start = self.end;
            self.fill()?;
        }
        let mut crc = [0; 4];
        self.input.read_exact(&mut crc)?;
        Ok(crc == self.crc.finalize().to_be_bytes())
    }
}

impl<R: Read> Source for Stream<R> {
    type Error = LoadError;
    fn remaining(&self) -> usize {
        self.end - self.start + self.unread
    }
    #[inline]
    fn take(&mut self, n: usize) -> std::result::Result<&[u8], LoadError> {
        debug_assert!(n <= CHUNK);
        if self.end - self.start < n {
            if self.remaining() < n {
                return Err(Invalid.into());
            }
            while self.end - self.start < n {
                self.fill()?;
            }
        }
        let start = self.start;
        self.start += n;
        Ok(&self.buf[start..self.start])
    }
    // Node links need random access, so hold the table in memory. The
    // caller has already checked `m` against `Limits::max_nodes`.
    fn records(&mut self, m: usize) -> std::result::Result<Cow<'_, [[u8; 10]]>, LoadError> {
        if self.remaining() < m.checked_mul(10).ok_or(Limit)? {
            return Err(Invalid.into());
        }
        let mut out = Vec::new();
        out.try_reserve_exact(m).map_err(|_| Limit)?;
        for _ in 0..m {
            let mut record = [0; 10];
            record.copy_from_slice(self.take(10)?);
            out.push(record);
        }
        Ok(Cow::Owned(out))
    }
}
