use crate::{Domain, Error, packed::search_bytes};

/// A mutable exact set that never outgrows the storage it starts with.
///
/// Members are sorted, fixed-width big-endian keys at the front of one
/// buffer. [`FixedSet::new`] allocates that buffer once and
/// [`FixedSet::from_buffer`] borrows it from the caller. After construction
/// no method allocates, resizes or starts a worker, including when it
/// returns an error.
///
/// A lookup takes a binary search. An effective insertion or removal also
/// moves the keys above the edited one, up to [`as_bytes`](Self::as_bytes)
/// in length. Inserting a key above every member skips both.
///
/// Every key is checked against the [`Domain`] before anything else, so an
/// invalid key is reported as such even when the set is full. A failed call
/// leaves the set unchanged.
///
/// ```
/// use sultanset::{Domain, Error, FixedSet};
/// let domain = Domain::with_len(9, 300)?;
/// let mut storage = [0; 4];
/// let mut set = FixedSet::from_buffer(domain, &mut storage)?;
/// assert!(set.insert(&[1, 43])?);
/// assert!(set.insert(&[0, 7])?);
/// assert_eq!(set.as_bytes(), [0, 7, 1, 43]);
/// assert_eq!(set.insert(&[0, 9]), Err(Error::Capacity));
/// assert!(!set.insert(&[0, 7])?); // already present, so it still fits
/// assert!(set.remove(&[1, 43])?);
/// assert!(set.insert(&[0, 9])?);
/// # Ok::<(), Error>(())
/// ```
pub struct FixedSet<B = Vec<u8>> {
    domain: Domain,
    len: usize,
    // A whole number of keys. Only the first `len` are members.
    buffer: B,
}

impl FixedSet {
    /// Allocate storage for exactly `capacity` keys and start empty.
    ///
    /// A capacity of zero is valid, as is one above the domain length.
    /// Returns [`Error::Capacity`] if the size overflows or the allocation
    /// is refused.
    pub fn new(domain: Domain, capacity: usize) -> Result<Self, Error> {
        let size = capacity
            .checked_mul(domain.byte_len())
            .ok_or(Error::Capacity)?;
        let mut buffer = Vec::new();
        buffer
            .try_reserve_exact(size)
            .map_err(|_| Error::Capacity)?;
        buffer.resize(size, 0);
        Ok(Self {
            domain,
            len: 0,
            buffer,
        })
    }
}

impl<'a> FixedSet<&'a mut [u8]> {
    /// Borrow storage from the caller and start empty.
    ///
    /// Existing contents are ignored and later overwritten. The capacity is
    /// the number of [`Domain::byte_len`] keys that fill the buffer. Returns
    /// [`Error::WrongLength`] if they do not fill it exactly.
    pub fn from_buffer(domain: Domain, buffer: &'a mut [u8]) -> Result<Self, Error> {
        if !buffer.len().is_multiple_of(domain.byte_len()) {
            return Err(Error::WrongLength);
        }
        Ok(Self {
            domain,
            len: 0,
            buffer,
        })
    }
}

impl<B> FixedSet<B> {
    /// The width and logical length shared by all members.
    pub fn domain(&self) -> Domain {
        self.domain
    }

    /// Number of members.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the set has no members.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Remove every member in constant time. The capacity is unchanged and
    /// the old key bytes stay in the buffer until overwritten.
    pub fn clear(&mut self) {
        self.len = 0;
    }
}

impl<B: AsRef<[u8]>> FixedSet<B> {
    /// Largest number of members the storage can hold.
    pub fn capacity(&self) -> usize {
        self.buffer.as_ref().len() / self.domain.byte_len()
    }

    /// Borrow the members as strictly increasing, concatenated keys of
    /// [`Domain::byte_len`] bytes. Unused storage is not included.
    pub fn as_bytes(&self) -> &[u8] {
        &self.buffer.as_ref()[..self.len * self.domain.byte_len()]
    }

