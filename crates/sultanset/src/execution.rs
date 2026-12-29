//! Bounded batch intersection counts over immutable [`AdaptiveSet`] inventories.
//!
//! Promotes the native read-only execution controls from the M12 prototype
//! without extra dependencies or mutable engine churn:
//!
//! - **Upfront validation**: worker options, pair indices and pair domains are
//!   checked before preparing indices or starting worker threads.
//! - **Serial by default**: opt into worker scheduling with [`Workers::Auto`] or
//!   [`Workers::AutoMax`]. Both run small jobs serially and scale
//!   across deterministic contiguous chunks via [`std::thread::scope`] on larger
//!   jobs. [`Workers::Fixed`] sets a concurrency limit without the automatic
//!   work threshold for queries (`1` runs serially).
//! - **Opt-in [`Prepared32`] reuse**: disabled by default
//!   ([`Prepared32Policy::Never`]). Callers can opt into workload-gated
//!   preparation ([`Prepared32Policy::Auto`]) or require [`Prepared32`] upfront
//!   ([`Prepared32Policy::Force`]) under [`BatchOptions::max_prep_bytes`].
//! - **Repeated batches**: [`BatchExecutor`] owns cheap `Arc`-backed clones of
//!   immutable [`AdaptiveSet`] inventories and retains prepared [`Prepared32`]
//!   indices across calls.
//!
//! ```
//! use sultanset::{AdaptiveSet, Domain};
//! use sultanset::execution::{
//!     BatchExecutor, BatchOptions, Prepared32Policy, Workers, batch_intersection_counts,
//! };
//!
//! let d = Domain::new(32)?;
//! let a = AdaptiveSet::from_u64(d, 0..128)?;
//! let b = AdaptiveSet::from_u64(d, 64..192)?;
//! let sets = [a, b];
//!
//! // One-shot batch on the calling thread.
//! let out = batch_intersection_counts(&sets, &[(0, 1)], BatchOptions::default())?;
//! assert_eq!(out.counts, [64.into()]);
//! assert_eq!(out.report.workers_used, 1);
//! assert!(!out.report.serial_fallback);
//!
//! // Reusable executor with opt-in Prepared32 caching and bounded auto workers.
//! let opts = BatchOptions::default()
//!     .with_workers(Workers::AutoMax(4))
//!     .with_prepared32(Prepared32Policy::Force);
//! let mut exec = BatchExecutor::new(sets.to_vec(), opts)?;
//! let out = exec.intersection_counts(&[(0, 1), (1, 0)])?;
//! assert_eq!(out.counts, [64.into(), 64.into()]);
//! assert_eq!(out.report.prepared32_pairs, 2);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use crate::adaptive::Layout;
use crate::{AdaptiveSet, Count, Domain, Prepared32};
use std::cmp::Reverse;
use std::fmt;

/// Hard upper bound on explicit worker threads accepted by [`Workers::Fixed`].
pub const MAX_WORKERS: usize = 64;

/// Default upper bound on automatic worker threads for [`Workers::Auto`].
pub const DEFAULT_MAX_AUTO_WORKERS: usize = 16;

/// Default minimum eligible pair participations before [`Prepared32Policy::Auto`]
/// prepares a full 32-bit inventory.
pub const DEFAULT_MIN_PREP_REUSE: usize = 8;

const MIN_PREP_CARDINALITY: usize = 64;
const MIN_PARALLEL_WORK: u64 = 131_072;
const WORK_PER_WORKER: u64 = 65_536;
const MIN_PARALLEL_PREP_KEYS: usize = 32_768;

/// A rejected batch option, pair, domain, budget or worker execution.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// Worker count must be at least 1, and [`Workers::Fixed`] must not exceed [`MAX_WORKERS`].
    InvalidWorkers,
    /// A pair named a set index outside the supplied inventory slice.
    InvalidSetIndex {
        /// The out-of-range set index.
        index: usize,
        /// Number of available inventories.
        sets: usize,
    },
    /// A pair compared inventories from different domains.
    DomainMismatch {
        /// Zero-based index of the first mismatching pair.
        pair: usize,
        /// Left inventory index.
        left: usize,
        /// Right inventory index.
        right: usize,
    },
    /// [`Prepared32Policy::Force`] requires full 32-bit domains.
    IncompatibleDomain {
        /// Inventory index whose domain is not the full 32-bit universe.
        index: usize,
    },
    /// [`Prepared32Policy::Force`] exceeded [`BatchOptions::max_prep_bytes`].
    BudgetExceeded {
        /// Cumulative `Prepared32::retained_bytes()` required.
        requested_bytes: usize,
        /// Configured `max_prep_bytes` cap.
        limit_bytes: usize,
    },
    /// The operating system refused to start a worker thread.
    WorkerSpawnFailed,
    /// A worker thread panicked; no partial results are returned.
    WorkerPanicked,
    /// An underlying core set error (for example allocation [`crate::Error::Capacity`]).
    Core(crate::Error),
}

