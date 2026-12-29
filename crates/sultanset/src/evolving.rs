//! A finite set for continuing edits.
//!
//! [`MutableSet`] divides its domain into aligned windows of up to 65,536
//! addresses and stores a region for each window that has members. A region
//! is a sorted list of 16-bit offsets or a bitmap, so an edit touches one
//! window however large the set grows.
//!
//! Every region starts as a list. [`MutableSet::optimize`] switches regions
//! to whichever form is smaller. [`MutableSet::with_auto`] opts in to an
//! experimental policy that does this during edits. Layout never affects
//! membership.
//!
//! Members that share windows are stored compactly. When every member has a
//! window to itself, each costs a directory entry with its own copy of the
//! key prefix, several times the size of a short key. Prefer [`Set`] or
//! [`AdaptiveSet`](crate::AdaptiveSet) for scattered keys that rarely change.
//! ```
//! use sultanset::{Domain, Error, evolving::MutableSet};
//! let mut set = MutableSet::new(Domain::new(64)?);
//! for id in 0..10_000u64 {
//!     set.insert(&id.to_be_bytes())?;
//! }
//! assert!(set.remove(&7u64.to_be_bytes())?);
//! assert_eq!(set.len(), 9_999);
//!
//! let before = set.stats().retained_bytes;
//! assert_eq!(set.optimize(1 << 20)?, 1);
//! assert!(set.stats().retained_bytes < before);
//! assert!(!set.contains_bytes(&7u64.to_be_bytes())?);
//! # Ok::<(), Error>(())
//! ```
use crate::{Domain, Error, Set};
use std::collections::BTreeMap;

mod region;
use region::Region;
#[cfg(test)]
mod tests;

/// Window size is 2^16 addresses, or the whole domain if that is smaller.
const WINDOW: u64 = 1 << 16;
/// Key bytes that select an offset within a window.
const SUFFIX: usize = 2;

/// Storage and maintenance counters, kept up to date by every edit.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub struct Stats {
    /// Windows with at least one member.
    pub regions: usize,
    /// Regions stored as bitmaps.
    pub dense_regions: usize,
    /// Conversions in either direction over the life of the set, both
    /// explicit and automatic. Clones start with the original's total.
    pub conversions: usize,
    /// Total size of the buffers those conversions allocated.
    pub conversion_bytes: usize,
    /// Number of sparse buffers successfully shrunk, explicitly or on deletion.
    pub compactions: usize,
    /// Cumulative replacement buffer bytes charged for compactions.
    pub compaction_bytes: usize,
    /// Member buffer capacity, key prefixes and directory entries in bytes.
    /// Excludes spare room in directory nodes, allocator overhead and the
    /// set's own fixed fields.
    pub retained_bytes: usize,
}

/// An editable finite set over 1- to 1,024-bit addresses.
///
/// Keys are fixed-width big-endian bytes, as in [`Set`]. A single edit moves
/// at most one window's list, 128 KiB, plus any conversion.
pub struct MutableSet {
    domain: Domain,
    /// Regions by key prefix, in key order. No region is empty.
    regions: BTreeMap<Box<[u8]>, Region>,
    /// Bitmap length in words for every region.
    words: usize,
    len: usize,
    auto: AutoBudget,
    stats: Stats,
}

/// Independent per-call limits. A copy is spent across the entire batch.
#[derive(Clone, Copy, Debug, Default)]
struct AutoBudget {
    convert: usize,
    compact: usize,
}

/// Copies hold the same members in the same layouts, without the spare room
/// of the original lists. Their retained bytes are counted afresh.
impl Clone for MutableSet {
    fn clone(&self) -> Self {
        let regions = self.regions.clone();
        let retained_bytes = regions
            .iter()
            .map(|(prefix, region)| entry_bytes(prefix) + region.buffer_bytes())
            .sum();
        Self {
            domain: self.domain,
            regions,
            words: self.words,
            len: self.len,
            auto: self.auto,
            stats: Stats {
                retained_bytes,
                ..self.stats
            },
        }
    }
}

