//! Workload-aware re-optimization of an immutable [`AdaptiveSet`].
//!
//! [`AdaptiveSet::optimize`] chooses a storage layout for an existing inventory
//! according to a [`Goal`] while preserving the declared [`Domain`](crate::Domain),
//! every query answer and the caller's peak buffer budget.

use super::{
    AdaptiveSet, Layout, Repr,
    masked::{Mask, Masked},
    projection::{Projection, Span},
    regions,
};
use crate::{Error, Set};
use std::sync::Arc;

/// Maximum dense bitmap payload bytes considered automatically by
/// [`Goal::Membership`] (2 MiB, i.e. 2^24 coordinates).
///
/// This policy limits initialization cost. Cache sizes and the number of
/// probes needed to recover that cost depend on the machine and workload.
const MEMBERSHIP_MAX_BITMAP_BYTES: usize = 2 << 20;

/// Maximum dense bitmap payload bytes per covered member for
/// [`Goal::Membership`] (at least ~0.2% occupancy in the varying-bit space).
const MEMBERSHIP_MAX_BYTES_PER_KEY: usize = 64;

/// Minimum member count before [`Goal::Membership`] converts an inventory.
/// Small inventories have short binary searches even for wide keys.
const MEMBERSHIP_MIN_MEMBERS: usize = 16;

/// Maximum exception share (`exceptions * DENOM <= members`) for
/// [`Goal::Membership`] to prefer [`Layout::DenseExceptions`].
const MEMBERSHIP_MAX_EXCEPTION_DENOM: usize = 8;

/// Optimization target for [`AdaptiveSet::optimize`]. Later releases may add
/// goals, so a `match` needs a wildcard arm.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[non_exhaustive]
pub enum Goal {
    /// Minimize retained storage bytes across all seven layout families,
    /// including [`Search::Regions`](super::Search::Regions).
    ///
    /// Keeps the current representation on ties or when no smaller layout fits
    /// the budget. If the cheapest candidate fails to allocate or overruns the
    /// budget after allocator rounding, tries the next cheaper candidate before
    /// falling back to sharing the current representation.
    Space,
    /// Prefer faster point membership (`contains_bytes` / `contains_u64`) using
    /// an evidence-backed conservative policy:
    ///
    /// 1. Prefer a direct bitmap ([`Layout::Dense`]) when the inventory has at
    ///    least 16 members and the bitmap payload is at most 2 MiB and at most
    ///    64 bytes per member.
    /// 2. Otherwise prefer [`Layout::DenseExceptions`] when at most 1/8 of
    ///    members are exceptions and the dense core satisfies the same bitmap
    ///    bounds.
    /// 3. Otherwise prefer [`Layout::Regional`] when regional planning achieves
    ///    at most 0.5 bytes per member (indicating O(1) progression/bitmap
    ///    leaves dominate over suffix binary search).
    /// 4. Otherwise, for 4- or 8-byte keys currently in [`Layout::Projected`]
    ///    (or suffix-dominated [`Layout::Regional`]), convert to
    ///    [`Layout::Packed`] to use direct `u32`/`u64` binary search.
    /// 5. Otherwise share the current representation unchanged.
    Membership,
}

/// Borrowed or temporarily materialized sorted key buffer.
enum Keys<'a> {
    Borrowed(&'a [u8]),
    Materialized(Vec<u8>),
}

impl Keys<'_> {
    fn as_bytes(&self) -> &[u8] {
        match self {
            Self::Borrowed(bytes) => bytes,
            Self::Materialized(bytes) => bytes,
        }
    }

    fn extra_capacity(&self) -> usize {
        match self {
            Self::Borrowed(_) => 0,
            Self::Materialized(bytes) => bytes.capacity(),
        }
    }

    fn into_owned_if_materialized(self) -> Option<Vec<u8>> {
        match self {
            Self::Borrowed(_) => None,
            Self::Materialized(bytes) => Some(bytes),
        }
    }
}

fn dense_core_bytes(mask: &Mask) -> Option<usize> {
    let shift: u32 = mask.variables().try_into().ok()?;
    let bits = 1usize.checked_shl(shift)?;
    Some(bits.div_ceil(8))
}