impl From<crate::Error> for Error {
    fn from(e: crate::Error) -> Self {
        Self::Core(e)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidWorkers => {
                write!(f, "worker count must be in 1..={MAX_WORKERS}")
            }
            Self::InvalidSetIndex { index, sets } => {
                write!(f, "set index {index} is out of range for {sets} sets")
            }
            Self::DomainMismatch { pair, left, right } => write!(
                f,
                "pair {pair} compares sets {left} and {right} from different domains"
            ),
            Self::IncompatibleDomain { index } => write!(
                f,
                "set {index} is not in the full 32-bit domain required for forced Prepared32"
            ),
            Self::BudgetExceeded {
                requested_bytes,
                limit_bytes,
            } => write!(
                f,
                "Prepared32 retained bytes ({requested_bytes}) exceed max_prep_bytes ({limit_bytes})"
            ),
            Self::WorkerSpawnFailed => f.write_str("could not start a worker thread"),
            Self::WorkerPanicked => f.write_str("a worker thread panicked"),
            Self::Core(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Core(e) => Some(e),
            _ => None,
        }
    }
}

/// Worker concurrency control for batch intersection counts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Workers {
    /// Deterministically choose between serial execution on small jobs and
    /// bounded parallelism (capped at [`DEFAULT_MAX_AUTO_WORKERS`] and host
    /// parallelism) on larger jobs.
    Auto,
    /// Like [`Workers::Auto`], bounded by `max` (must be >= 1; also capped at
    /// host parallelism and [`MAX_WORKERS`]).
    AutoMax(usize),
    /// Supply a worker limit in `1..=MAX_WORKERS`. `Fixed(1)` runs serially.
    /// Evenly sized chunks can result in fewer workers than requested.
    Fixed(usize),
}

impl Default for Workers {
    fn default() -> Self {
        Self::Fixed(1)
    }
}

/// Opt-in policy for building and reusing [`Prepared32`] indices.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Prepared32Policy {
    /// Never build [`Prepared32`] indices; always intersect [`AdaptiveSet`] directly.
    #[default]
    Never,
    /// Build and reuse [`Prepared32`] indices for full 32-bit inventories once
    /// cardinality and eligible pair reuse justify preparation and they fit
    /// [`BatchOptions::max_prep_bytes`]. Ineligible or over-budget sets fall
    /// back to direct [`AdaptiveSet`] intersection.
    Auto,
    /// Require [`Prepared32`] for every participating set (in
    /// [`batch_intersection_counts`]) or every stored set (in
    /// [`BatchExecutor::new`]). Refuses with [`Error::IncompatibleDomain`] or
    /// [`Error::BudgetExceeded`] rather than silently falling back.
    Force,
}

/// Execution controls for batch intersection counts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BatchOptions {
    /// Worker scheduling policy. Defaults to [`Workers::Fixed`]`(1)`.
    pub workers: Workers,
    /// Opt-in [`Prepared32`] reuse policy. Defaults to [`Prepared32Policy::Never`].
    pub prepared32: Prepared32Policy,
    /// Cap on total [`Prepared32::retained_bytes`] accepted into the cache.
    /// Defaults to `usize::MAX`.
    ///
    /// Bounds retained [`Prepared32`] heap capacity only. Excludes the source
    /// [`AdaptiveSet`]s, construction buffers, inline sizes and allocator
    /// overhead. A candidate index may have to be built to price it, so
    /// peak memory can exceed this cap even when preparation is refused.
    pub max_prep_bytes: usize,
    /// Minimum eligible pair participations before [`Prepared32Policy::Auto`]
    /// prepares a set. Defaults to [`DEFAULT_MIN_PREP_REUSE`] (`8`); `0` acts as `1`.
    pub min_prep_reuse: usize,
}

