//! Opt-in import that chooses how to store a finite list.
//!
//! [`AdaptiveSet`] is an immutable exact set. It checks a sorted key buffer,
//! prices a bounded family of layouts and builds the cheapest feasible one.
//! [`Layout::Packed`] keeps the caller's buffer. [`Layout::Projected`] stores
//! the common high and low bits once and repeats only the bytes needed for
//! the span between them. A sparse mask or dense bitmap can omit interior
//! constants and keep a separate sorted list of exceptions. Answers never
//! depend on the layout. The declared domain is never narrowed to fit the keys.
//!
//! ```
//! use sultanset::{Domain, Error, Rule, Set};
//! use sultanset::adaptive::{AdaptiveSet, Layout, Options};
//! // A thousand 1,024-bit identifiers that differ only in their last bytes.
//! let domain = Domain::new(1024)?;
//! let key = |i: u16| {
//!     let mut key = [0xab; 128];
//!     key[126..].copy_from_slice(&i.to_be_bytes());
//!     key
//! };
//! let bytes: Vec<u8> = (0..1000).flat_map(key).collect();
//! let packed = Options { force: Some(Layout::Packed), ..Default::default() };
//! let control = AdaptiveSet::from_sorted_bytes(domain, bytes.clone(), packed)?;
//! let stock = AdaptiveSet::from_sorted_bytes(domain, bytes, Options::default())?;
//! assert_eq!(stock.layout(), Layout::Dense);
//! assert!(stock.retained_bytes() * 50 < control.retained_bytes());
//! assert!(stock.contains_bytes(&key(7))? && !stock.contains_bytes(&key(1000))?);
//! assert!(stock.iter().eq(control.iter()));
//! let odd = Set::rule(domain, Rule::Bit(1023))?;
//! assert_eq!(stock.intersection_count(&odd)?, 500.into());
//! # Ok::<(), Error>(())
//! ```

mod algebra;
pub(crate) mod alternating;
mod coordinates;
mod explain;
pub use explain::StorageInfo;
mod integers;
mod masked;
mod merge;
mod optimize;
pub use optimize::Goal;
mod projection;
mod regions;
mod selection;
use masked::Masked;
pub use selection::{Candidate, Decision, ImportError, Search, Selection};

use crate::{Count, Domain, Error, Set};
use projection::Projection;
use std::sync::Arc;

/// How an [`AdaptiveSet`] stores its keys. Later releases may add layouts,
/// so a `match` needs a wildcard arm.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Layout {
    /// Full-width keys in the imported allocation.
    Packed,
    /// One full-width template and the varying span of each key, rounded up
    /// to whole bytes.
    Projected,
    /// A template, bit mask and sorted list of gathered keys.
    MaskedList,
    /// A template, bit mask and bitmap indexed by gathered keys.
    Dense,
    /// A masked list plus separately stored off-pattern keys.
    MaskedExceptions,
    /// A dense bitmap plus separately stored off-pattern keys.
    DenseExceptions,
    /// Prefix regions with local suffix lists, bitmaps or progressions.
    /// Enable [Search::Regions] to compare this with the ordinary layouts.
    Regional,
}

/// Import settings. Later releases may add fields. Build values with
/// `Options { max_bytes, ..Default::default() }` to stay compatible.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Options {
    /// Require this layout, even when it is larger. `None` minimizes stored
    /// logical buffer lengths, breaking ties in [Selection::offers] order.
    /// Use [AdaptiveSet::try_import] for a refusal reason and the original input.
    pub force: Option<Layout>,
    /// Limit on key and layout buffer bytes held at once during import,
    /// counted by capacity. The default is `usize::MAX`.
    ///
    /// * A packed import needs `input.capacity()`.
    /// * A projected import also holds the new buffers before it frees the
    ///   input. For `n` keys spanning `b` varying bits it needs
    ///   `input.capacity() + domain.byte_len() + n * b.div_ceil(8)`.
    /// * A mask holds the input, template, gather steps, core and full
    ///   exceptions. Forcing a dense bitmap can request exponential space.
    ///   With the default limit, a forced bitmap costing more than both
    ///   64 KiB and the input length is refused ([Decision::LimitRequired]).
    ///   Set a finite budget to opt into larger allocations.
    ///
    /// The span `b` runs from the highest to the lowest varying bit and is
    /// at least one. The limit excludes the inline size of the set, one small
    /// shared header, the cached count, allocator overhead and search
    /// scratch (see [`Search::Exceptions`]). It does not apply to later queries.
    pub max_bytes: usize,
    /// How far to search automatically. Default is [Search::Exceptions].
    pub search: Search,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            force: None,
            search: Search::default(),
            max_bytes: usize::MAX,
        }
    }
}

