use crate::{Domain, Error};

/// A mutable exact set in fixed storage whose edits never move keys.
///
/// Each of the `capacity` slots holds one fixed-width big-endian key. A
/// separate array of `u32` slot numbers keeps the members in order.
/// [`IndexedFixedSet::new`] allocates both arrays once and
/// [`IndexedFixedSet::from_buffers`] borrows them from the caller. After
/// construction no method allocates, resizes or starts a worker, including
/// when it returns an error.
///
/// # Choosing between the fixed sets
///
/// Both sets take a binary search per lookup. For capacity C and keys of S
/// bytes, their storage and largest movement per edit are:
///
/// | | [`FixedSet`](crate::FixedSet) | `IndexedFixedSet` |
/// | --- | --- | --- |
/// | Storage | C × S bytes | C × (S + 4) bytes |
/// | An edit moves at most | (C − 1) × S key bytes | 4 × (C − 1) index bytes |
/// | Sorted keys | one borrowed slice | [`keys`](Self::keys) or a copy |
///
/// An effective insertion also writes the new key once. Every comparison
/// follows a slot number to a key elsewhere in memory, so short keys and
/// workloads dominated by lookups usually favor `FixedSet`. Wide keys with
/// frequent edits favor this type. Neither type converts to the other.
///
/// Every key is checked against the [`Domain`] before anything else, so an
/// invalid key is reported as such even when the set is full. A failed call
/// leaves the set unchanged.
///
/// ```
/// use sultanset::{Domain, Error, IndexedFixedSet};
/// let domain = Domain::with_len(9, 300)?;
/// let mut set = IndexedFixedSet::new(domain, 2)?;
/// assert!(set.insert(&[1, 43])?);
/// assert!(set.insert(&[0, 7])?);
/// assert!(set.keys().eq([[0, 7], [1, 43]]));
/// assert_eq!(set.insert(&[0, 9]), Err(Error::Capacity));
/// assert!(!set.insert(&[0, 7])?); // already present, so it still fits
/// assert!(set.remove(&[1, 43])?);
/// assert!(set.insert(&[0, 9])?);
/// let mut sorted = [0; 4];
/// assert_eq!(set.write_sorted(&mut sorted)?, 4);
/// assert_eq!(sorted, [0, 7, 0, 9]);
/// # Ok::<(), Error>(())
/// ```
pub struct IndexedFixedSet<K = Vec<u8>, I = Vec<u32>> {
    domain: Domain,
    len: usize,
    // One key per slot. Only slots named by `order[..len]` hold members.
    keys: K,
    // A permutation of every slot number. The first `len` are sorted by key
    // and the rest are free.
    order: I,
}

impl IndexedFixedSet {
    /// Allocate storage for exactly `capacity` keys and start empty.
    ///
    /// A capacity of zero is valid, as is one above the domain length.
    /// Returns [`Error::Capacity`] if the capacity exceeds [`u32::MAX`], a
    /// size overflows or an allocation is refused.
    pub fn new(domain: Domain, capacity: usize) -> Result<Self, Error> {
        let slots = u32::try_from(capacity).map_err(|_| Error::Capacity)?;
        let size = capacity
            .checked_mul(domain.byte_len())
            .ok_or(Error::Capacity)?;
        let mut keys = Vec::new();
        keys.try_reserve_exact(size).map_err(|_| Error::Capacity)?;
        let mut order = Vec::new();
        order
            .try_reserve_exact(capacity)
            .map_err(|_| Error::Capacity)?;
        keys.resize(size, 0);
        order.extend(0..slots);
        Ok(Self {
            domain,
            len: 0,
            keys,
            order,
        })
    }
}

impl<'k, 'i> IndexedFixedSet<&'k mut [u8], &'i mut [u32]> {
    /// Borrow storage from the caller and start empty.
    ///
    /// The capacity is `order.len()`, and `keys` must hold exactly that many
    /// keys of [`Domain::byte_len`] bytes. Returns [`Error::WrongLength`] if
    /// it does not and [`Error::Capacity`] if the capacity exceeds
    /// [`u32::MAX`]. Neither buffer is written on an error.
    ///
    /// Existing contents are ignored. This call overwrites all of `order`,
    /// so it takes time proportional to the capacity. Key bytes are only
    /// overwritten by later insertions.
    ///
    /// ```
    /// use sultanset::{Domain, Error, IndexedFixedSet};
    /// let domain = Domain::new(1024)?;
    /// let (mut keys, mut order) = ([0; 4 * 128], [0; 4]);
    /// let mut set = IndexedFixedSet::from_buffers(domain, &mut keys, &mut order)?;
    /// assert!(set.insert(&[0x55; 128])?);
    /// assert_eq!((set.len(), set.capacity()), (1, 4));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn from_buffers(
        domain: Domain,
        keys: &'k mut [u8],
        order: &'i mut [u32],
    ) -> Result<Self, Error> {
        if order.len().checked_mul(domain.byte_len()) != Some(keys.len()) {
            return Err(Error::WrongLength);
        }
        let slots = u32::try_from(order.len()).map_err(|_| Error::Capacity)?;
        for (entry, slot) in order.iter_mut().zip(0..slots) {
            *entry = slot;
        }
        Ok(Self {
            domain,
            len: 0,
            keys,
            order,
        })
    }
}