impl Default for BatchOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl BatchOptions {
    /// Create default options: [`Workers::Fixed`]`(1)`, [`Prepared32Policy::Never`],
    /// unbounded `max_prep_bytes`, `min_prep_reuse = 8`.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            workers: Workers::Fixed(1),
            prepared32: Prepared32Policy::Never,
            max_prep_bytes: usize::MAX,
            min_prep_reuse: DEFAULT_MIN_PREP_REUSE,
        }
    }

    /// Set [`BatchOptions::workers`].
    #[must_use]
    pub const fn with_workers(mut self, workers: Workers) -> Self {
        self.workers = workers;
        self
    }

    /// Set [`BatchOptions::prepared32`].
    #[must_use]
    pub const fn with_prepared32(mut self, policy: Prepared32Policy) -> Self {
        self.prepared32 = policy;
        self
    }

    /// Set [`BatchOptions::max_prep_bytes`].
    #[must_use]
    pub const fn with_max_prep_bytes(mut self, max_bytes: usize) -> Self {
        self.max_prep_bytes = max_bytes;
        self
    }

    /// Set [`BatchOptions::min_prep_reuse`].
    #[must_use]
    pub const fn with_min_prep_reuse(mut self, min_reuse: usize) -> Self {
        self.min_prep_reuse = min_reuse;
        self
    }
}

/// Explainable summary of how a batch was executed.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BatchReport {
    /// Number of pairs evaluated.
    pub pairs: usize,
    /// Actual worker count used (`0` for empty batches, `1` for serial execution,
    /// or the exact number of spawned worker chunks when parallel).
    pub workers_used: usize,
    /// Whether an automatic worker policy chose serial fallback on a non-empty batch.
    pub serial_fallback: bool,
    /// Pairs evaluated via [`Prepared32`] on both operands (or O(1) self-pair when prepared).
    pub prepared32_pairs: usize,
    /// Pairs evaluated directly via [`AdaptiveSet::intersection_count`].
    pub direct_pairs: usize,
    /// New [`Prepared32`] indices built during this call.
    pub prepared32_built: usize,
    /// Distinct [`Prepared32`] indices available during this call.
    pub prepared32_cached: usize,
    /// Candidate sets skipped by [`Prepared32Policy::Auto`] due to `max_prep_bytes`.
    pub prepared32_refused_budget: usize,
    /// Total [`Prepared32::retained_bytes`] held for prepared indices.
    pub prepared32_bytes: usize,
}

/// Exact intersection counts paired with their execution summary.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BatchOutput {
    /// One exact [`Count`] per input pair, in input order.
    pub counts: Vec<Count>,
    /// Explainable summary of worker scheduling and [`Prepared32`] reuse.
    pub report: BatchReport,
}

/// Count exact intersections for `pairs` over borrowed immutable inventories.
///
/// Validates `options.workers`, every pair index and every pair's domain
/// equality upfront before preparing any [`Prepared32`] index or starting
/// worker threads. Never returns partial results.
pub fn batch_intersection_counts(
    sets: &[AdaptiveSet],
    pairs: &[(usize, usize)],
    options: BatchOptions,
) -> Result<BatchOutput, Error> {
    validate_workers(options.workers)?;
    validate_pairs(sets, pairs)?;
    if pairs.is_empty() {
        return Ok(empty_output(0, 0));
    }

    let mut prepared = index_slots(options.prepared32, sets.len())?;
    let mut prep_bytes = 0usize;
    let mut prep_built = 0usize;
    let mut prep_refused = 0usize;

    match options.prepared32 {
        Prepared32Policy::Never => {}
        Prepared32Policy::Force => {
            let participants = participating_indices(sets.len(), pairs)?;
            for &idx in &participants {
                if !is_full_u32(sets[idx].domain()) {
                    return Err(Error::IncompatibleDomain { index: idx });
                }
            }
            prep_built = prepare_indices(
                sets,
                &participants,
                &mut prepared,
                &mut prep_bytes,
                options.max_prep_bytes,
                prep_worker_limit(options.workers),
                true,
            )?
            .0;
        }
        Prepared32Policy::Auto => {
            let batch_uses = count_eligible_uses(sets, pairs)?;
            let candidates = select_auto_candidates(
                &prepared,
                &batch_uses,
                &[],
                options.min_prep_reuse.max(1),
                0,
            )?;
            let (built, refused) = prepare_indices(
                sets,
                &candidates,
                &mut prepared,
                &mut prep_bytes,
                options.max_prep_bytes,
                prep_worker_limit(options.workers),
                false,
            )?;
            prep_built = built;
            prep_refused = refused;
        }
    }

    let cached = prepared.iter().filter(|p| p.is_some()).count();
    execute_pairs(
        sets,
        &prepared,
        pairs,
        options.workers,
        prep_built,
        cached,
        prep_refused,
        prep_bytes,
    )
}