fn dense_eligible(mask: &Mask, covered_members: usize) -> bool {
    if covered_members < MEMBERSHIP_MIN_MEMBERS {
        return false;
    }
    let Some(core) = dense_core_bytes(mask) else {
        return false;
    };
    core <= MEMBERSHIP_MAX_BITMAP_BYTES
        && core <= covered_members.saturating_mul(MEMBERSHIP_MAX_BYTES_PER_KEY)
}

impl AdaptiveSet {
    /// Return an immutable set with the same domain and members, optionally
    /// converted to a layout better suited to `goal`.
    ///
    /// # Cost and budget semantics
    ///
    /// `max_bytes` bounds the peak key and layout buffer bytes held at once
    /// during optimization, counted by buffer capacity:
    ///
    /// - `self` stays live throughout the call, so `self.retained_bytes()` is
    ///   always charged first. If `self.retained_bytes() > max_bytes`, this
    ///   returns [`Error::Capacity`] without allocating.
    /// - If `self` is already [`Layout::Packed`], its key buffer is borrowed
    ///   directly with zero materialization, so peak buffer usage is
    ///   `self.retained_bytes() + new_retained_bytes`.
    /// - Otherwise, inspecting or building a different layout requires
    ///   temporarily materializing full-width sorted keys (`self.cardinality() *
    ///   self.domain().byte_len()` bytes). Peak buffer usage is then
    ///   `self.retained_bytes() + materialized_capacity + new_retained_bytes`
    ///   (except when converting directly into [`Layout::Packed`], which reuses
    ///   the materialized buffer without a second copy).
    /// - If materialization or a candidate layout would exceed `max_bytes`, or
    ///   if an allocation fails, `optimize` falls back to a cheaper affordable
    ///   candidate (under [`Goal::Space`]) or shares `self` via an `Arc` clone
    ///   without returning an error.
    /// - As in [`Options::max_bytes`](super::Options::max_bytes), the budget
    ///   excludes the inline size of the set, one small shared header, the
    ///   cached count, allocator overhead and bounded search scratch (up to
    ///   256 KiB for exception search and 2 KiB for regional planning).
    /// - Passing `usize::MAX` removes the peak cap; [`Goal::Membership`] still
    ///   applies its built-in 2 MiB / 64 bytes-per-key bitmap guardrails.
    ///
    /// On success, the returned set always has the same [`Domain`](crate::Domain),
    /// identical answers to every query and `result.retained_bytes() <= max_bytes`.
    pub fn optimize(&self, goal: Goal, max_bytes: usize) -> Result<Self, Error> {
        let current_bytes = self.retained_bytes();
        if current_bytes > max_bytes {
            return Err(Error::Capacity);
        }
        match goal {
            Goal::Space => self.optimize_space(max_bytes),
            Goal::Membership => self.optimize_membership(max_bytes),
        }
    }

    fn wrap_repr(&self, repr: Repr) -> Self {
        Self {
            domain: self.domain,
            count: self.count.clone(),
            repr: Arc::new(repr),
        }
    }