impl MutableSet {
    /// Create an empty set whose layout changes only through
    /// [`optimize`](Self::optimize).
    pub fn new(domain: Domain) -> Self {
        let window = domain.length().try_u64().unwrap_or(WINDOW).min(WINDOW);
        Self {
            domain,
            regions: BTreeMap::new(),
            words: window.div_ceil(64) as usize,
            len: 0,
            auto: AutoBudget::default(),
            stats: Stats::default(),
        }
    }

    /// Experimental. Let edits convert the regions they touch.
    ///
    /// `max_bytes` limits the replacement buffers allocated for conversions
    /// by each [`assign`](Self::assign) or
    /// [`assign_batch`](Self::assign_batch) call. It limits neither ordinary
    /// growth nor the total over many calls. A full window needs 8,192 bytes
    /// to become a bitmap, and zero prevents every conversion.
    ///
    /// A region converts only when the other form is clearly smaller and
    /// enough effective edits have landed in it since its last conversion.
    /// A list must reach 5/4 of the bitmap's size, a bitmap must fall to
    /// where a list needs half. Each quick reversal doubles the edits
    /// required, up to 64 times the initial number. The check takes constant
    /// time and there is no background work. Reads are not observed, and
    /// regions that receive no edits keep their layout. Removing a region's
    /// last member discards its history.
    #[must_use]
    pub fn with_auto(mut self, max_bytes: usize) -> Self {
        self.auto.convert = max_bytes;
        self
    }

    /// Opt into best-effort sparse list compaction on deletion. Independent
    /// of [`Self::with_auto`]. A list above 64 slots, at most a quarter full,
    /// can shrink to twice its length. The sum of replacement buffers is
    /// bounded by `max_bytes` per editing call. Zero disables it (default).
    /// If the allocation fails the deletion stands and capacity is retained.
    #[must_use]
    pub fn with_auto_compaction(mut self, max_bytes: usize) -> Self {
        self.auto.compact = max_bytes;
        self
    }

    /// The width and logical length shared by all members.
    pub fn domain(&self) -> Domain {
        self.domain
    }

    /// Exact number of members.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the set has no members.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Current storage and maintenance counters, in constant time.
    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// Validate a fixed-width big-endian key and check membership.
    pub fn contains_bytes(&self, key: &[u8]) -> Result<bool, Error> {
        self.domain.check(key)?;
        let (prefix, offset) = split(key);
        Ok(self
            .regions
            .get(prefix)
            .is_some_and(|region| region.contains(offset)))
    }

    /// Insert a key. Returns true for a new member.
    pub fn insert(&mut self, key: &[u8]) -> Result<bool, Error> {
        self.assign(key, true)
    }

    /// Remove a key. Returns true if it was a member.
    pub fn remove(&mut self, key: &[u8]) -> Result<bool, Error> {
        self.assign(key, false)
    }

    /// Assign membership. Returns true if the set changed. On error the set
    /// is unchanged.
    pub fn assign(&mut self, key: &[u8], present: bool) -> Result<bool, Error> {
        self.domain.check(key)?;
        let mut budget = self.auto;
        self.assign_valid(key, present, &mut budget)
    }

    /// Assign one membership value to concatenated big-endian keys, in any
    /// order. Returns the number of memberships that changed, so a duplicate
    /// counts once. Sorted keys are cheapest to insert.
    ///
    /// Every key is checked before the first edit. On error the membership
    /// is unchanged, though automatic conversions may remain.
    pub fn assign_batch(&mut self, keys: &[u8], present: bool) -> Result<usize, Error> {
        let keys = keys.chunks_exact(self.domain.byte_len());
        if !keys.remainder().is_empty() {
            return Err(Error::WrongLength);
        }
        for key in keys.clone() {
            self.domain.check(key)?;
        }
        // Only insertions can fail. Record them so that they can be undone.
        let mut inserted = Vec::new();
        if present {
            inserted
                .try_reserve_exact(keys.len())
                .map_err(|_| Error::Capacity)?;
        }
        let mut budget = self.auto;
        let mut changed = 0;
        for key in keys {
            match self.assign_valid(key, present, &mut budget) {
                Ok(false) => {}
                Ok(true) => {
                    changed += 1;
                    if present {
                        inserted.push(key);
                    }
                }
                Err(error) => {
                    for key in inserted {
                        self.assign_valid(key, false, &mut AutoBudget::default())?;
                    }
                    return Err(error);
                }
            }
        }
        Ok(changed)
    }