/// Reusable batch intersection executor over immutable [`AdaptiveSet`] inventories.
///
/// Cloning an [`AdaptiveSet`] shares its immutable representation via `Arc`.
/// When [`Prepared32Policy::Auto`] or [`Prepared32Policy::Force`] is enabled,
/// built [`Prepared32`] indices are retained across [`Self::intersection_counts`]
/// calls within [`BatchOptions::max_prep_bytes`].
pub struct BatchExecutor {
    sets: Vec<AdaptiveSet>,
    options: BatchOptions,
    prepared: Vec<Option<Prepared32>>,
    prep_bytes: usize,
    prepared_count: usize,
    eligible_uses: Vec<usize>,
}

impl fmt::Debug for BatchExecutor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BatchExecutor")
            .field("sets", &self.sets.len())
            .field("options", &self.options)
            .field("prepared32_count", &self.prepared_count)
            .field("prepared32_bytes", &self.prep_bytes)
            .finish_non_exhaustive()
    }
}

impl BatchExecutor {
    /// Construct a reusable executor over immutable inventories.
    ///
    /// Validates `options.workers` upfront. With [`Prepared32Policy::Force`],
    /// checks all domains and builds all [`Prepared32`] indices immediately
    /// under [`BatchOptions::max_prep_bytes`].
    pub fn new(sets: Vec<AdaptiveSet>, options: BatchOptions) -> Result<Self, Error> {
        validate_workers(options.workers)?;
        let n = sets.len();
        let mut prepared = index_slots(options.prepared32, n)?;
        let mut prep_bytes = 0usize;
        let mut prepared_count = 0usize;

        if options.prepared32 == Prepared32Policy::Force {
            for (idx, set) in sets.iter().enumerate() {
                if !is_full_u32(set.domain()) {
                    return Err(Error::IncompatibleDomain { index: idx });
                }
            }
            let mut all = try_vec(n)?;
            all.extend(0..n);
            prepared_count = prepare_indices(
                &sets,
                &all,
                &mut prepared,
                &mut prep_bytes,
                options.max_prep_bytes,
                prep_worker_limit(options.workers),
                true,
            )?
            .0;
        }

        let eligible_uses = if options.prepared32 == Prepared32Policy::Auto {
            try_vec_filled(n, 0usize)?
        } else {
            Vec::new()
        };
        Ok(Self {
            sets,
            options,
            prepared,
            prep_bytes,
            prepared_count,
            eligible_uses,
        })
    }

    /// Number of stored inventories.
    pub fn len(&self) -> usize {
        self.sets.len()
    }

    /// Whether the executor holds no inventories.
    pub fn is_empty(&self) -> bool {
        self.sets.is_empty()
    }

    /// Borrow the stored immutable inventories.
    pub fn sets(&self) -> &[AdaptiveSet] {
        &self.sets
    }

    /// Configured execution options.
    pub fn options(&self) -> BatchOptions {
        self.options
    }

    /// Number of inventories currently backed by a cached [`Prepared32`] index.
    pub fn prepared32_count(&self) -> usize {
        self.prepared_count
    }

    /// Total [`Prepared32::retained_bytes`] currently cached by this executor.
    pub fn prepared32_bytes(&self) -> usize {
        self.prep_bytes
    }

    /// Drop cached [`Prepared32`] indices and reset [`Prepared32Policy::Auto`]
    /// reuse counters. No-op when constructed with [`Prepared32Policy::Force`].
    pub fn clear_prepared32(&mut self) {
        if self.options.prepared32 == Prepared32Policy::Force {
            return;
        }
        self.prepared.fill_with(|| None);
        self.prep_bytes = 0;
        self.prepared_count = 0;
        self.eligible_uses.fill(0);
    }