/// An immutable exact list with a layout chosen at import. Clones share storage.
#[derive(Clone)]
pub struct AdaptiveSet {
    pub(crate) domain: Domain,
    count: Count,
    repr: Arc<Repr>,
}

enum Repr {
    // Packed keys are immutable here, so the imported capacity stays exact.
    Packed { set: Set, capacity: usize },
    Projected(Projection),
    Masked { layout: Layout, data: Masked },
    Regional(regions::Regions),
}

impl AdaptiveSet {
    #[cfg(feature = "snapshots")]
    pub(crate) fn packed_source(&self) -> Option<&Set> {
        match self.repr.as_ref() {
            Repr::Packed { set, .. } => Some(set),
            _ => None,
        }
    }

    /// Take ownership of strictly increasing fixed-width big-endian keys, in
    /// the format of [`Set::from_sorted_bytes`]. An empty buffer is the empty set.
    ///
    /// Malformed input is reported first, with the same errors as that
    /// constructor. An input whose capacity exceeds [`Options::max_bytes`]
    /// then returns [`Error::Capacity`]. If a conversion exceeds the limit
    /// or cannot be allocated, the import keeps the packed keys, unless
    /// [`Options::force`] requires a conversion. An unavailable forced layout (including a missing
    /// exception proposal) or failed forced allocation returns
    /// [`Error::Capacity`]. Use [Self::try_import] to recover the buffer and distinguish
    /// [Decision::LimitRequired] from other refusal reasons.
    pub fn from_sorted_bytes(
        domain: Domain,
        bytes: Vec<u8>,
        options: Options,
    ) -> Result<Self, Error> {
        Self::from_sorted_bytes_explained(domain, bytes, options).map(|(set, _)| set)
    }

    /// The declared width and logical length, unchanged by the layout.
    pub fn domain(&self) -> Domain {
        self.domain
    }

    /// The layout in use.
    pub fn layout(&self) -> Layout {
        match &*self.repr {
            Repr::Packed { .. } => Layout::Packed,
            Repr::Projected(_) => Layout::Projected,
            Repr::Masked { layout, .. } => *layout,
            Repr::Regional(_) => Layout::Regional,
        }
    }

    /// Borrow the exact member count.
    pub fn cardinality(&self) -> &Count {
        &self.count
    }

    /// Validate a fixed-width big-endian key against the domain and check
    /// membership. Invalid keys are errors in every layout.
    #[inline]
    pub fn contains_bytes(&self, key: &[u8]) -> Result<bool, Error> {
        self.domain.check(key)?;
        Ok(self.contains_valid(key))
    }

    #[inline]
    fn contains_valid(&self, key: &[u8]) -> bool {
        match &*self.repr {
            // This immutable variant always owns a plain, non-inverted list.
            Repr::Packed { set, .. } => set.keys.contains(key),
            Repr::Projected(p) => p.contains(key),
            Repr::Masked { data, .. } => data.contains(key),
            Repr::Regional(r) => r.contains(key),
        }
    }

    #[cfg(feature = "roaring")]
    pub(crate) fn packed_bytes(&self) -> Option<&[u8]> {
        match &*self.repr {
            Repr::Packed { set, .. } => Some(set.keys.as_bytes()),
            _ => None,
        }
    }

    fn len(&self) -> usize {
        self.count
            .try_usize()
            .expect("every member came from a slice")
    }

