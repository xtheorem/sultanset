//! Sorting for callers whose keys are not already a sorted buffer.
//! Its allocations stay separate from the budgeted import that follows.
use crate::{
    AdaptiveSet, Domain, Error,
    adaptive::{Layout, Options, Search},
    packed::Packed,
};

/// Collect without aborting when memory runs out.
fn collect<T>(items: impl Iterator<Item = T>) -> Result<Vec<T>, Error> {
    let mut out = Vec::new();
    out.try_reserve(items.size_hint().0)
        .map_err(|_| Error::Capacity)?;
    for item in items {
        out.try_reserve(1).map_err(|_| Error::Capacity)?;
        out.push(item);
    }
    Ok(out)
}

// Stable since Rust 1.88. The array comparison is numeric big-endian order.
// Retain the first occurrence of each distinct key in the same allocation.
fn sort_fixed<const N: usize>(bytes: &mut Vec<u8>) {
    let (keys, remainder) = bytes.as_chunks_mut::<N>();
    debug_assert!(remainder.is_empty());
    keys.sort_unstable();
    deduplicate::<N>(bytes);
}

fn deduplicate<const N: usize>(bytes: &mut Vec<u8>) {
    let keys = bytes.as_chunks_mut::<N>().0;
    let mut used = 0;
    for i in 0..keys.len() {
        if used == 0 || keys[i] != keys[used - 1] {
            if used != i {
                keys[used] = keys[i];
            }
            used += 1;
        }
    }
    bytes.truncate(used * N);
}

impl Domain {
    /// Encode an integer as a key of this width, refusing any that would be
    /// truncated. `f` must still check a clipped length.
    #[inline]
    pub(crate) fn with_u64<R>(
        &self,
        value: u64,
        f: impl FnOnce(&[u8]) -> Result<R, Error>,
    ) -> Result<R, Error> {
        if self.width() < 64 && value >> self.width() != 0 {
            return Err(Error::OutOfDomain);
        }
        let len = self.byte_len();
        let bytes = value.to_be_bytes();
        if len <= 8 {
            return f(&bytes[8 - len..]);
        }
        let mut wide = [0; 128];
        wide[len - 8..len].copy_from_slice(&bytes);
        f(&wide[..len])
    }

    /// Sort and deduplicate integers into the buffer accepted by
    /// [`AdaptiveSet::try_import`] and [`Set::from_sorted_bytes`].
    ///
    /// Use this when unsorted input needs [`Options`] or a recoverable
    /// import. Otherwise call [`AdaptiveSet::from_u64`]. Sorting holds all
    /// `n` integers, duplicates included, and then the output. These
    /// allocations precede the import, so [`Options::max_bytes`] does not
    /// cover them. Values are checked after collection and sorting.
    ///
    /// ```
    /// use sultanset::{AdaptiveSet, Domain, adaptive::Options};
    /// let d = Domain::with_len(64, 10)?;
    /// let keys = d.sorted_u64([7, 2, 7])?;
    /// let tight = Options::default().with_max_bytes(15);
    /// let refused = AdaptiveSet::try_import(d, keys, tight).unwrap_err();
    /// // The sorted buffer comes back. Retry without sorting again.
    /// let set = AdaptiveSet::from_sorted(d, refused.input)?;
    /// assert_eq!(set.cardinality(), &2.into());
    /// # Ok::<(), sultanset::Error>(())
    /// ```
    ///
    /// [`Set::from_sorted_bytes`]: crate::Set::from_sorted_bytes
    pub fn sorted_u64(self, values: impl IntoIterator<Item = u64>) -> Result<Vec<u8>, Error> {
        let mut values = collect(values.into_iter())?;
        values.sort_unstable();
        values.dedup();
        Ok(Packed::sorted_integers(self, &values)?.into_bytes())
    }