    /// Evaluate a batch of pair intersection counts, updating the [`Prepared32`]
    /// cache when [`Prepared32Policy::Auto`] is enabled.
    ///
    /// Invalid requests leave the executor state unchanged.
    pub fn intersection_counts(&mut self, pairs: &[(usize, usize)]) -> Result<BatchOutput, Error> {
        validate_pairs(&self.sets, pairs)?;
        if pairs.is_empty() {
            return Ok(empty_output(self.prepared_count, self.prep_bytes));
        }

        let mut prep_built = 0usize;
        let mut prep_refused = 0usize;

        if self.options.prepared32 == Prepared32Policy::Auto {
            let batch_uses = count_eligible_uses(&self.sets, pairs)?;
            let candidates = select_auto_candidates(
                &self.prepared,
                &batch_uses,
                &self.eligible_uses,
                self.options.min_prep_reuse.max(1),
                self.prepared_count,
            )?;
            let (built, refused) = prepare_indices(
                &self.sets,
                &candidates,
                &mut self.prepared,
                &mut self.prep_bytes,
                self.options.max_prep_bytes,
                prep_worker_limit(self.options.workers),
                false,
            )?;
            prep_built = built;
            prep_refused = refused;
            self.prepared_count += built;
            for (acc, add) in self.eligible_uses.iter_mut().zip(batch_uses) {
                *acc = acc.saturating_add(add);
            }
        }

        execute_pairs(
            &self.sets,
            &self.prepared,
            pairs,
            self.options.workers,
            prep_built,
            self.prepared_count,
            prep_refused,
            self.prep_bytes,
        )
    }

    /// Evaluate a batch using only already-cached [`Prepared32`] indices without
    /// mutating the executor. Safe to share via `&BatchExecutor`.
    pub fn intersection_counts_readonly(
        &self,
        pairs: &[(usize, usize)],
        workers: Workers,
    ) -> Result<BatchOutput, Error> {
        validate_workers(workers)?;
        validate_pairs(&self.sets, pairs)?;
        if pairs.is_empty() {
            return Ok(empty_output(self.prepared_count, self.prep_bytes));
        }

        execute_pairs(
            &self.sets,
            &self.prepared,
            pairs,
            workers,
            0,
            self.prepared_count,
            0,
            self.prep_bytes,
        )
    }
}

fn empty_output(cached: usize, prep_bytes: usize) -> BatchOutput {
    BatchOutput {
        counts: Vec::new(),
        report: BatchReport {
            prepared32_cached: cached,
            prepared32_bytes: prep_bytes,
            ..BatchReport::default()
        },
    }
}

fn try_vec<T>(cap: usize) -> Result<Vec<T>, Error> {
    let mut v = Vec::new();
    v.try_reserve_exact(cap)
        .map_err(|_| Error::Core(crate::Error::Capacity))?;
    Ok(v)
}

fn try_vec_filled<T: Clone>(len: usize, value: T) -> Result<Vec<T>, Error> {
    let mut v = try_vec(len)?;
    v.resize(len, value);
    Ok(v)
}

fn try_vec_none<T>(len: usize) -> Result<Vec<Option<T>>, Error> {
    let mut v = try_vec(len)?;
    v.resize_with(len, || None);
    Ok(v)
}

// Avoid reserving a slot per inventory when preparation is disabled.
fn index_slots(policy: Prepared32Policy, len: usize) -> Result<Vec<Option<Prepared32>>, Error> {
    match policy {
        Prepared32Policy::Never => Ok(Vec::new()),
        _ => try_vec_none(len),
    }
}

fn validate_workers(workers: Workers) -> Result<(), Error> {
    match workers {
        Workers::Auto => Ok(()),
        Workers::AutoMax(0) | Workers::Fixed(0) => Err(Error::InvalidWorkers),
        Workers::Fixed(n) if n > MAX_WORKERS => Err(Error::InvalidWorkers),
        Workers::AutoMax(_) | Workers::Fixed(_) => Ok(()),
    }
}

fn validate_pairs(sets: &[AdaptiveSet], pairs: &[(usize, usize)]) -> Result<(), Error> {
    let n = sets.len();
    for &(l, r) in pairs {
        if l >= n {
            return Err(Error::InvalidSetIndex { index: l, sets: n });
        }
        if r >= n {
            return Err(Error::InvalidSetIndex { index: r, sets: n });
        }
    }
    for (pair, &(l, r)) in pairs.iter().enumerate() {
        if sets[l].domain() != sets[r].domain() {
            return Err(Error::DomainMismatch {
                pair,
                left: l,
                right: r,
            });
        }
    }
    Ok(())
}

