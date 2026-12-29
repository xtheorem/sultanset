//! Fixed-width keys that arrive as a stream of arbitrary byte slices.
use crate::{Domain, Error};

/// Collects concatenated fixed-width big-endian keys from chunks of any
/// size. Chunks may be empty and may split a key anywhere.
///
/// Each key is checked against the domain when its last byte arrives.
/// [`Self::finish`] sorts and drops duplicates, giving the buffer accepted
/// by [`AdaptiveSet::from_sorted`] and [`Set::from_sorted_bytes`]. Push
/// chunks from a loop to handle a source's own errors.
///
/// ```
/// use sultanset::{AdaptiveSet, Domain, KeyBuffer};
/// let d = Domain::with_len(9, 300)?;
/// let mut keys = KeyBuffer::with_count(d, 3)?;
/// for chunk in [&[1, 43, 0][..], &[], &[7, 1, 43]] {
///     keys.push(chunk)?;
/// }
/// let set = AdaptiveSet::from_sorted(d, keys.finish()?)?;
/// assert!(set.iter().eq([[0, 7], [1, 43]]));
/// # Ok::<(), sultanset::Error>(())
/// ```
///
/// [`AdaptiveSet::from_sorted`]: crate::AdaptiveSet::from_sorted
/// [`Set::from_sorted_bytes`]: crate::Set::from_sorted_bytes
pub struct KeyBuffer {
    domain: Domain,
    bytes: Vec<u8>,
    /// Exact input size in bytes, when declared.
    total: Option<usize>,
    /// Whether the complete keys so far are strictly increasing.
    increasing: bool,
}

impl std::fmt::Debug for KeyBuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyBuffer")
            .field("width", &self.domain.width())
            .field("bytes", &self.bytes.len())
            .field("expected_bytes", &self.total)
            .finish_non_exhaustive()
    }
}

impl KeyBuffer {
    /// Accept any number of keys. The buffer grows as chunks arrive, and
    /// moving it can briefly hold two copies. Use [`Self::with_count`] when
    /// the number of keys is known.
    pub fn new(domain: Domain) -> Self {
        Self {
            domain,
            bytes: Vec::new(),
            total: None,
            increasing: true,
        }
    }

    /// Require exactly `count` keys, duplicates included, and reserve their
    /// storage now. Collecting never reallocates. A size that overflows or
    /// cannot be reserved is [`Error::Capacity`].
    pub fn with_count(domain: Domain, count: usize) -> Result<Self, Error> {
        let total = count
            .checked_mul(domain.byte_len())
            .ok_or(Error::Capacity)?;
        let mut keys = Self::new(domain);
        keys.bytes
            .try_reserve_exact(total)
            .map_err(|_| Error::Capacity)?;
        keys.total = Some(total);
        Ok(keys)
    }

    /// Append the next bytes of the stream. A refused chunk leaves the
    /// collected input unchanged. Bytes beyond the declared count are
    /// [`Error::WrongCount`].
    pub fn push(&mut self, chunk: &[u8]) -> Result<(), Error> {
        let start = self.bytes.len();
        if self.total.is_some_and(|total| chunk.len() > total - start) {
            return Err(Error::WrongCount);
        }
        self.bytes
            .try_reserve(chunk.len())
            .map_err(|_| Error::Capacity)?;
        self.bytes.extend_from_slice(chunk);
        match self.check_from(start) {
            Ok(increasing) => {
                self.increasing = increasing;
                Ok(())
            }
            Err(e) => {
                self.bytes.truncate(start);
                Err(e)
            }
        }
    }

    /// Check every key completed after the first `start` bytes.
    fn check_from(&self, start: usize) -> Result<bool, Error> {
        let stride = self.domain.byte_len();
        let first = start - start % stride;
        if self.domain.full_width() && self.domain.width().is_multiple_of(8) {
            // Every complete key is valid. Once out of order we can skip
            // scanning the rest, including subsequent chunks.
            return Ok(self.increasing
                && self.bytes[first.saturating_sub(stride)..]
                    .chunks_exact(stride)
                    .is_sorted_by(|a, b| a < b));
        }
        let mut previous = first.checked_sub(stride).map(|at| &self.bytes[at..first]);
        let mut increasing = self.increasing;
        for key in self.bytes[first..].chunks_exact(stride) {
            self.domain.check(key)?;
            increasing = increasing && previous.is_none_or(|p| p < key);
            previous = Some(key);
        }
        Ok(increasing)
    }

    /// Sort and deduplicate the collected keys. A trailing partial key is
    /// [`Error::WrongLength`]. Fewer keys than declared are
    /// [`Error::WrongCount`].
    ///
    /// Sorting costs are those of [`Domain::sort_bytes`]. In particular,
    /// 128-byte keys sort in place. Dropping duplicates releases the spare
    /// capacity, which may move the buffer.
    pub fn finish(self) -> Result<Vec<u8>, Error> {
        self.finish_with_max_workers(std::num::NonZeroUsize::MAX)
    }