    /// `budget` is what remains for automatic conversions in this call.
    fn assign_valid(
        &mut self,
        key: &[u8],
        present: bool,
        budget: &mut AutoBudget,
    ) -> Result<bool, Error> {
        let (prefix, offset) = split(key);
        let Some(region) = self.regions.get_mut(prefix) else {
            if present {
                self.create(prefix, offset)?;
            }
            return Ok(present);
        };
        if present && self.len == usize::MAX {
            // Only a 32-bit target can get here, with 2^32 - 1 members.
            return if region.contains(offset) {
                Ok(false)
            } else {
                Err(Error::Capacity)
            };
        }
        let before = region.buffer_bytes();
        if !region.assign(offset, present)? {
            return Ok(false);
        }
        if present {
            self.len += 1;
        } else {
            self.len -= 1;
        }
        if region.len() == 0 {
            self.stats.retained_bytes -= entry_bytes(prefix) + before;
            self.stats.dense_regions -= usize::from(region.is_dense());
            self.stats.regions -= 1;
            self.regions.remove(prefix);
            return Ok(true);
        }
        if budget.convert > 0
            && let Some(bytes) = region.auto(self.words, budget.convert)
        {
            budget.convert = budget.convert.saturating_sub(bytes);
            self.stats.converted(region, bytes);
        }
        if !present && budget.compact > 0 {
            let charged = region.trim(budget.compact);
            if charged > 0 {
                budget.compact -= charged;
                self.stats.compacted(charged);
            }
        }
        self.stats.resized(before, region.buffer_bytes());
        Ok(true)
    }

    fn create(&mut self, prefix: &[u8], offset: u16) -> Result<(), Error> {
        let len = self.len.checked_add(1).ok_or(Error::Capacity)?;
        let mut owned = Vec::new();
        owned
            .try_reserve_exact(prefix.len())
            .map_err(|_| Error::Capacity)?;
        owned.extend_from_slice(prefix);
        let mut region = Region::new(self.words);
        region.assign(offset, true)?;
        self.stats.regions += 1;
        self.stats.retained_bytes += entry_bytes(prefix) + region.buffer_bytes();
        self.regions.insert(owned.into_boxed_slice(), region);
        self.len = len;
        Ok(())
    }

    /// Reclaim spare capacity in sparse regions, returning retained bytes
    /// released. By default deletion keeps capacity until a region empties,
    /// changes layout or the caller explicitly compacts it.
    ///
    /// This preserves layouts and conversion counters. The budget covers
    /// replacement buffers allocated by this call, in key order. Unaffordable
    /// lists are skipped. A failed allocation returns [`Error::Capacity`]
    /// and leaves earlier compactions intact. Process RSS may stay unchanged.
    pub fn compact(&mut self, max_bytes: usize) -> Result<usize, Error> {
        let before = self.stats.retained_bytes;
        let mut left = max_bytes;
        for region in self.regions.values_mut() {
            if left == 0 {
                break;
            }
            let old = region.buffer_bytes();
            let charged = region.compact(left)?;
            if charged != 0 {
                left -= charged;
                self.stats.compacted(charged);
                self.stats.resized(old, charged);
            }
        }
        Ok(before - self.stats.retained_bytes)
    }