    /// Copy the sorted keys into caller storage and return bytes written.
    /// Any unused tail stays untouched. A short buffer returns
    /// [`Error::OutputLimit`] before writing. For zero-copy access use
    /// [`Self::as_bytes`].
    pub fn write_sorted(&self, output: &mut [u8]) -> Result<usize, Error> {
        let keys = self.as_bytes();
        output
            .get_mut(..keys.len())
            .ok_or(Error::OutputLimit)?
            .copy_from_slice(keys);
        Ok(keys.len())
    }

    /// Validate a fixed-width big-endian key and check membership.
    pub fn contains_bytes(&self, key: &[u8]) -> Result<bool, Error> {
        self.domain.check(key)?;
        Ok(search_bytes(self.as_bytes(), key).is_ok())
    }
}

impl<B: AsRef<[u8]> + AsMut<[u8]>> FixedSet<B> {
    /// Add a key and report whether it was absent.
    ///
    /// Returns [`Error::Capacity`] for an absent key when the set is full.
    /// A key that is already present returns `Ok(false)` even then.
    pub fn insert(&mut self, key: &[u8]) -> Result<bool, Error> {
        self.domain.check(key)?;
        let stride = key.len();
        let keys = self.as_bytes();
        let end = keys.len();
        // Ascending input appends without a search.
        let at = if keys
            .rchunks_exact(stride)
            .next()
            .is_some_and(|last| last < key)
        {
            end
        } else {
            match search_bytes(keys, key) {
                Ok(_) => return Ok(false),
                Err(index) => index * stride,
            }
        };
        if self.len == self.capacity() {
            return Err(Error::Capacity);
        }
        let buffer = self.buffer.as_mut();
        buffer.copy_within(at..end, at + stride);
        buffer[at..at + stride].copy_from_slice(key);
        self.len += 1;
        Ok(true)
    }

    /// Remove a key and report whether it was present.
    pub fn remove(&mut self, key: &[u8]) -> Result<bool, Error> {
        self.domain.check(key)?;
        let stride = key.len();
        let keys = self.as_bytes();
        let end = keys.len();
        let Ok(index) = search_bytes(keys, key) else {
            return Ok(false);
        };
        let at = index * stride;
        self.buffer.as_mut().copy_within(at + stride..end, at);
        self.len -= 1;
        Ok(true)
    }

    /// Set the membership of a key and report whether it changed. This is
    /// [`insert`](Self::insert) for `true` and [`remove`](Self::remove) for
    /// `false`.
    pub fn assign(&mut self, key: &[u8], member: bool) -> Result<bool, Error> {
        if member {
            self.insert(key)
        } else {
            self.remove(key)
        }
    }
}