#[inline]
fn is_full_u32(domain: Domain) -> bool {
    domain.width() == 32 && domain == Domain::new(32).expect("32 is a valid width")
}

#[inline]
fn cardinality_usize(set: &AdaptiveSet) -> usize {
    set.cardinality().try_usize().unwrap_or(usize::MAX)
}

fn participating_indices(num_sets: usize, pairs: &[(usize, usize)]) -> Result<Vec<usize>, Error> {
    let mut seen = try_vec_filled(num_sets, false)?;
    for &(l, r) in pairs {
        seen[l] = true;
        seen[r] = true;
    }
    let mut out = try_vec(seen.iter().filter(|&&b| b).count())?;
    for (i, used) in seen.into_iter().enumerate() {
        if used {
            out.push(i);
        }
    }
    Ok(out)
}

fn count_eligible_uses(
    sets: &[AdaptiveSet],
    pairs: &[(usize, usize)],
) -> Result<Vec<usize>, Error> {
    let mut eligible = try_vec(sets.len())?;
    for set in sets {
        eligible.push(is_full_u32(set.domain()) && cardinality_usize(set) >= MIN_PREP_CARDINALITY);
    }
    let mut uses = try_vec_filled(sets.len(), 0usize)?;
    for &(l, r) in pairs {
        // Pure Dense-Dense pairs already intersect word-wise without Prepared32.
        let both_dense = sets[l].layout() == Layout::Dense && sets[r].layout() == Layout::Dense;
        if l != r && eligible[l] && eligible[r] && !both_dense {
            uses[l] = uses[l].saturating_add(1);
            uses[r] = uses[r].saturating_add(1);
        }
    }
    Ok(uses)
}

fn select_auto_candidates(
    prepared: &[Option<Prepared32>],
    batch_uses: &[usize],
    prior_uses: &[usize],
    threshold: usize,
    already_prepared: usize,
) -> Result<Vec<usize>, Error> {
    let mut scored = try_vec(batch_uses.len())?;
    for (idx, &b_use) in batch_uses.iter().enumerate() {
        if prepared[idx].is_some() || b_use == 0 {
            continue;
        }
        let total = prior_uses
            .get(idx)
            .copied()
            .unwrap_or(0)
            .saturating_add(b_use);
        if total >= threshold {
            scored.push((total, idx));
        }
    }
    // Preparing a single set when none are prepared cannot accelerate non-self pairs.
    if already_prepared == 0 && scored.len() < 2 {
        return Ok(Vec::new());
    }
    scored.sort_unstable_by_key(|&(uses, idx)| (Reverse(uses), idx));
    let mut out = try_vec(scored.len())?;
    out.extend(scored.into_iter().map(|(_, idx)| idx));
    Ok(out)
}

fn host_parallelism() -> usize {
    std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(1)
        .clamp(1, MAX_WORKERS)
}

fn prep_worker_limit(workers: Workers) -> usize {
    match workers {
        Workers::Auto => host_parallelism().min(DEFAULT_MAX_AUTO_WORKERS),
        Workers::AutoMax(cap) => cap.min(host_parallelism()).max(1),
        Workers::Fixed(n) => n.clamp(1, MAX_WORKERS),
    }
}

/// Run `f` across contiguous `(input_chunk, output_chunk)` slices in bounded
/// worker threads. Joins every spawned thread before returning the first error
/// in chunk order.
fn run_scoped_chunks<In: Sync, Out: Send, F>(
    inputs: &[In],
    outputs: &mut [Out],
    chunk_size: usize,
    f: F,
) -> Result<(), Error>
where
    F: Fn(&[In], &mut [Out]) -> Result<(), Error> + Copy + Send + Sync,
{
    debug_assert_eq!(inputs.len(), outputs.len());
    let n_chunks = inputs.len().div_ceil(chunk_size);
    std::thread::scope(|s| -> Result<(), Error> {
        let mut handles = Vec::with_capacity(n_chunks);
        for (in_chunk, out_chunk) in inputs
            .chunks(chunk_size)
            .zip(outputs.chunks_mut(chunk_size))
        {
            let handle = std::thread::Builder::new()
                .spawn_scoped(s, move || f(in_chunk, out_chunk))
                .map_err(|_| Error::WorkerSpawnFailed);
            match handle {
                Ok(h) => handles.push(h),
                Err(e) => {
                    for h in handles {
                        let _ = h.join();
                    }
                    return Err(e);
                }
            }
        }
        let mut first_err: Option<Error> = None;
        for h in handles {
            let res = h.join().unwrap_or(Err(Error::WorkerPanicked));
            if let Err(e) = res
                && first_err.is_none()
            {
                first_err = Some(e);
            }
        }
        match first_err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    })
}