    /// Switch each region to a list or bitmap, whichever needs fewer bytes,
    /// and return how many were converted. Conversions never raise
    /// [`Stats::retained_bytes`]. Ties keep the current form.
    ///
    /// `max_bytes` limits the total size of replacement buffers allocated by
    /// this call. Regions are visited in key order, and any whose replacement
    /// does not fit in what remains is skipped. Repeat the call to continue.
    /// Zero converts nothing. The scan itself visits every region.
    ///
    /// Returns [`Error::Capacity`] if an allocation fails. Earlier
    /// conversions remain, and membership never changes.
    pub fn optimize(&mut self, max_bytes: usize) -> Result<usize, Error> {
        let mut left = max_bytes;
        let mut converted = 0;
        for region in self.regions.values_mut() {
            let before = region.buffer_bytes();
            if let Some(bytes) = region.optimize(self.words, left)? {
                left = left.saturating_sub(bytes);
                converted += 1;
                self.stats.converted(region, bytes);
                self.stats.resized(before, bytes);
            }
        }
        Ok(converted)
    }

    // Emit the prefix and big-endian offset separately to avoid assembling
    // temporary wide keys. Directory and region iteration are both sorted.
    fn visit_parts(&self, mut emit: impl FnMut(&[u8], &[u8])) {
        let start = SUFFIX - self.domain.byte_len().min(SUFFIX);
        for (prefix, region) in &self.regions {
            region.for_each(|offset| emit(prefix, &offset.to_be_bytes()[start..]));
        }
    }

    /// Write the live keys in increasing big-endian order without allocating.
    /// Returns bytes written. Any remaining output is untouched. If the
    /// buffer is too short, return [`Error::OutputLimit`] before writing.
    pub fn write_sorted(&self, output: &mut [u8]) -> Result<usize, Error> {
        let stride = self.domain.byte_len();
        if self.len > output.len() / stride {
            return Err(Error::OutputLimit);
        }
        let mut slots = output.chunks_exact_mut(stride);
        self.visit_parts(|prefix, suffix| {
            let (hi, lo) = slots.next().unwrap().split_at_mut(prefix.len());
            hi.copy_from_slice(prefix);
            lo.copy_from_slice(suffix);
        });
        Ok(self.len * stride)
    }

    /// Copy at most `limit` members into an independent [`Set`] for algebra,
    /// snapshots or store operations. Returns [`Error::OutputLimit`] before
    /// allocating if there are more.
    pub fn to_packed(&self, limit: usize) -> Result<Set, Error> {
        if self.len > limit {
            return Err(Error::OutputLimit);
        }
        let stride = self.domain.byte_len();
        let size = self.len.checked_mul(stride).ok_or(Error::Capacity)?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(size).map_err(|_| Error::Capacity)?;
        self.visit_parts(|prefix, suffix| {
            bytes.extend_from_slice(prefix);
            bytes.extend_from_slice(suffix);
        });
        Set::from_sorted_bytes(self.domain, bytes)
    }
}

impl Stats {
    fn compacted(&mut self, bytes: usize) {
        self.compactions = self.compactions.saturating_add(1);
        self.compaction_bytes = self.compaction_bytes.saturating_add(bytes);
    }

    /// Record a conversion that has just produced `region`.
    fn converted(&mut self, region: &Region, bytes: usize) {
        self.conversions = self.conversions.saturating_add(1);
        self.conversion_bytes = self.conversion_bytes.saturating_add(bytes);
        if region.is_dense() {
            self.dense_regions += 1;
        } else {
            self.dense_regions -= 1;
        }
    }

    fn resized(&mut self, before: usize, after: usize) {
        self.retained_bytes = self.retained_bytes - before + after;
    }
}

/// Split a checked key into its window prefix and the offset within it.
fn split(key: &[u8]) -> (&[u8], u16) {
    let (prefix, suffix) = key.split_at(key.len().saturating_sub(SUFFIX));
    let offset = suffix
        .iter()
        .fold(0, |offset, &b| offset << 8 | u16::from(b));
    (prefix, offset)
}

/// Directory cost of one region, apart from its member buffer.
fn entry_bytes(prefix: &[u8]) -> usize {
    size_of::<(Box<[u8]>, Region)>() + prefix.len()
}

impl std::fmt::Debug for MutableSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MutableSet")
            .field("width", &self.domain.width())
            .field("len", &self.len)
            .field("auto", &self.auto)
            .field("stats", &self.stats)
            .finish_non_exhaustive()
    }
}