    /// Sort and deduplicate fixed-width big-endian keys, as in
    /// [`Domain::sorted_u64`]. The first invalid key ends the import.
    ///
    /// Keys are copied into one buffer. If they arrive strictly increasing
    /// it is returned directly. See [Self::sort_bytes] for sorting costs.
    pub fn sorted_keys<I>(self, keys: I) -> Result<Vec<u8>, Error>
    where
        I: IntoIterator<Item: AsRef<[u8]>>,
    {
        let stride = self.byte_len();
        let keys = keys.into_iter();
        let mut bytes = Vec::new();
        let expected = keys.size_hint().0.checked_mul(stride);
        bytes
            .try_reserve_exact(expected.ok_or(Error::Capacity)?)
            .map_err(|_| Error::Capacity)?;
        let mut increasing = true;
        for key in keys {
            let key = key.as_ref();
            self.check(key)?;
            increasing &= bytes.is_empty() || &bytes[bytes.len() - stride..] < key;
            bytes.try_reserve(stride).map_err(|_| Error::Capacity)?;
            bytes.extend_from_slice(key);
        }
        self.finish_sort(bytes, increasing, usize::MAX)
    }

    /// Check fixed-width sorted input without allocating or taking ownership.
    /// Import also checks these invariants, so preflight is optional.
    pub fn validate_sorted_bytes(self, bytes: &[u8]) -> Result<(), Error> {
        Packed::validate(self, bytes)
    }

    /// Sort and deduplicate an owned buffer of fixed-width big-endian keys.
    /// Already sorted unique keys skip sorting. For unsorted input, common
    /// strides (1 to 9, 16, 32, 64 and 128 bytes) sort in place. Other
    /// strides hold one slice reference per key and another output buffer.
    /// The result may shrink before returning. Use [AdaptiveSet::from_sorted]
    /// directly to reject duplicates or descending pairs. Errors consume the
    /// input. Use [Self::validate_sorted_bytes] for a borrowed preflight and
    /// [`KeyBuffer`](crate::KeyBuffer) for input that arrives in chunks.
    /// Large unsorted 128-byte keys may use up to 16 hardware threads.
    /// Use [Self::sort_bytes_with_max_workers] to lower that ceiling.
    pub fn sort_bytes(self, bytes: Vec<u8>) -> Result<Vec<u8>, Error> {
        self.sort_bytes_with_max_workers(bytes, std::num::NonZeroUsize::MAX)
    }

    /// Like [Self::sort_bytes] with a cap including the calling thread.
    /// One forces serial execution. Smaller keys always sort serially.
    pub fn sort_bytes_with_max_workers(
        self,
        bytes: Vec<u8>,
        max_workers: std::num::NonZeroUsize,
    ) -> Result<Vec<u8>, Error> {
        let keys = bytes.chunks_exact(self.byte_len());
        if !keys.remainder().is_empty() {
            return Err(Error::WrongLength);
        }
        if !self.full_width() || !self.width().is_multiple_of(8) {
            for key in keys.clone() {
                self.check(key)?;
            }
        }
        let increasing = keys.is_sorted_by(|a, b| a < b);
        self.finish_sort(bytes, increasing, max_workers.get())
    }

    pub(crate) fn finish_sort(
        self,
        mut bytes: Vec<u8>,
        increasing: bool,
        max_workers: usize,
    ) -> Result<Vec<u8>, Error> {
        if !increasing {
            match self.byte_len() {
                1 => sort_fixed::<1>(&mut bytes),
                2 => sort_fixed::<2>(&mut bytes),
                3 => sort_fixed::<3>(&mut bytes),
                4 => sort_fixed::<4>(&mut bytes),
                5 => sort_fixed::<5>(&mut bytes),
                6 => sort_fixed::<6>(&mut bytes),
                7 => sort_fixed::<7>(&mut bytes),
                8 => sort_fixed::<8>(&mut bytes),
                9 => sort_fixed::<9>(&mut bytes),
                16 => sort_fixed::<16>(&mut bytes),
                32 => sort_fixed::<32>(&mut bytes),
                64 => sort_fixed::<64>(&mut bytes),
                128 => {
                    crate::wide_sort::sort(bytes.as_chunks_mut::<128>().0, max_workers);
                    deduplicate::<128>(&mut bytes);
                }
                stride => {
                    let keys = collect(bytes.chunks_exact(stride))?;
                    return Ok(Packed::new(self, keys)?.into_bytes());
                }
            }
        }
        bytes.shrink_to_fit();
        Ok(bytes)
    }
}