fn build_prepared_batch(
    sets: &[AdaptiveSet],
    indices: &[usize],
    max_workers: usize,
) -> Result<Vec<Prepared32>, Error> {
    let total_keys: usize = indices
        .iter()
        .map(|&i| cardinality_usize(&sets[i]))
        .fold(0usize, usize::saturating_add);
    let n_threads = if max_workers <= 1 || indices.len() < 2 || total_keys < MIN_PARALLEL_PREP_KEYS
    {
        1
    } else {
        (total_keys / MIN_PARALLEL_PREP_KEYS)
            .max(2)
            .min(max_workers)
            .min(indices.len())
    };

    if n_threads == 1 {
        let mut built = try_vec(indices.len())?;
        for &idx in indices {
            built.push(sets[idx].prepare32().map_err(Error::Core)?);
        }
        return Ok(built);
    }

    let chunk_size = indices.len().div_ceil(n_threads);
    let mut slots: Vec<Option<Prepared32>> = try_vec_none(indices.len())?;
    run_scoped_chunks(indices, &mut slots, chunk_size, |idx_chunk, out_chunk| {
        for (&idx, dst) in idx_chunk.iter().zip(out_chunk.iter_mut()) {
            *dst = Some(sets[idx].prepare32().map_err(Error::Core)?);
        }
        Ok(())
    })?;

    let mut out = try_vec(indices.len())?;
    for slot in slots {
        out.push(slot.expect("every prepared slot populated"));
    }
    Ok(out)
}

/// Prepare `indices` into `prepared`, returning `(built, refused_budget)`.
fn prepare_indices(
    sets: &[AdaptiveSet],
    indices: &[usize],
    prepared: &mut [Option<Prepared32>],
    prep_bytes: &mut usize,
    max_prep_bytes: usize,
    max_workers: usize,
    forced: bool,
) -> Result<(usize, usize), Error> {
    // Each caller supplies unique, unprepared candidates.
    debug_assert!(indices.iter().all(|&idx| prepared[idx].is_none()));
    if indices.is_empty() {
        return Ok((0, 0));
    }
    if !forced && max_prep_bytes == 0 {
        return Ok((0, indices.len()));
    }
    if max_prep_bytes == usize::MAX {
        let built_vec = build_prepared_batch(sets, indices, max_workers)?;
        let count = built_vec.len();
        for (&idx, p) in indices.iter().zip(built_vec) {
            *prep_bytes = prep_bytes.saturating_add(p.retained_bytes());
            prepared[idx] = Some(p);
        }
        return Ok((count, 0));
    }

    // Stage both policies. If a later preparation fails, the executor's
    // cache, retained bytes and cached index count must still agree.
    let mut staged = try_vec(indices.len())?;
    let mut running = *prep_bytes;
    for &idx in indices {
        if !forced && running >= max_prep_bytes {
            break;
        }
        let p = sets[idx].prepare32().map_err(Error::Core)?;
        let requested = running.saturating_add(p.retained_bytes());
        if requested <= max_prep_bytes {
            running = requested;
            staged.push((idx, p));
        } else if forced {
            return Err(Error::BudgetExceeded {
                requested_bytes: requested,
                limit_bytes: max_prep_bytes,
            });
        }
    }
    let built = staged.len();
    for (idx, p) in staged {
        prepared[idx] = Some(p);
    }
    *prep_bytes = running;
    Ok((built, indices.len() - built))
}

fn prepared_pair(
    slots: &[Option<Prepared32>],
    left: usize,
    right: usize,
) -> Option<(&Prepared32, &Prepared32)> {
    Some((slots.get(left)?.as_ref()?, slots.get(right)?.as_ref()?))
}