    /// Borrow packed keys directly or materialize full-width sorted keys within
    /// `spare` bytes. Returns `None` if materialization does not fit or cannot
    /// allocate.
    fn materialize_keys(&self, spare: usize) -> Option<Keys<'_>> {
        if let Repr::Packed { set, .. } = &*self.repr {
            return Some(Keys::Borrowed(set.keys.as_bytes()));
        }
        let stride = self.domain.byte_len();
        let raw_len = self.len().checked_mul(stride)?;
        if raw_len > spare {
            return None;
        }
        let mut buf = Vec::new();
        buf.try_reserve_exact(raw_len).ok()?;
        if buf.capacity() > spare {
            return None;
        }
        self.count_where(|key| {
            buf.extend_from_slice(key);
            false
        });
        debug_assert_eq!(buf.len(), raw_len);
        Some(Keys::Materialized(buf))
    }

    fn build_packed_copy(&self, raw: &[u8], spare: usize) -> Result<Self, Error> {
        if raw.len() > spare {
            return Err(Error::Capacity);
        }
        let mut copy = Vec::new();
        copy.try_reserve_exact(raw.len())
            .map_err(|_| Error::Capacity)?;
        let cap = copy.capacity();
        if cap > spare {
            return Err(Error::Capacity);
        }
        copy.extend_from_slice(raw);
        let set = Set::from_sorted_bytes(self.domain, copy)?;
        Ok(self.wrap_repr(Repr::Packed { set, capacity: cap }))
    }

    fn build_packed_owned(&self, buf: Vec<u8>) -> Result<Self, Error> {
        let cap = buf.capacity();
        let set = Set::from_sorted_bytes(self.domain, buf)?;
        Ok(self.wrap_repr(Repr::Packed { set, capacity: cap }))
    }

    fn optimize_space(&self, max_bytes: usize) -> Result<Self, Error> {
        let current_bytes = self.retained_bytes();
        let members = self.len();
        if members == 0 {
            if current_bytes == 0 {
                return Ok(self.clone());
            }
            // An empty packed set uses zero buffer bytes and needs no allocation.
            let empty = Set::from_sorted_bytes(self.domain, Vec::new())?;
            return Ok(self.wrap_repr(Repr::Packed {
                set: empty,
                capacity: 0,
            }));
        }

        let spare_after_self = max_bytes - current_bytes;
        if spare_after_self == 0 {
            return Ok(self.clone());
        }

        let Some(keys_holder) = self.materialize_keys(spare_after_self) else {
            return Ok(self.clone());
        };
        let raw = keys_holder.as_bytes();
        let materialized_cap = keys_holder.extra_capacity();
        let build_spare = spare_after_self - materialized_cap;
        let stride = self.domain.byte_len();
        let chunks = raw.chunks_exact(stride);

        // Price all seven layout families. Order matches Selection::offers tie-breaking.
        let packed_bytes = raw.len();
        let span = Span::observe(chunks.clone());
        let projected_bytes = span.bytes(members, stride);
        let mask = Mask::observe(chunks.clone(), stride);
        let masked_list_bytes = mask.bytes(members, stride, false);
        let dense_bytes = mask.bytes(members, stride, true);
        let robust = mask.refine(chunks.clone(), stride);
        let masked_exc_bytes = robust.and_then(|p| p.mask(false).bytes(members, stride, false));
        let dense_exc_bytes = robust.and_then(|p| p.mask(true).bytes(members, stride, true));
        let mut regional_plan = regions::Plan::search(raw, stride).ok();
        let regional_bytes = regional_plan.as_ref().map(regions::Plan::cost);

        // Collect strictly smaller candidates (current wins ties) that fit the peak budget.
        let candidates = [
            (0usize, Layout::Packed, Some(packed_bytes)),
            (1, Layout::Projected, Some(projected_bytes)),
            (2, Layout::MaskedList, masked_list_bytes),
            (3, Layout::Dense, dense_bytes),
            (4, Layout::MaskedExceptions, masked_exc_bytes),
            (5, Layout::DenseExceptions, dense_exc_bytes),
            (6, Layout::Regional, regional_bytes),
        ];

        let mut offers = [(0, 0, Layout::Packed); 7];
        let mut count = 0;
        let reused_materialized_packed = materialized_cap > 0;
        for (order, layout, bytes) in candidates {
            let Some(size) = bytes else {
                continue;
            };
            if size > isize::MAX as usize || size >= current_bytes {
                continue;
            }
            // Reusing the already-materialized buffer for Packed adds zero bytes;
            // every other layout must fit inside build_spare.
            let fits = if layout == Layout::Packed && reused_materialized_packed {
                materialized_cap < current_bytes
            } else {
                size <= build_spare
            };
            if fits {
                offers[count] = (size, order, layout);
                count += 1;
            }
        }

        // Cheapest first, breaking ties in standard layout order.
        let offers = &mut offers[..count];
        offers.sort_unstable_by_key(|&(size, order, _)| (size, order));

        let mut use_materialized_packed = false;
        for &(_size, _order, layout) in offers.iter() {
            let built = match layout {
                #[cfg(test)]
                _ if fail_build_once() => Err(Error::Capacity),
                Layout::Packed => {
                    if reused_materialized_packed {
                        use_materialized_packed = true;
                        break;
                    }
                    self.build_packed_copy(raw, build_spare)
                }
                Layout::Projected => Projection::new(span, chunks.clone(), stride, build_spare)
                    .map(|p| self.wrap_repr(Repr::Projected(p))),
                Layout::MaskedList => Masked::new(mask, chunks.clone(), stride, false, build_spare)
                    .map(|data| self.wrap_repr(Repr::Masked { layout, data })),
                Layout::Dense => Masked::new(mask, chunks.clone(), stride, true, build_spare)
                    .map(|data| self.wrap_repr(Repr::Masked { layout, data })),
                Layout::MaskedExceptions => {
                    let plan = *robust.expect("priced proposal").mask(false);
                    Masked::new(plan, chunks.clone(), stride, false, build_spare)
                        .map(|data| self.wrap_repr(Repr::Masked { layout, data }))
                }
                Layout::DenseExceptions => {
                    let plan = *robust.expect("priced proposal").mask(true);
                    Masked::new(plan, chunks.clone(), stride, true, build_spare)
                        .map(|data| self.wrap_repr(Repr::Masked { layout, data }))
                }
                Layout::Regional => match regional_plan.take() {
                    Some(plan) => plan
                        .build(raw, stride, build_spare)
                        .map(|r| self.wrap_repr(Repr::Regional(r))),
                    None => Err(Error::Capacity),
                },
            };

            if let Ok(candidate) = built {
                // Guard against allocator over-allocation breaking the strict improvement
                // or peak budget invariant.
                let new_bytes = candidate.retained_bytes();
                if new_bytes < current_bytes && new_bytes <= build_spare {
                    return Ok(candidate);
                }
            }
        }

        if use_materialized_packed {
            let buf = keys_holder
                .into_owned_if_materialized()
                .expect("materialized buffer");
            if let Ok(packed) = self.build_packed_owned(buf)
                && packed.retained_bytes() < current_bytes
            {
                return Ok(packed);
            }
        }

        Ok(self.clone())
    }

    fn optimize_membership(&self, max_bytes: usize) -> Result<Self, Error> {
        let current_bytes = self.retained_bytes();
        let members = self.len();

        // Keep direct bitmaps and avoid conversion overhead on tiny sets.
        if members < MEMBERSHIP_MIN_MEMBERS || self.layout() == Layout::Dense {
            return Ok(self.clone());
        }

        let spare_after_self = max_bytes - current_bytes;
        if spare_after_self == 0 {
            return Ok(self.clone());
        }

        let Some(keys_holder) = self.materialize_keys(spare_after_self) else {
            return Ok(self.clone());
        };
        let raw = keys_holder.as_bytes();
        let materialized_cap = keys_holder.extra_capacity();
        let build_spare = spare_after_self - materialized_cap;
        let stride = self.domain.byte_len();
        let chunks = raw.chunks_exact(stride);

        // Tier 1: Direct bitmap (O(1) lookup without exception list).
        let mask = Mask::observe(chunks.clone(), stride);
        if dense_eligible(&mask, members)
            && let Some(total) = mask.bytes(members, stride, true)
            && total <= isize::MAX as usize
            && total <= build_spare
            && let Ok(data) = Masked::new(mask, chunks.clone(), stride, true, build_spare)
            && data.retained_bytes() <= build_spare
        {
            return Ok(self.wrap_repr(Repr::Masked {
                layout: Layout::Dense,
                data,
            }));
        }

        // Tier 2: Dense bitmap with rare exceptions (<= 1/8 of keys).
        if let Some(proposal) = mask.refine(chunks.clone(), stride) {
            let dexc = *proposal.mask(true);
            let exc = dexc.exceptions();
            let covered = members.saturating_sub(exc);
            if exc.saturating_mul(MEMBERSHIP_MAX_EXCEPTION_DENOM) <= members
                && dense_eligible(&dexc, covered)
            {
                if self.layout() == Layout::DenseExceptions {
                    return Ok(self.clone());
                }
                if let Some(total) = dexc.bytes(members, stride, true)
                    && total <= isize::MAX as usize
                    && total <= build_spare
                    && let Ok(data) = Masked::new(dexc, chunks.clone(), stride, true, build_spare)
                    && data.retained_bytes() <= build_spare
                {
                    return Ok(self.wrap_repr(Repr::Masked {
                        layout: Layout::DenseExceptions,
                        data,
                    }));
                }
            }
        }

        // Tier 3: Use bytes per key as a proxy for progression/bitmap coverage.
        if let Ok(plan) = regions::Plan::search(raw, stride) {
            let cost = plan.cost();
            if cost.saturating_mul(2) <= members {
                if self.layout() == Layout::Regional {
                    return Ok(self.clone());
                }
                if cost <= build_spare
                    && let Ok(r) = plan.build(raw, stride, build_spare)
                    && r.retained_bytes() <= build_spare
                {
                    return Ok(self.wrap_repr(Repr::Regional(r)));
                }
            }
        }

        // Tier 4: On 4- or 8-byte keys, Packed uses direct u32/u64 binary search,
        // avoiding Projected's bit projection and Regional's suffix slice search.
        // Reuses the already-materialized buffer at zero additional memory cost.
        if (stride == 4 || stride == 8)
            && (self.layout() == Layout::Projected
                || (self.layout() == Layout::Regional && current_bytes.saturating_mul(2) > members))
            && let Some(buf) = keys_holder.into_owned_if_materialized()
            && let Ok(packed) = self.build_packed_owned(buf)
        {
            return Ok(packed);
        }

        Ok(self.clone())
    }
}