    /// Visit full-width members in increasing order. Each returned key is owned.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = Vec<u8>> + '_ {
        let inner: Box<dyn ExactSizeIterator<Item = Vec<u8>> + '_> = match &*self.repr {
            Repr::Packed { set, .. } => {
                Box::new(set.keys.keys(self.domain.byte_len()).map(<[u8]>::to_vec))
            }
            Repr::Projected(p) => Box::new(p.keys().map(|key| p.restore(key))),
            Repr::Masked { data, .. } => Box::new(data.iter()),
            Repr::Regional(r) => Box::new(r.iter(0..self.len())),
        };
        inner
    }

    /// Stream members in a half-open window. Seek in sorted keys or bitmap
    /// coordinates without allocating preceding members.
    pub fn members<T: Into<Count>>(
        &self,
        range: std::ops::Range<T>,
    ) -> Result<impl Iterator<Item = Vec<u8>> + '_, Error> {
        let range = self.domain.window(range)?;
        if range.is_empty() {
            return Ok(Box::new(std::iter::empty()) as Box<dyn Iterator<Item = Vec<u8>>>);
        }
        let iter: Box<dyn Iterator<Item = Vec<u8>> + '_> = match &*self.repr {
            Repr::Packed { set, .. } => {
                Box::new(set.keys.window(&self.domain, range).map(<[u8]>::to_vec))
            }
            Repr::Projected(p) => {
                let lo = p.lower_bound(self.domain, range.start);
                let hi = p.lower_bound(self.domain, range.end);
                Box::new(p.keys().skip(lo).take(hi - lo).map(|k| p.restore(k)))
            }
            Repr::Regional(r) => {
                let start = self.rank(range.start)?.try_usize()?;
                let end = self.rank(range.end)?.try_usize()?;
                Box::new(r.iter(start..end))
            }
            Repr::Masked { data, .. } => {
                let stride = self.domain.byte_len();
                let limit = self.domain.length();
                let start = range.start.key(stride);
                let end = (range.end < limit).then(|| range.end.key(stride));
                Box::new(
                    data.seek(&start)
                        .take_while(move |key| end.as_ref().is_none_or(|hi| key < hi)),
                )
            }
        };
        Ok(iter)
    }

    #[inline]
    pub(crate) fn rank_valid(&self, key: &[u8]) -> usize {
        match &*self.repr {
            // This immutable variant always owns a plain, non-inverted list.
            Repr::Packed { set, .. } => set.keys.lower_bound(key),
            Repr::Projected(p) => p.lower_bound_bytes(key),
            Repr::Masked { data, .. } => data.rank(key),
            Repr::Regional(r) => r.rank(key),
        }
    }

    /// Count members strictly below an endpoint, including the full domain
    /// length. Bitmap rank counts from the nearer end of the bitmap.
    pub fn rank(&self, end: impl Into<Count>) -> Result<Count, Error> {
        let end = end.into();
        let limit = self.domain.length();
        if end > limit {
            return Err(Error::InvalidWindow);
        }
        if end == limit {
            return Ok(self.count.clone());
        }
        match &*self.repr {
            Repr::Packed { set, .. } => set.rank(end),
            Repr::Regional(r) => Ok(Count(r.rank(&end.key(self.domain.byte_len())).into())),
            Repr::Projected(p) => Ok(Count(p.lower_bound(self.domain, end).into())),
            Repr::Masked { data, .. } => {
                Ok(Count(data.rank(&end.key(self.domain.byte_len())).into()))
            }
        }
    }

    /// Count members in a half-open numeric window without exporting keys.
    /// The upper endpoint may equal the domain length, including 2^1024.
    pub fn range_count<T: Into<Count>>(&self, range: std::ops::Range<T>) -> Result<Count, Error> {
        let range = self.domain.window(range)?;
        if range.start == range.end {
            return Ok(0.into());
        }
        Ok(Count(self.rank(range.end)?.0 - self.rank(range.start)?.0))
    }

    /// Return the zero-based member in numeric order. Bitmap selection
    /// scans from the nearer end by member count. With exceptions, each
    /// step of a binary search may also count up to half the bitmap.
    pub fn select(&self, index: impl Into<Count>) -> Option<Vec<u8>> {
        let index = index.into();
        if index >= self.count {
            return None;
        }
        match &*self.repr {
            Repr::Packed { set, .. } => set.select(index),
            Repr::Regional(r) => {
                let i = index.try_usize().ok()?;
                r.iter(i..i + 1).next()
            }
            Repr::Projected(p) => p
                .keys()
                .nth(index.try_usize().ok()?)
                .map(|key| p.restore(key)),
            Repr::Masked { data, .. } => data.select(index.try_usize().ok()?),
        }
    }

    /// Export the sorted fixed-width key buffer accepted by the importer.
    /// Check the member limit before allocating a single output buffer.
    /// No domain, layout metadata or checksum is included.
    pub fn to_sorted_bytes(&self, limit: usize) -> Result<Vec<u8>, Error> {
        if self.len() > limit {
            return Err(Error::OutputLimit);
        }
        let mut bytes = Vec::new();
        // Product was the length of the original input.
        bytes
            .try_reserve_exact(self.domain.byte_len() * self.len())
            .map_err(|_| Error::Capacity)?;
        self.count_where(|key| {
            bytes.extend_from_slice(key);
            false
        });
        Ok(bytes)
    }

    /// Build a separate [`crate::Prepared32`] index for repeated intersections.
    /// Requires the full 32-bit domain. The conversion temporarily holds
    /// four bytes per key in addition to the two representations.
    pub fn prepare32(&self) -> Result<crate::Prepared32, Error> {
        crate::Prepared32::from_sorted(&self.to_sorted_u32(usize::MAX)?)
    }

    /// Copy a full-domain 32-bit inventory into ascending native integers.
    ///
    /// Use this to pass IDs to another bitmap library without allocating
    /// a byte buffer first. Returns [Error::WrongDomain] for any other
    /// universe and [Error::OutputLimit] before allocation if too large.
    pub fn to_sorted_u32(&self, limit: usize) -> Result<Vec<u32>, Error> {
        if self.domain != Domain::new(32)? {
            return Err(Error::WrongDomain);
        }
        if self.len() > limit {
            return Err(Error::OutputLimit);
        }
        let mut values = Vec::new();
        values
            .try_reserve_exact(self.len())
            .map_err(|_| Error::Capacity)?;
        values.resize(self.len(), 0);
        match &*self.repr {
            Repr::Packed { set, .. } => integers::packed(set.keys.keys(4), &mut values),
            Repr::Projected(p) => p.integers(&mut values),
            Repr::Masked { data, .. } => data.integers(&mut values),
            Repr::Regional(r) => {
                let mut out = values.iter_mut();
                r.count(|key| {
                    *out.next().unwrap() = u32::from_be_bytes(key.try_into().unwrap());
                    false
                });
            }
        }
        Ok(values)
    }

    /// Materialize at most `limit` keys as an independent editable set for
    /// algebra, snapshots or store operations. Check before allocating output.
    pub fn to_packed(&self, limit: usize) -> Result<Set, Error> {
        Set::from_sorted_bytes(self.domain, self.to_sorted_bytes(limit)?)
    }

    /// Count the intersection of two adaptive imports.
    /// [`Self::intersection_count`] does the same and also accepts a [`Set`].
    ///
    /// Check for disjoint cores or coordinates that line up, otherwise choose
    /// a probe direction using list lengths and bitmap words. Off-pattern keys
    /// count even when templates conflict.
    pub fn overlap(&self, other: &Self) -> Result<Count, Error> {
        if self.domain != other.domain {
            return Err(Error::WrongDomain);
        }
        if let Repr::Packed { set, .. } = &*other.repr {
            return self.count_common(set);
        }
        if let Repr::Packed { set, .. } = &*self.repr {
            return other.count_common(set);
        }
        let direct = match (&*self.repr, &*other.repr) {
            (Repr::Regional(a), Repr::Regional(b)) => Some(a.overlap(b)),
            (Repr::Projected(a), Repr::Projected(b)) => a.common(b),
            (Repr::Masked { data: a, .. }, Repr::Masked { data: b, .. }) => a.shortcut(b),
            (Repr::Masked { data, .. }, Repr::Projected(p))
            | (Repr::Projected(p), Repr::Masked { data, .. }) => data.overlap_projected(p),
            _ => None,
        };
        if let Some(n) = direct {
            return Ok(Count(n.into()));
        }
        let cost = |set: &Self| match &*set.repr {
            Repr::Masked { data, .. } => data.scan_cost(),
            _ => set.len(),
        };
        let (small, large) = if cost(self) <= cost(other) {
            (self, other)
        } else {
            (other, self)
        };
        Ok(Count(
            small.count_where(|key| large.contains_valid(key)).into(),
        ))
    }

    pub(crate) fn count_where(&self, mut accept: impl FnMut(&[u8]) -> bool) -> usize {
        match &*self.repr {
            Repr::Packed { set, .. } => set
                .keys
                .keys(self.domain.byte_len())
                .filter(|key| accept(key))
                .count(),
            Repr::Projected(p) => p.count(accept),
            Repr::Masked { data, .. } => data.count(accept),
            Repr::Regional(r) => r.count(accept),
        }
    }

    /// [`Self::count_where`] with less work per member of a bitmap.
    pub(crate) fn count_ordered(&self, accept: impl FnMut(&[u8]) -> bool) -> usize {
        match &*self.repr {
            Repr::Masked { data, .. } => data.count_by_word(accept),
            _ => self.count_where(accept),
        }
    }

    /// Visit members from `start` on, in increasing order, until `visit`
    /// returns false. Returns whether the members ran out first. Only the
    /// regional layout allocates per member.
    pub(crate) fn visit_from(&self, start: &[u8], mut visit: impl FnMut(&[u8]) -> bool) -> bool {
        match &*self.repr {
            Repr::Packed { set, .. } => {
                let width = self.domain.byte_len();
                set.keys.as_bytes()[set.keys.lower_bound(start) * width..]
                    .chunks_exact(width)
                    .all(visit)
            }
            Repr::Projected(p) => {
                let mut key = vec![0; self.domain.byte_len()];
                p.codes()[p.lower_bound_bytes(start) * p.key_bytes()..]
                    .chunks_exact(p.key_bytes())
                    .all(|code| {
                        p.restore_into(code, &mut key);
                        visit(&key)
                    })
            }
            Repr::Masked { data, .. } => data.visit_from(start, visit),
            Repr::Regional(r) => r.iter(r.rank(start)..self.len()).all(|key| visit(&key)),
        }
    }

    // Count members shared with a list, rule or edited set.
    pub(crate) fn count_common(&self, other: &Set) -> Result<Count, Error> {
        if self.domain != other.domain {
            return Err(Error::WrongDomain);
        }
        let projection = match &*self.repr {
            Repr::Packed { set, .. } => return set.count_common(other),
            Repr::Projected(p) => p,
            Repr::Regional(r) => {
                let hits = if other.base.is_none() && other.keys.len(self.domain) < self.len() {
                    let n = other
                        .keys
                        .keys(self.domain.byte_len())
                        .filter(|key| r.contains(key))
                        .count();
                    if other.inverted { self.len() - n } else { n }
                } else {
                    r.count(|key| other.contains_valid(key))
                };
                return Ok(Count(hits.into()));
            }
            Repr::Masked { data, .. } => {
                let hits = if other.base.is_some() {
                    data.count(|key| other.contains_valid(key))
                } else {
                    let common = data.overlap_packed(&other.keys);
                    if other.inverted {
                        self.len() - common
                    } else {
                        common
                    }
                };
                return Ok(Count(hits.into()));
            }
        };
        let hits = if other.base.is_some() {
            projection.count(|key| other.contains_valid(key))
        } else {
            let common = projection.overlap(&other.keys);
            if other.inverted {
                projection.keys().len() - common
            } else {
                common
            }
        };
        Ok(Count(hits.into()))
    }

    /// Capacity in bytes of all key, template, gather-step, bitmap and
    /// exception buffers, including any regional directory. Spare
    /// room in an imported packed buffer is included. The exclusions of
    /// [`Options::max_bytes`] apply. Clones report the same shared buffers.
    pub fn retained_bytes(&self) -> usize {
        match &*self.repr {
            Repr::Packed { capacity, .. } => *capacity,
            Repr::Projected(p) => p.retained_bytes(),
            Repr::Masked { data, .. } => data.retained_bytes(),
            Repr::Regional(r) => r.retained_bytes(),
        }
    }
}

impl std::fmt::Debug for AdaptiveSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdaptiveSet")
            .field("width", &self.domain.width())
            .field("count", &self.count)
            .field("layout", &self.layout())
            .field("retained_bytes", &self.retained_bytes())
            .finish_non_exhaustive()
    }
}