fn estimate_batch_work(
    sets: &[AdaptiveSet],
    prepared: &[Option<Prepared32>],
    pairs: &[(usize, usize)],
) -> (u64, usize) {
    let mut work = 0u64;
    let mut prepared_pairs = 0usize;
    for &(l, r) in pairs {
        let cached = prepared_pair(prepared, l, r);
        if cached.is_some() {
            prepared_pairs += 1;
        }
        if l == r {
            work = work.saturating_add(1);
            continue;
        }
        let len_l = cardinality_usize(&sets[l]);
        let len_r = cardinality_usize(&sets[r]);
        let smaller = len_l.min(len_r) as u64;
        let fast_prepared = cached.is_some_and(|(a, b)| {
            a.retained_bytes() < len_l.saturating_mul(4)
                && b.retained_bytes() < len_r.saturating_mul(4)
        });
        let fast_bitmap = fast_prepared
            || (sets[l].layout() == Layout::Dense && sets[r].layout() == Layout::Dense);
        let pair_work = if fast_bitmap {
            1u64.saturating_add(smaller / 128)
        } else {
            1u64.saturating_add(smaller)
        };
        work = work.saturating_add(pair_work);
    }
    (work, prepared_pairs)
}

fn choose_workers(policy: Workers, pairs: usize, estimated_work: u64) -> (usize, bool) {
    let is_auto = matches!(policy, Workers::Auto | Workers::AutoMax(_));
    if pairs <= 1 {
        return (1, is_auto);
    }
    match policy {
        Workers::Fixed(n) => (n.min(pairs).clamp(1, MAX_WORKERS), false),
        Workers::Auto | Workers::AutoMax(_) => {
            let cap = match policy {
                Workers::Auto => host_parallelism().min(DEFAULT_MAX_AUTO_WORKERS),
                Workers::AutoMax(limit) => limit.min(host_parallelism()).max(1),
                Workers::Fixed(_) => unreachable!(),
            };
            if cap <= 1 || estimated_work < MIN_PARALLEL_WORK {
                return (1, true);
            }
            let by_work = (estimated_work / WORK_PER_WORKER).max(1) as usize;
            let by_pairs = (pairs / 2).max(1);
            let chosen = by_work.min(by_pairs).min(cap).max(1);
            (chosen, chosen == 1)
        }
    }
}

#[inline]
fn count_pair(
    sets: &[AdaptiveSet],
    prepared: &[Option<Prepared32>],
    left: usize,
    right: usize,
) -> Result<Count, Error> {
    if left == right {
        return Ok(sets[left].cardinality().clone());
    }
    if let Some((a, b)) = prepared_pair(prepared, left, right) {
        return Ok(Count::from(a.intersection_count(b) as u64));
    }
    sets[left]
        .intersection_count(&sets[right])
        .map_err(Error::Core)
}

#[allow(clippy::too_many_arguments)]
fn execute_pairs(
    sets: &[AdaptiveSet],
    prepared: &[Option<Prepared32>],
    pairs: &[(usize, usize)],
    workers: Workers,
    prepared32_built: usize,
    prepared32_cached: usize,
    prepared32_refused_budget: usize,
    prepared32_bytes: usize,
) -> Result<BatchOutput, Error> {
    // Fixed worker counts need no scheduling pass. With no cached
    // indexes the prepared-pair count is already known as well.
    let (estimated_work, prepared32_pairs) =
        if prepared32_cached == 0 && matches!(workers, Workers::Fixed(_)) {
            (0, 0)
        } else {
            estimate_batch_work(sets, prepared, pairs)
        };
    let direct_pairs = pairs.len() - prepared32_pairs;
    let (requested, serial_fallback) = choose_workers(workers, pairs.len(), estimated_work);
    let chunk_size = pairs.len().div_ceil(requested);
    let workers_used = pairs.len().div_ceil(chunk_size).max(1);

    let counts = if workers_used == 1 {
        let mut counts = try_vec(pairs.len())?;
        for &(l, r) in pairs {
            counts.push(count_pair(sets, prepared, l, r)?);
        }
        counts
    } else {
        let mut counts = try_vec_filled(pairs.len(), Count::from(0))?;
        run_scoped_chunks(pairs, &mut counts, chunk_size, |p_chunk, c_chunk| {
            for (dst, &(l, r)) in c_chunk.iter_mut().zip(p_chunk) {
                *dst = count_pair(sets, prepared, l, r)?;
            }
            Ok(())
        })?;
        counts
    };

    Ok(BatchOutput {
        counts,
        report: BatchReport {
            pairs: pairs.len(),
            workers_used,
            serial_fallback,
            prepared32_pairs,
            direct_pairs,
            prepared32_built,
            prepared32_cached,
            prepared32_refused_budget,
            prepared32_bytes,
        },
    })
}