impl crate::Set {
    /// Make an optimized inventory from an editable packed list without
    /// changing it. The budget includes the live list, a copy of its keys
    /// and the buffers charged by [AdaptiveSet::optimize]. Use
    /// [Self::into_adaptive] to transfer ownership instead of copying.
    /// Rules and complements return [Error::ExpectedPacked].
    pub fn optimize(
        &self,
        goal: crate::adaptive::Goal,
        max_bytes: usize,
    ) -> Result<AdaptiveSet, Error> {
        let _ = self.packed_keys()?;
        let spare = max_bytes
            .checked_sub(self.keys.capacity())
            .ok_or(Error::Capacity)?;
        let raw = self.keys.as_bytes();
        if raw.len() > spare {
            return Err(Error::Capacity);
        }
        let mut copy = Vec::new();
        copy.try_reserve_exact(raw.len())
            .map_err(|_| Error::Capacity)?;
        copy.extend_from_slice(raw);
        AdaptiveSet::from_sorted_bytes(
            self.domain,
            copy,
            Options::default()
                .with_search(Search::Packed)
                .with_max_bytes(spare),
        )?
        .optimize(goal, spare)
    }

    /// Reuse a plain list's allocation for adaptive selection, for example
    /// after loading a snapshot or computing an intersection. Rules and
    /// complements return [Error::ExpectedPacked] without enumerating members.
    /// Consumes the list, including on error.
    pub fn into_adaptive(self, options: Options) -> Result<AdaptiveSet, Error> {
        let _ = self.packed_keys()?;
        AdaptiveSet::from_sorted_bytes(self.domain, self.keys.into_bytes(), options)
    }
}

impl AdaptiveSet {
    /// Import concatenated fixed-width big-endian keys in any order,
    /// sorting and deduplicating in the owned buffer for common strides.
    /// Use [Self::from_sorted] to reject duplicates and descending keys.
    pub fn from_bytes(domain: Domain, bytes: Vec<u8>) -> Result<Self, Error> {
        Options::default().import_bytes(domain, bytes)
    }

    /// Import integers in any order and drop duplicates, choosing the layout
    /// automatically. From a borrowed slice, pass `values.iter().copied()`.
    ///
    /// Sorting costs `O(n log n)` time and temporary buffers. For sorted keys
    /// use [`Self::from_sorted`]. To cap memory or choose a layout, pass the
    /// output of [`Domain::sorted_u64`] to [`Self::try_import`].
    ///
    /// ```
    /// use sultanset::{AdaptiveSet, Domain, Error};
    /// let set = AdaptiveSet::from_u64(Domain::with_len(64, 10)?, [7, 2, 7])?;
    /// assert_eq!(set.cardinality(), &2.into());
    /// assert!(set.contains_u64(7)? && !set.contains_u64(3)?);
    /// assert_eq!(set.count_below(7)?, 1.into());
    /// // Ten is a valid endpoint but not a valid key.
    /// assert_eq!(set.count_below(10)?, 2.into());
    /// assert_eq!(set.contains_u64(10), Err(Error::OutOfDomain));
    /// # Ok::<(), Error>(())
    /// ```
    pub fn from_u64(domain: Domain, values: impl IntoIterator<Item = u64>) -> Result<Self, Error> {
        Options::default().import_u64(domain, values)
    }