impl<B: AsRef<[u8]>> std::fmt::Debug for FixedSet<B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FixedSet")
            .field("width", &self.domain.width())
            .field("len", &self.len)
            .field("capacity", &self.capacity())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// Replay pseudorandom edits against a `BTreeSet` with the same limit.
    fn replay<B: AsRef<[u8]> + AsMut<[u8]>>(mut set: FixedSet<B>, pool: &[Vec<u8>]) {
        let mut model = BTreeSet::new();
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut refused = 0;
        for step in 0..3_000 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let key = &pool[(state >> 8) as usize % pool.len()];
            // Alternate phases that mostly fill and mostly drain.
            let filling = (step / 300) % 2 == 0;
            let member = ((state >> 40) & 3 != 0) == filling;
            let expected = if !member {
                Ok(model.remove(key))
            } else if !model.contains(key) && model.len() == set.capacity() {
                refused += 1;
                Err(Error::Capacity)
            } else {
                Ok(model.insert(key.clone()))
            };
            let actual = match state >> 63 {
                0 => set.assign(key, member),
                _ if member => set.insert(key),
                _ => set.remove(key),
            };
            assert_eq!(actual, expected);
            assert_eq!(set.contains_bytes(key), Ok(model.contains(key)));
            assert_eq!(set.len(), model.len());
            assert_eq!(set.is_empty(), model.is_empty());
            assert!(set.as_bytes().iter().eq(model.iter().flatten()));
        }
        assert!(refused > 0);
    }

    #[test]
    fn matches_a_model_at_every_byte_length() {
        for stride in 1..=128 {
            // One live bit in the top byte exercises padding at each length.
            for width in [8 * stride - 7, 8 * stride] {
                let domain = Domain::new(width).unwrap();
                let mask = u8::MAX >> (8 * stride - width);
                // Pairs differ only in their first or only in their last byte.
                let pool: BTreeSet<Vec<u8>> = (0..24u8)
                    .map(|i| {
                        let mut key = vec![0x5a; stride];
                        key[stride - 1] = i;
                        key[0] = (key[0] ^ (i % 2)) & mask;
                        key
                    })
                    .collect();
                let pool: Vec<_> = pool.into_iter().collect();
                let capacity = pool.len() / 2;
                replay(FixedSet::new(domain, capacity).unwrap(), &pool);
                let mut storage = vec![0xff; capacity * stride];
                replay(FixedSet::from_buffer(domain, &mut storage).unwrap(), &pool);
            }
        }
    }

    #[test]
    fn invalid_keys_are_reported_before_capacity() {
        let domain = Domain::with_len(9, 300).unwrap();
        for capacity in [0, 1] {
            let mut set = FixedSet::new(domain, capacity).unwrap();
            if capacity == 1 {
                assert_eq!(set.insert(&[1, 43]), Ok(true)); // 299, the last key
            }
            let before = set.as_bytes().to_vec();
            for (key, error) in [
                (&[][..], Error::WrongLength),
                (&[7], Error::WrongLength),
                (&[0, 0, 7], Error::WrongLength),
                (&[2, 0], Error::NonzeroPadding),
                (&[1, 44], Error::OutOfDomain),
            ] {
                assert_eq!(set.contains_bytes(key), Err(error));
                assert_eq!(set.insert(key), Err(error));
                assert_eq!(set.remove(key), Err(error));
                assert_eq!(set.assign(key, true), Err(error));
                assert_eq!(set.assign(key, false), Err(error));
            }
            assert_eq!(set.insert(&[0, 7]), Err(Error::Capacity));
            assert_eq!(set.assign(&[0, 7], true), Err(Error::Capacity));
            assert_eq!(set.remove(&[0, 7]), Ok(false));
            assert_eq!(set.as_bytes(), before);
        }
    }

    #[test]
    fn an_empty_domain_accepts_no_key() {
        let mut set = FixedSet::new(Domain::with_len(64, 0).unwrap(), 2).unwrap();
        assert_eq!(set.insert(&[0; 8]), Err(Error::OutOfDomain));
        assert_eq!((set.len(), set.capacity()), (0, 2));
    }

    #[test]
    fn storage_must_hold_whole_keys() {
        let domain = Domain::new(17).unwrap();
        for size in 0..10 {
            let mut storage = vec![0xff; size];
            let set = FixedSet::from_buffer(domain, &mut storage);
            if size % 3 == 0 {
                let set = set.unwrap();
                assert_eq!((set.len(), set.capacity()), (0, size / 3));
                assert!(set.as_bytes().is_empty());
            } else {
                assert_eq!(set.unwrap_err(), Error::WrongLength);
            }
        }
        for capacity in [usize::MAX, usize::MAX / 3] {
            assert_eq!(
                FixedSet::new(domain, capacity).unwrap_err(),
                Error::Capacity
            );
        }
    }

    #[test]
    fn clear_keeps_storage() {
        let domain = Domain::new(8).unwrap();
        let mut set = FixedSet::new(domain, 3).unwrap();
        for key in [9, 1, 5] {
            assert_eq!(set.insert(&[key]), Ok(true));
        }
        let address = set.as_bytes().as_ptr();
        assert_eq!(set.as_bytes(), [1, 5, 9]);
        set.clear();
        assert!(set.is_empty());
        assert_eq!(set.contains_bytes(&[5]), Ok(false));
        assert_eq!(set.insert(&[7]), Ok(true));
        assert_eq!(set.as_bytes(), [7]);
        assert_eq!(set.as_bytes().as_ptr(), address);
        assert_eq!(set.capacity(), 3);
        assert_eq!(set.domain(), domain);
    }
}
