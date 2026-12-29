//! Experimental prefix sorting. The caller owns the store and all writes.
//! No pool is created by the ordinary `Store::assign_batch` path.
use crate::{Domain, Result, Store, batch::Batch};
use rayon_core::{ThreadPool, ThreadPoolBuilder};
use std::io;

const BINS: usize = 16;

/// A borrowed, reusable pool for at most 16 disjoint prefix ranges.
pub struct PrefixTeam<'a>(Option<&'a ThreadPool>);

/// Run the caller on its current thread and join all workers before return.
/// One worker selects serial prefix sorting without starting any threads.
/// Pass a count in 1..=16. Reuse the team across batches to share startup.
///
/// ```
/// use sultanset::Domain;
/// use sultanset_store::{Store, Options, parallel::with_prefix_workers};
/// # fn main() -> Result<(),Box<dyn std::error::Error>> {
/// let dir = tempfile::tempdir()?;
/// let mut store = Store::create(dir.path().join("stock.db"), Domain::new(8)?, Options::default())?;
/// let receipt = with_prefix_workers(4, |team| {
///     store.assign_partitioned(team, &[(&[255], true), (&[3], true), (&[255], false)])?;
///     store.assign_partitioned(team, &[(&[4], true)])?;
///     store.sync()
/// })??;
/// assert_eq!(receipt, 1);
/// assert_eq!(store.to_packed(2)?.to_u64_vec(2)?, [3, 4]);
/// # Ok(()) }
/// ```
pub fn with_prefix_workers<T>(
    workers: usize,
    run: impl FnOnce(&PrefixTeam<'_>) -> T,
) -> io::Result<T> {
    match workers {
        1 => Ok(run(&PrefixTeam(None))),
        2..=BINS => ThreadPoolBuilder::new()
            .num_threads(workers)
            .build_scoped(|thread| thread.run(), |pool| run(&PrefixTeam(Some(pool))))
            .map_err(io::Error::other),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected 1 through 16 prefix workers",
        )),
    }
}

impl Store {
    /// Same admission, last-write and sync semantics as `assign_batch`.
    /// Only the ordering of validated indices may run off the writer thread.
    /// Calls from a Rayon worker sort locally to avoid running queued
    /// caller tasks while this method has exclusive access to the store.
    /// At least two prefixes must each have a pair of indices to sort
    /// before the caller sends work to the pool.
    pub fn assign_partitioned(
        &mut self,
        team: &PrefixTeam<'_>,
        edits: &[(&[u8], bool)],
    ) -> Result<usize> {
        self.group(edits, |domain, limit, edits| {
            team.prepare(domain, limit, edits)
        })
    }

    /// Accumulated validation and ordering time on successful preparations.
    /// Excludes winner iteration, capacity preflight and application.
    #[cfg(feature = "metrics")]
    pub fn preparation_time(&self) -> std::time::Duration {
        self.preparation
    }
}

impl PrefixTeam<'_> {
    fn prepare<'a>(
        &self,
        domain: Domain,
        limit: u32,
        edits: &'a [(&'a [u8], bool)],
    ) -> Result<Batch<'a>> {
        Batch::using(domain, limit, edits, |order| {
            let width = domain.width();
            let mut ends = [0usize; BINS];
            for &(key, _) in edits {
                ends[bin(key, width)] += 1;
            }
            let can_split = independent_sorts(&ends);
            // Counts become write cursors, then exclusive ends in the same array.
            let mut start = 0;
            for count in &mut ends {
                let size = *count;
                *count = start;
                start += size;
            }
            order.resize(edits.len(), 0);
            for (i, &(key, _)) in edits.iter().enumerate() {
                let cursor = &mut ends[bin(key, width)];
                order[*cursor] = i as u32;
                *cursor += 1;
            }
            // Cross-pool install can run other tasks from the caller's
            // pool while waiting. They may need a lock this caller holds.
            if let Some(pool) = self
                .0
                .filter(|_| can_split && rayon_core::current_thread_index().is_none())
            {
                pool.install(|| sort_ranges(order, edits, &ends, 0, true));
            } else {
                sort_ranges(order, edits, &ends, 0, false);
            }
        })
    }
}

// Empty and singleton bins are already ordered after scattering.
fn independent_sorts(counts: &[usize; BINS]) -> bool {
    counts.iter().filter(|&&n| n > 1).nth(1).is_some()
}

// Extract the highest four live bits (all bits for very short keys).
// Right-aligned widths can put those bits across a byte boundary.
fn bin(key: &[u8], width: usize) -> usize {
    if width <= 8 {
        return (key[0] >> width.saturating_sub(4)) as usize;
    }
    let padding = key.len() * 8 - width;
    (u16::from_be_bytes([key[0], key[1]]) >> (12 - padding)) as usize
}

// Prefix order is numeric order, so concatenation is already the merge.
// Each leaf owns a disjoint slice. Global input indices break equal-key ties.
fn sort_ranges(
    order: &mut [u32],
    edits: &[(&[u8], bool)],
    ends: &[usize],
    base: usize,
    parallel: bool,
) {
    if order.len() < 2 {
        return;
    }
    if ends.len() == 1 {
        order.sort_unstable_by_key(|&i| (edits[i as usize].0, i));
        return;
    }
    let (lo, hi) = ends.split_at(ends.len() / 2);
    let mid = lo[lo.len() - 1];
    let (left, right) = order.split_at_mut(mid - base);
    if parallel && left.len() > 1 && right.len() > 1 {
        rayon_core::join(
            || sort_ranges(left, edits, lo, base, true),
            || sort_ranges(right, edits, hi, mid, true),
        );
    } else {
        sort_ranges(left, edits, lo, base, parallel);
        sort_ranges(right, edits, hi, mid, parallel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn dispatch_requires_two_unsorted_ranges() {
        let mut counts = [0; BINS];
        for key in 0..1000u64 {
            counts[bin(&key.to_be_bytes(), 64)] += 1;
        }
        assert_eq!(counts[0], 1000);
        assert!(!independent_sorts(&counts));
        counts[15] = 1;
        assert!(!independent_sorts(&counts));
        counts[15] = 2;
        assert!(independent_sorts(&counts));
        assert!(!independent_sorts(&[1; BINS]));
    }

    #[test]
    fn every_width_preserves_numeric_order_and_last_assignment() {
        for workers in [1, 4] {
            with_prefix_workers(workers, |team| {
                for w in 1..=1024 {
                    let d = Domain::new(w).unwrap();
                    let shift = w.saturating_sub(4);
                    let mut keys = Vec::new();
                    for i in (0..1usize << w.min(4)).rev() {
                        let mut key = vec![0; d.byte_len()];
                        for bit in 0..w.min(4) {
                            let pos = shift + bit;
                            key[d.byte_len() - 1 - pos / 8] |=
                                (((i >> bit) & 1) << (pos % 8)) as u8;
                        }
                        assert_eq!(bin(&key, w), i);
                        keys.push(key.clone());
                        *key.last_mut().unwrap() |= 1;
                        keys.push(key);
                    }
                    let edits: Vec<_> = keys
                        .iter()
                        .enumerate()
                        .map(|(i, k)| (k.as_slice(), i % 3 == 0))
                        .chain(keys.iter().rev().step_by(3).map(|k| (k.as_slice(), false)))
                        .collect();
                    let expected: BTreeMap<_, _> = edits.iter().copied().collect();
                    let batch = team.prepare(d, 100, &edits).unwrap();
                    assert!(batch.winners().eq(expected.into_iter()), "width {w}");
                }
            })
            .unwrap();
        }
    }
}