    /// Import fixed-width big-endian keys in any order and drop duplicates,
    /// choosing the layout automatically. Each key must occupy exactly
    /// [`Domain::byte_len`] bytes with zero high padding.
    ///
    /// Sorting costs `O(n log n)` comparisons and temporary buffers. To cap
    /// memory or choose a layout, pass the output of [`Domain::sorted_keys`]
    /// to [`Self::try_import`].
    ///
    /// ```
    /// use sultanset::{AdaptiveSet, Domain};
    /// let ids = [[9; 128], [4; 128], [9; 128]];
    /// let set = AdaptiveSet::from_keys(Domain::new(1024)?, ids)?;
    /// assert_eq!(set.select(1), Some(vec![9; 128]));
    /// assert_eq!(set.rank_bytes(&[9; 128])?, 1.into());
    /// # Ok::<(), sultanset::Error>(())
    /// ```
    pub fn from_keys<I>(domain: Domain, keys: I) -> Result<Self, Error>
    where
        I: IntoIterator<Item: AsRef<[u8]>>,
    {
        Options::default().import_keys(domain, keys)
    }

    /// Take ownership of strictly increasing keys, choosing the layout
    /// automatically. Duplicates and descending keys are errors. This is
    /// [`Self::from_sorted_bytes`] with default [`Options`], and does not sort.
    pub fn from_sorted(domain: Domain, bytes: Vec<u8>) -> Result<Self, Error> {
        Self::from_sorted_bytes(domain, bytes, Options::default())
    }
}

/// Override one setting at a time, starting from the defaults.
///
/// ```
/// use sultanset::adaptive::{Options, Search};
/// let options = Options::default()
///     .with_max_bytes(1 << 20)
///     .with_search(Search::Span);
/// assert_eq!(options.force, None);
/// ```
impl Options {
    /// As [AdaptiveSet::from_u64], applying these options to the sorted
    /// distinct input. Sorting precedes the [Self::max_bytes] budget.
    ///
    /// ```
    /// use sultanset::{Domain, adaptive::{Options, Search}};
    /// let stock = Options::default().with_search(Search::Regions)
    ///     .import_u64(Domain::new(1024)?, [9, 2, 2])?;
    /// assert_eq!(stock.range_count(0..9)?, 1.into());
    /// # Ok::<(), sultanset::Error>(())
    /// ```
    pub fn import_u64(
        self,
        domain: Domain,
        values: impl IntoIterator<Item = u64>,
    ) -> Result<AdaptiveSet, Error> {
        AdaptiveSet::from_sorted_bytes(domain, domain.sorted_u64(values)?, self)
    }

    /// As [AdaptiveSet::from_keys] with these options. Sorting and
    /// deduplication precede the import budget.
    pub fn import_keys<I>(self, domain: Domain, keys: I) -> Result<AdaptiveSet, Error>
    where
        I: IntoIterator<Item: AsRef<[u8]>>,
    {
        AdaptiveSet::from_sorted_bytes(domain, domain.sorted_keys(keys)?, self)
    }

    /// As [AdaptiveSet::from_bytes] with these options. The budget covers
    /// the sorted input and layout buffers, excluding sorting workspace.
    pub fn import_bytes(self, domain: Domain, bytes: Vec<u8>) -> Result<AdaptiveSet, Error> {
        AdaptiveSet::from_sorted_bytes(domain, domain.sort_bytes(bytes)?, self)
    }

    /// Set [`Options::max_bytes`].
    #[must_use]
    pub const fn with_max_bytes(mut self, max_bytes: usize) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    /// Require a layout by setting [`Options::force`].
    #[must_use]
    pub const fn with_layout(mut self, layout: Layout) -> Self {
        self.force = Some(layout);
        self
    }

    /// Set [`Options::search`].
    #[must_use]
    pub const fn with_search(mut self, search: Search) -> Self {
        self.search = search;
        self
    }
}