    /// As [Self::finish], with the worker ceiling of
    /// [Domain::sort_bytes_with_max_workers]. Use one to stay serial.
    pub fn finish_with_max_workers(
        self,
        max_workers: std::num::NonZeroUsize,
    ) -> Result<Vec<u8>, Error> {
        if !self.bytes.len().is_multiple_of(self.domain.byte_len()) {
            return Err(Error::WrongLength);
        }
        if self.total.is_some_and(|total| self.bytes.len() != total) {
            return Err(Error::WrongCount);
        }
        self.domain
            .finish_sort(self.bytes, self.increasing, max_workers.get())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(mut keys: KeyBuffer, input: &[u8], size: usize) -> Result<Vec<u8>, Error> {
        for chunk in input.chunks(size) {
            keys.push(chunk)?;
            keys.push(&[])?;
        }
        keys.finish()
    }

    #[test]
    fn every_split_matches_one_buffer() -> Result<(), Error> {
        for width in [1, 7, 8, 9, 24, 64, 65, 77, 128, 255, 1021, 1024] {
            let d = Domain::new(width)?;
            let stride = d.byte_len();
            let mut input: Vec<u8> = (0..41 * stride)
                .map(|i| ((i / stride % 29 * 67) ^ (i % stride * 31)) as u8)
                .collect();
            for key in input.chunks_exact_mut(stride) {
                key[0] &= 255 >> (stride * 8 - width);
            }
            let expected = d.sort_bytes(input.clone())?;
            // The sorted input also covers the path that skips sorting.
            for input in [&input, &expected] {
                let count = input.len() / stride;
                for size in (1..=2 * stride + 1).chain([input.len()]) {
                    assert_eq!(collect(KeyBuffer::new(d), input, size)?, expected);
                    let counted = KeyBuffer::with_count(d, count)?;
                    assert_eq!(collect(counted, input, size)?, expected);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn order_is_tracked_across_chunks() -> Result<(), Error> {
        let d = Domain::new(16)?;
        for input in [[0, 5, 0, 5], [0, 6, 0, 5], [0, 5, 0, 6]] {
            let expected = d.sort_bytes(input.to_vec())?;
            for size in 1..=4 {
                assert_eq!(collect(KeyBuffer::new(d), &input, size)?, expected);
            }
        }
        Ok(())
    }

    #[test]
    fn count_is_exact_and_includes_duplicates() -> Result<(), Error> {
        let d = Domain::new(16)?;
        let input = [0, 5, 0, 5];
        for size in 1..=4 {
            let run = |count| collect(KeyBuffer::with_count(d, count)?, &input, size);
            assert_eq!(run(0), Err(Error::WrongCount));
            assert_eq!(run(1), Err(Error::WrongCount));
            assert_eq!(run(2)?, [0, 5]);
            assert_eq!(run(3), Err(Error::WrongCount));
        }
        assert_eq!(KeyBuffer::with_count(d, 0)?.finish()?, []);
        assert_eq!(KeyBuffer::new(d).finish()?, []);
        for count in [usize::MAX, usize::MAX / 2, usize::MAX / 2 + 1] {
            assert_eq!(KeyBuffer::with_count(d, count).err(), Some(Error::Capacity));
        }
        Ok(())
    }

    #[test]
    fn counted_wide_keys_keep_one_allocation() -> Result<(), Error> {
        let mut keys = KeyBuffer::with_count(Domain::new(1024)?, 64)?;
        let start = keys.bytes.as_ptr();
        for i in (0..64).rev() {
            keys.push(&[i; 100])?;
            keys.push(&[i; 28])?;
        }
        let sorted = keys.finish()?;
        assert_eq!(sorted.as_ptr(), start);
        assert!(sorted.chunks(128).map(|k| k[0]).eq(0..64));
        Ok(())
    }

    #[test]
    fn a_refused_chunk_changes_nothing() -> Result<(), Error> {
        let d = Domain::with_len(9, 257)?;
        let mut keys = KeyBuffer::with_count(d, 2)?;
        keys.push(&[1])?;
        assert_eq!(keys.push(&[1]), Err(Error::OutOfDomain));
        assert_eq!(keys.push(&[0, 2, 0]), Err(Error::NonzeroPadding));
        assert_eq!(keys.push(&[0; 4]), Err(Error::WrongCount));
        keys.push(&[0, 0])?;
        assert_eq!(keys.push(&[0, 0]), Err(Error::WrongCount));
        keys.push(&[3])?;
        assert_eq!(keys.finish()?, [0, 3, 1, 0]);

        let mut partial = KeyBuffer::with_count(d, 2)?;
        partial.push(&[0, 1, 0])?;
        assert_eq!(partial.finish(), Err(Error::WrongLength));
        // No key exists in an empty domain, but an empty stream does.
        let empty = Domain::with_len(9, 0)?;
        assert_eq!(KeyBuffer::new(empty).push(&[0, 0]), Err(Error::OutOfDomain));
        assert_eq!(KeyBuffer::new(empty).finish()?, []);
        Ok(())
    }
}