impl<K, I> IndexedFixedSet<K, I> {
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

impl<K, I: AsRef<[u32]>> IndexedFixedSet<K, I> {
    /// Largest number of members the storage can hold.
    pub fn capacity(&self) -> usize {
        self.order.as_ref().len()
    }

    /// Slot numbers of the members in key order.
    fn live(&self) -> &[u32] {
        &self.order.as_ref()[..self.len]
    }
}

impl<K: AsRef<[u8]>, I: AsRef<[u32]>> IndexedFixedSet<K, I> {
    /// Iterate over the members in increasing order without allocating.
    ///
    /// Each item borrows [`Domain::byte_len`] bytes from the key storage.
    pub fn keys(&self) -> impl ExactSizeIterator<Item = &[u8]> {
        let (keys, stride) = (self.keys.as_ref(), self.domain.byte_len());
        self.live().iter().map(move |&slot| at(keys, stride, slot))
    }

    /// Copy the members to the front of `output` as strictly increasing,
    /// concatenated keys and return the number of bytes written.
    ///
    /// That number is [`len`](Self::len) × [`Domain::byte_len`]. Any output
    /// beyond it is left untouched. Returns [`Error::OutputLimit`] without
    /// writing anything if `output` is shorter.
    pub fn write_sorted(&self, output: &mut [u8]) -> Result<usize, Error> {
        let stride = self.domain.byte_len();
        // At most the size of the key storage, so this cannot overflow.
        let size = self.len * stride;
        let output = output.get_mut(..size).ok_or(Error::OutputLimit)?;
        let keys = self.keys.as_ref();
        // Copies of a constant size compile to plain loads and stores.
        match stride {
            4 => gather::<4>(keys, self.live(), output),
            8 => gather::<8>(keys, self.live(), output),
            16 => gather::<16>(keys, self.live(), output),
            32 => gather::<32>(keys, self.live(), output),
            64 => gather::<64>(keys, self.live(), output),
            128 => gather::<128>(keys, self.live(), output),
            _ => {
                for (target, key) in output.chunks_exact_mut(stride).zip(self.keys()) {
                    target.copy_from_slice(key);
                }
            }
        }
        Ok(size)
    }

    /// Validate a fixed-width big-endian key and check membership.
    pub fn contains_bytes(&self, key: &[u8]) -> Result<bool, Error> {
        self.domain.check(key)?;
        Ok(self.search(key).is_ok())
    }