#[cfg(test)]
thread_local! {
    // Decrementing counter to fail the first N candidate builds in Goal::Space.
    static FAIL_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn fail_build_once() -> bool {
    FAIL_BUILDS.with(|n| {
        let cur = n.get();
        if cur > 0 {
            n.set(cur - 1);
            true
        } else {
            false
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Domain, adaptive::Options};

    #[test]
    fn space_shares_current_on_tie() {
        let d = Domain::new(64).unwrap();
        let raw: Vec<u8> = (0..1024u64).flat_map(|i| (i * 17).to_be_bytes()).collect();
        let first = AdaptiveSet::from_sorted_bytes(d, raw, Options::default()).unwrap();
        let shrunk = first.optimize(Goal::Space, usize::MAX).unwrap();
        assert_eq!(shrunk.layout(), Layout::Regional);
        assert!(shrunk.retained_bytes() < first.retained_bytes());
        // Optimizing again ties current and shares the same Arc<Repr>.
        let again = shrunk.optimize(Goal::Space, usize::MAX).unwrap();
        assert!(Arc::ptr_eq(&shrunk.repr, &again.repr));
    }

    #[test]
    fn space_falls_back_to_next_cheaper_candidate_on_allocation_failure() {
        let d = Domain::new(64).unwrap();
        let raw: Vec<u8> = (0..2048u64).flat_map(|i| (i * 8).to_be_bytes()).collect();
        let packed = AdaptiveSet::from_sorted_bytes(
            d,
            raw.clone(),
            Options::default().with_layout(Layout::Packed),
        )
        .unwrap();
        // Cheapest is Regional (40 B), next is Dense (328 B). Fail Regional once.
        FAIL_BUILDS.with(|n| n.set(1));
        let fallback = packed.optimize(Goal::Space, usize::MAX).unwrap();
        assert_eq!(fallback.layout(), Layout::Dense);
        assert!(fallback.retained_bytes() < packed.retained_bytes());
        assert_eq!(fallback.to_sorted_bytes(2048).unwrap(), raw);

        // If every cheaper candidate fails, share current unchanged.
        FAIL_BUILDS.with(|n| n.set(16));
        let unchanged = packed.optimize(Goal::Space, usize::MAX).unwrap();
        FAIL_BUILDS.with(|n| n.set(0));
        assert!(Arc::ptr_eq(&packed.repr, &unchanged.repr));
    }

    #[test]
    fn membership_shares_current_when_already_dense_or_random_packed() {
        let d = Domain::new(64).unwrap();
        let dense_raw: Vec<u8> = (0..1024u64).flat_map(u64::to_be_bytes).collect();
        let dense = AdaptiveSet::from_sorted_bytes(d, dense_raw, Options::default()).unwrap();
        assert_eq!(dense.layout(), Layout::Dense);
        let opt = dense.optimize(Goal::Membership, usize::MAX).unwrap();
        assert!(Arc::ptr_eq(&dense.repr, &opt.repr));

        let mut x = 0x1234_5678_9abc_def0u64;
        let mut vals = Vec::new();
        for _ in 0..512 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            vals.push(x);
        }
        vals.sort_unstable();
        vals.dedup();
        let rand_raw: Vec<u8> = vals.into_iter().flat_map(u64::to_be_bytes).collect();
        let packed = AdaptiveSet::from_sorted_bytes(d, rand_raw, Options::default()).unwrap();
        assert_eq!(packed.layout(), Layout::Packed);
        let opt = packed.optimize(Goal::Membership, usize::MAX).unwrap();
        assert!(Arc::ptr_eq(&packed.repr, &opt.repr));
    }
}