    /// Position of a checked key in the live order, or where to insert it.
    fn search(&self, key: &[u8]) -> Result<usize, usize> {
        search(self.keys.as_ref(), self.live(), key)
    }
}

impl<K, I> IndexedFixedSet<K, I>
where
    K: AsRef<[u8]> + AsMut<[u8]>,
    I: AsRef<[u32]> + AsMut<[u32]>,
{
    /// Add a key and report whether it was absent.
    ///
    /// Returns [`Error::Capacity`] for an absent key when the set is full.
    /// A key that is already present returns `Ok(false)` even then.
    pub fn insert(&mut self, key: &[u8]) -> Result<bool, Error> {
        self.domain.check(key)?;
        let last = self.live().last();
        // Ascending input appends without a search.
        let index = if last.is_some_and(|&slot| at(self.keys.as_ref(), key.len(), slot) < key) {
            self.len
        } else {
            match self.search(key) {
                Ok(_) => return Ok(false),
                Err(index) => index,
            }
        };
        let order = self.order.as_mut();
        let &slot = order.get(self.len).ok_or(Error::Capacity)?;
        let start = slot as usize * key.len();
        self.keys.as_mut()[start..][..key.len()].copy_from_slice(key);
        order.copy_within(index..self.len, index + 1);
        order[index] = slot;
        self.len += 1;
        Ok(true)
    }

    /// Remove a key and report whether it was present. Its slot becomes the
    /// next one to be reused.
    pub fn remove(&mut self, key: &[u8]) -> Result<bool, Error> {
        self.domain.check(key)?;
        let Ok(index) = self.search(key) else {
            return Ok(false);
        };
        let order = self.order.as_mut();
        let slot = order[index];
        order.copy_within(index + 1..self.len, index);
        self.len -= 1;
        order[self.len] = slot;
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

impl<K, I: AsRef<[u32]>> std::fmt::Debug for IndexedFixedSet<K, I> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IndexedFixedSet")
            .field("width", &self.domain.width())
            .field("len", &self.len)
            .field("capacity", &self.capacity())
            .finish_non_exhaustive()
    }
}

/// The key stored in a slot.
fn at(keys: &[u8], stride: usize, slot: u32) -> &[u8] {
    &keys[slot as usize * stride..][..stride]
}

/// Search the sorted slot numbers in `order` for a key.
fn search(keys: &[u8], order: &[u32], key: &[u8]) -> Result<usize, usize> {
    // Integer comparison avoids a memcmp call per step, which costs more
    // than the comparison itself on short keys. Wider keys gain little.
    match key.len() {
        4 => {
            let target = u32::from_be_bytes(key.try_into().unwrap());
            let (slots, _) = keys.as_chunks::<4>();
            order.binary_search_by_key(&target, |&slot| u32::from_be_bytes(slots[slot as usize]))
        }
        8 => {
            let target = u64::from_be_bytes(key.try_into().unwrap());
            let (slots, _) = keys.as_chunks::<8>();
            order.binary_search_by_key(&target, |&slot| u64::from_be_bytes(slots[slot as usize]))
        }
        stride => order.binary_search_by(|&slot| at(keys, stride, slot).cmp(key)),
    }
}

/// Copy the keys named by `order` to `output`, which has room for each.
fn gather<const N: usize>(keys: &[u8], order: &[u32], output: &mut [u8]) {
    let (slots, _) = keys.as_chunks::<N>();
    let (targets, _) = output.as_chunks_mut::<N>();
    for (target, &slot) in targets.iter_mut().zip(order) {
        *target = slots[slot as usize];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// Compare every read with the model and check the slot permutation.
    fn check<K: AsRef<[u8]>, I: AsRef<[u32]>>(
        set: &IndexedFixedSet<K, I>,
        model: &BTreeSet<Vec<u8>>,
    ) {
        assert_eq!(set.len(), model.len());
        assert_eq!(set.is_empty(), model.is_empty());
        assert_eq!(set.keys().len(), model.len());
        assert!(set.keys().eq(model.iter()));
        let sorted: Vec<u8> = model.iter().flatten().copied().collect();
        // The tail beyond the members must survive.
        let mut output = vec![0xa5; sorted.len() + 3];
        assert_eq!(set.write_sorted(&mut output), Ok(sorted.len()));
        assert_eq!(output[..sorted.len()], sorted);
        assert_eq!(output[sorted.len()..], [0xa5; 3]);
        if let Some(short) = sorted.len().checked_sub(1) {
            let mut output = vec![0xa5; short];
            assert_eq!(set.write_sorted(&mut output), Err(Error::OutputLimit));
            assert!(output.iter().all(|&byte| byte == 0xa5));
        }
        let mut slots = set.order.as_ref().to_vec();
        slots.sort_unstable();
        assert!(slots.into_iter().eq(0..set.capacity() as u32));
    }

    /// Replay pseudorandom edits against a `BTreeSet` with the same limit.
    fn replay<K, I>(mut set: IndexedFixedSet<K, I>, pool: &[Vec<u8>])
    where
        K: AsRef<[u8]> + AsMut<[u8]>,
        I: AsRef<[u32]> + AsMut<[u32]>,
    {
        let mut model = BTreeSet::new();
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut refused = 0;
        for step in 0..1_200 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let key = &pool[(state >> 8) as usize % pool.len()];
            // Alternate phases that mostly fill and mostly drain.
            let filling = (step / 150) % 2 == 0;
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
            check(&set, &model);
            if step == 700 {
                set.clear();
                model.clear();
                check(&set, &model);
            }
        }
        assert!(refused > 0);
    }

    #[test]
    fn matches_a_model_at_every_byte_length() {
        for stride in 1..=128 {
            // One live bit in the top byte exercises padding at each length.
            for width in [8 * stride - 7, 8 * stride] {
                let full = Domain::new(width).unwrap();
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
                // End the clipped domain at the largest key of the pool.
                let (end, below) = pool.split_last().unwrap();
                let end = crate::Count::from_be_bytes(full, end).unwrap();
                let clipped = Domain::with_len(width, end).unwrap();
                for (domain, pool) in [(full, &pool[..]), (clipped, below)] {
                    let capacity = pool.len() / 2;
                    if capacity == 0 {
                        continue;
                    }
                    replay(IndexedFixedSet::new(domain, capacity).unwrap(), pool);
                    let mut keys = vec![0xff; capacity * stride];
                    let mut order = vec![u32::MAX; capacity];
                    let set = IndexedFixedSet::from_buffers(domain, &mut keys, &mut order);
                    replay(set.unwrap(), pool);
                }
            }
        }
    }

    #[test]
    fn invalid_keys_are_reported_before_capacity() {
        let domain = Domain::with_len(9, 300).unwrap();
        for capacity in [0, 1] {
            let mut set = IndexedFixedSet::new(domain, capacity).unwrap();
            let mut model = BTreeSet::new();
            if capacity == 1 {
                assert_eq!(set.insert(&[1, 43]), Ok(true)); // 299, the last key
                model.insert(vec![1, 43]);
            }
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
            check(&set, &model);
        }
    }

    #[test]
    fn an_empty_domain_accepts_no_key() {
        let domain = Domain::with_len(64, 0).unwrap();
        let mut set = IndexedFixedSet::new(domain, 2).unwrap();
        assert_eq!(set.insert(&[0; 8]), Err(Error::OutOfDomain));
        assert_eq!((set.len(), set.capacity()), (0, 2));
        assert_eq!(set.write_sorted(&mut []), Ok(0));
    }

    #[test]
    fn buffers_must_agree_on_the_capacity() {
        let domain = Domain::new(17).unwrap();
        for size in 0..10 {
            for capacity in 0..5 {
                let mut keys = vec![0xff; size];
                let mut order = vec![u32::MAX; capacity];
                let set = IndexedFixedSet::from_buffers(domain, &mut keys, &mut order);
                if size == 3 * capacity {
                    let set = set.unwrap();
                    assert_eq!(set.capacity(), capacity);
                    check(&set, &BTreeSet::new());
                } else {
                    assert_eq!(set.unwrap_err(), Error::WrongLength);
                    assert!(keys.iter().all(|&byte| byte == 0xff));
                    assert!(order.iter().all(|&slot| slot == u32::MAX));
                }
            }
        }
    }

    #[test]
    fn impossible_capacities_are_refused() {
        let domain = Domain::new(1024).unwrap();
        for capacity in [usize::MAX, usize::MAX / 128, usize::MAX / 128 + 1] {
            let set = IndexedFixedSet::new(domain, capacity);
            assert_eq!(set.unwrap_err(), Error::Capacity);
        }
        #[cfg(target_pointer_width = "64")]
        assert_eq!(
            IndexedFixedSet::new(Domain::new(1).unwrap(), u32::MAX as usize + 1).unwrap_err(),
            Error::Capacity
        );
    }

    #[test]
    fn buffers_have_independent_lifetimes() {
        let domain = Domain::new(16).unwrap();
        let mut keys = [0; 4];
        {
            let mut order = [0; 2];
            let mut set = IndexedFixedSet::from_buffers(domain, &mut keys, &mut order).unwrap();
            assert_eq!(set.insert(&[1, 2]), Ok(true));
        }
        assert_eq!(keys, [1, 2, 0, 0]);
    }

    #[test]
    fn edits_leave_other_keys_in_place() {
        let domain = Domain::new(1024).unwrap();
        let mut set = IndexedFixedSet::new(domain, 3).unwrap();
        for byte in [9, 1, 5] {
            assert_eq!(set.insert(&[byte; 128]), Ok(true));
        }
        let place = |set: &IndexedFixedSet, index| set.keys().nth(index).unwrap().as_ptr();
        let (middle, last) = (place(&set, 1), place(&set, 2));
        assert_eq!(set.remove(&[1; 128]), Ok(true));
        assert_eq!((place(&set, 0), place(&set, 1)), (middle, last));
        assert_eq!(set.insert(&[0; 128]), Ok(true));
        assert_eq!((place(&set, 1), place(&set, 2)), (middle, last));
        set.clear();
        assert_eq!(set.contains_bytes(&[5; 128]), Ok(false));
        assert_eq!(set.insert(&[7; 128]), Ok(true));
        assert!(set.keys().eq([[7; 128]]));
        assert_eq!((set.capacity(), set.domain()), (3, domain));
    }
}
