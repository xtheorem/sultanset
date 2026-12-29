//! Price and choose before constructing any new buffers.
use super::{
    AdaptiveSet, Layout, Options, Repr,
    masked::{Mask, Masked},
    projection::{Projection, Span},
};
use crate::{Domain, Error, Set};
use std::sync::Arc;

/// Limit which families automatic import will examine, in cumulative order.
/// This bounds the number of proposals, not elapsed time or input size.
/// Forcing a layout bypasses this setting.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
#[non_exhaustive]
pub enum Search {
    /// Reuse the validated input.
    Packed,
    /// Also examine the varying span.
    Span,
    /// Also price both layouts for the exact varying-bit mask.
    Masks,
    /// Also try masks with exceptions, looking for both rare changes and
    /// bits that change together. The search uses at most 256 KiB of scratch.
    #[default]
    Exceptions,
    /// Also compare a partition into up to 64 prefix regions. Costs include
    /// every directory entry. Each region may use suffixes, a bitmap, or
    /// an exact progression. This extra search is opt-in.
    Regions,
}

/// Why an alternative was chosen or set aside. Later releases may add
/// reasons, so a `match` needs a wildcard arm.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Decision {
    /// Minimum logical bytes among affordable offers, or required by the caller.
    Selected,
    /// Costs more than the winner.
    Larger,
    /// An earlier candidate had equal cost.
    Tie,
    /// The input and result would exceed the buffer budget.
    PeakLimit,
    /// A forced bitmap layout is larger than both the input's logical length
    /// and 64 KiB, and [`Options::max_bytes`] was left at `usize::MAX`.
    /// Nothing was allocated for it. To accept the cost, set a smaller limit
    /// that covers the input capacity plus the layout.
    /// Automatic import never reports this, since it only builds a bitmap
    /// that is smaller than the input.
    LimitRequired,
    /// No exceptional core was proposed.
    NoProposal,
    /// Size calculation or address space limit.
    TooLarge,
    /// Excluded by the search setting.
    SearchLimit,
    /// A different layout was required.
    NotRequested,
    /// Allocation failed after pricing. Packed input was retained.
    AllocationFailed,
    /// Skipped when the winning allocation failed and import reused the input.
    Fallback,
}

/// An entry in the deterministic comparison, in tie-breaking order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Candidate {
    /// Storage family.
    pub layout: Layout,
    /// Exact logical buffer lengths including descriptors and exceptions,
    /// before spare capacity. Absent for skipped or unrepresentable layouts.
    pub bytes: Option<usize>,
    /// Number of full-width exceptions in this offer, if priced.
    pub exceptions: usize,
    /// Outcome under the supplied settings.
    pub decision: Decision,
}

/// Diagnostics returned separately so ordinary sets retain no search history.
/// The objective is logical buffer bytes, independent of spare input capacity.
/// No timing prediction, wire size or whole-process memory claim is made.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Selection {
    /// Original address universe.
    pub domain: Domain,
    /// Number of distinct keys.
    pub members: usize,
    /// Caller constraints.
    pub options: Options,
    /// Input buffer capacity, live until construction completes.
    pub input_capacity: usize,
    /// Candidates in tie-breaking order.
    candidates: [Candidate; LAYOUTS.len()],
    /// Chosen representation.
    pub layout: Layout,
    /// Actual retained buffer capacity.
    pub retained_bytes: usize,
    /// Peak buffer capacity for the successful path, including live input.
    /// A failed allocation attempt is excluded.
    pub peak_bytes: usize,
}

const LAYOUTS: [Layout; 7] = [
    Layout::Packed,
    Layout::Projected,
    Layout::MaskedList,
    Layout::Dense,
    Layout::MaskedExceptions,
    Layout::DenseExceptions,
    Layout::Regional,
];

/// Bytes a forced bitmap layout may use without an explicit limit, even if
/// its input is smaller. Tiny lists need this room for a template and steps.
const UNLIMITED_BITMAP: usize = 64 << 10;

impl Selection {
    /// Offers in tie-breaking order. Regional storage is reported only
    /// when requested by search or forced layout.
    pub fn offers(&self) -> &[Candidate] {
        if matches!(
            self.candidates[LAYOUTS.len() - 1].decision,
            Decision::SearchLimit | Decision::NotRequested
        ) {
            &self.candidates[..LAYOUTS.len() - 1]
        } else {
            &self.candidates
        }
    }

    /// Whether this report shows that no offer within the budget was smaller
    /// than the chosen one. False means unproven, not that a smaller offer
    /// exists.
    ///
    /// The claim covers only the entries in [`Self::offers`], by logical
    /// buffer bytes. At most three masks are ever offered, so another mask can be
    /// much smaller while this returns true. [`Decision::PeakLimit`] marks
    /// offers that were priced but did not fit the budget, and
    /// [`Decision::NoProposal`] marks layouts for which sampling suggested no
    /// mask. Neither makes this false. It says nothing about query time.
    ///
    /// ```
    /// use sultanset::{Domain, adaptive::{AdaptiveSet, Layout, Options}};
    /// let d = Domain::new(64).unwrap();
    /// let keys: Vec<u8> = (0u64..99).flat_map(u64::to_be_bytes).collect();
    /// let (_, report) = AdaptiveSet::try_import(d, keys.clone(), Options::default()).unwrap();
    /// assert!(report.is_smallest_offer());
    /// // A required layout is not compared with the others.
    /// let force = Options { force: Some(Layout::Packed), ..Default::default() };
    /// let (_, report) = AdaptiveSet::try_import(d, keys, force).unwrap();
    /// assert!(!report.is_smallest_offer());
    /// ```
    pub fn is_smallest_offer(&self) -> bool {
        self.gap_bytes() == Some(0)
    }

    /// The same claim as [`Self::is_smallest_offer`], as a byte difference.
    /// Returns `Some(0)` when it holds and `None` when it is unproven.
    ///
    /// The result is never positive, because the choice is the minimum of the
    /// offers it is compared with. Zero is not a distance to the best possible
    /// encoding, and `None` is not a large gap.
    pub fn gap_bytes(&self) -> Option<usize> {
        use Decision::*;
        if self.options.force.is_some() || self.options.search < Search::Exceptions {
            return None;
        }
        let spare = self.options.max_bytes.checked_sub(self.input_capacity)?;
        let mut chosen = None;
        let mut minimum = usize::MAX;
        for (c, layout) in self.candidates.iter().zip(LAYOUTS) {
            if c.layout != layout {
                return None;
            }
            match c.decision {
                Selected | Larger | Tie => {
                    let bytes = c.bytes?;
                    if layout != Layout::Packed && bytes > spare {
                        return None;
                    }
                    minimum = minimum.min(bytes);
                    if c.decision == Selected {
                        if layout != self.layout || chosen.is_some() {
                            return None;
                        }
                        chosen = Some(bytes);
                    }
                }
                SearchLimit
                    if layout == Layout::Regional
                        && self.options.search == Search::Exceptions
                        && c.bytes.is_none() => {}
                NoProposal
                    if matches!(layout, Layout::MaskedExceptions | Layout::DenseExceptions)
                        && c.bytes.is_none() => {}
                TooLarge if c.bytes.is_none_or(|n| n > isize::MAX as usize) => {}
                PeakLimit if layout != Layout::Packed && c.bytes? > spare => {}
                _ => return None,
            }
        }
        (chosen? == minimum).then_some(0)
    }
}

/// A recoverable import failure. The original allocation can be reused
/// without a copy. Debug output deliberately omits key contents.
pub struct ImportError {
    /// The error returned by [AdaptiveSet::from_sorted_bytes].
    pub error: Error,
    /// For a forced layout, its refusal reason. For an invalid input or
    /// input capacity above the limit, no layout was considered.
    pub decision: Option<Decision>,
    /// Original bytes, unchanged and with the same capacity.
    pub input: Vec<u8>,
}

impl std::fmt::Debug for ImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImportError")
            .field("error", &self.error)
            .field("decision", &self.decision)
            .field("input_capacity", &self.input.capacity())
            .finish_non_exhaustive()
    }
}
impl std::fmt::Display for ImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.decision {
            Some(Decision::LimitRequired) => f.write_str(
                "a forced bitmap larger than its input needs an explicit max_bytes (LimitRequired)",
            ),
            Some(reason) => write!(f, "{} ({reason:?})", self.error),
            None if self.error == Error::Capacity => write!(
                f,
                "input capacity of {} bytes exceeds the import budget",
                self.input.capacity()
            ),
            None => self.error.fmt(f),
        }
    }
}
impl std::error::Error for ImportError {}

impl AdaptiveSet {
    /// Import as in [Self::from_sorted_bytes] and return the full comparison.
    pub fn from_sorted_bytes_explained(
        domain: Domain,
        bytes: Vec<u8>,
        options: Options,
    ) -> Result<(Self, Selection), Error> {
        Self::try_import(domain, bytes, options).map_err(|failure| failure.error)
    }

    /// Import with diagnostics and recover the exact input on any refusal.
    /// A capacity error with no decision means the input alone exceeded the
    /// limit. Inspect [ImportError::decision] for a forced layout refusal.
    ///
    /// A bitmap doubles with each varying bit, so forcing one can request far
    /// more memory than the input. With `max_bytes` left at `usize::MAX`, a
    /// forced [`Layout::Dense`] or [`Layout::DenseExceptions`] larger than
    /// both the input length and 64 KiB is refused with
    /// [`Decision::LimitRequired`] before any allocation. An automatic import
    /// of the same keys reports the exact size in [`Selection::offers`].
    ///
    /// ```
    /// use sultanset::{Domain, adaptive::{AdaptiveSet, Options}};
    /// let d = Domain::new(8).unwrap();
    /// let fail = AdaptiveSet::try_import(d,vec![2,1],Options::default()).unwrap_err();
    /// let mut keys = fail.input;
    /// keys.sort_unstable();
    /// let (set, _) = AdaptiveSet::try_import(d,keys,Options::default()).unwrap();
    /// assert_eq!(set.select(0),Some(vec![1]));
    /// ```
    pub fn try_import(
        domain: Domain,
        bytes: Vec<u8>,
        options: Options,
    ) -> Result<(Self, Selection), ImportError> {
        use Decision::*;
        use Layout::*;
        let input_capacity = bytes.capacity();
        let len = bytes.len();
        let packed =
            crate::Packed::try_checked_bytes(domain, bytes).map_err(|(error, input)| {
                ImportError {
                    error,
                    input,
                    decision: None,
                }
            })?;
        let Some(spare) = options.max_bytes.checked_sub(input_capacity) else {
            return Err(ImportError {
                error: Error::Capacity,
                decision: None,
                input: packed.into_bytes(),
            });
        };
        // Strict order and domain validation imply count <= domain length.
        let set = Set::from_packed(domain, packed).expect("validated list cardinality");
        let stride = domain.byte_len();
        let keys = set.keys.keys(stride);
        let members = keys.len();
        let mut span = None;
        let mut mask = None;
        let mut robust = None;
        let mut regions = None;
        let mut candidates = LAYOUTS.map(|layout| {
            let mut c = Candidate {
                layout,
                bytes: None,
                exceptions: 0,
                decision: NoProposal,
            };
            let level = match layout {
                Packed => Search::Packed,
                Projected => Search::Span,
                MaskedList | Dense => Search::Masks,
                Regional => Search::Regions,
                _ => Search::Exceptions,
            };
            if let Some(required) = options.force {
                if required != layout {
                    c.decision = NotRequested;
                    return c;
                }
            } else if level > options.search {
                c.decision = SearchLimit;
                return c;
            }
            c.bytes = match layout {
                Packed => Some(len),
                Regional => {
                    let Ok(plan) = super::regions::Plan::search(set.keys.as_bytes(), stride) else {
                        c.decision = AllocationFailed;
                        return c;
                    };
                    let cost = plan.cost();
                    regions = Some(plan);
                    Some(cost)
                }
                Projected => Some(
                    span.get_or_insert_with(|| Span::observe(keys.clone()))
                        .bytes(members, stride),
                ),
                _ => {
                    let proposal = if level == Search::Masks {
                        *mask.get_or_insert_with(|| Mask::observe(keys.clone(), stride))
                    } else {
                        let Some(p) = robust.get_or_insert_with(|| match mask {
                            Some(m) => m.refine(keys.clone(), stride),
                            None => Mask::robust(keys.clone(), stride),
                        }) else {
                            return c;
                        };
                        *p.mask(layout == DenseExceptions)
                    };
                    c.exceptions = proposal.exceptions();
                    proposal.bytes(members, stride, matches!(layout, Dense | DenseExceptions))
                }
            };
            c.decision = match c.bytes {
                None => TooLarge,
                Some(size) if size > isize::MAX as usize => TooLarge,
                Some(size) if layout != Packed && size > spare => PeakLimit,
                // An allocator may grant this lazily and fail only when the
                // bitmap is written, so refuse before asking.
                Some(size)
                    if options.force.is_some()
                        && options.max_bytes == usize::MAX
                        && matches!(layout, Dense | DenseExceptions)
                        && size > len.max(UNLIMITED_BITMAP) =>
                {
                    LimitRequired
                }
                _ => Larger,
            };
            c
        });
        let Some(index) = candidates
            .iter()
            .enumerate()
            .filter(|(_, c)| c.decision == Larger)
            .min_by_key(|(_, c)| c.bytes)
            .map(|(i, _)| i)
        else {
            let decision = candidates
                .iter()
                .find(|c| Some(c.layout) == options.force)
                .map(|c| c.decision);
            return Err(ImportError {
                error: Error::Capacity,
                decision,
                input: set.keys.into_bytes(),
            });
        };
        let winner = candidates[index];
        let count = set.count.clone();
        let build = match winner.layout {
            #[cfg(test)]
            _ if FAIL_BUILD.with(|flag| flag.replace(false)) => Err(Error::Capacity),
            Packed => Ok(None),
            Regional => regions
                .unwrap()
                .build(set.keys.as_bytes(), stride, spare)
                .map(|r| Some(Repr::Regional(r))),
            Projected => Projection::new(span.unwrap(), keys, stride, spare)
                .map(|p| Some(Repr::Projected(p))),
            layout => {
                let plan = if matches!(layout, Dense | MaskedList) {
                    mask.unwrap()
                } else {
                    let proposal = robust.flatten().unwrap();
                    *proposal.mask(layout == DenseExceptions)
                };
                Masked::new(
                    plan,
                    keys,
                    stride,
                    matches!(layout, Dense | DenseExceptions),
                    spare,
                )
                .map(|data| Some(Repr::Masked { layout, data }))
            }
        };
        let (selected, repr) = match build {
            Ok(Some(repr)) => (index, repr),
            Err(Error::Capacity) if options.force.is_none() => {
                candidates[index].decision = AllocationFailed;
                (
                    0,
                    Repr::Packed {
                        set,
                        capacity: input_capacity,
                    },
                )
            }
            Err(error) => {
                return Err(ImportError {
                    error,
                    decision: Some(AllocationFailed),
                    input: set.keys.into_bytes(),
                });
            }
            Ok(None) => (
                0,
                Repr::Packed {
                    set,
                    capacity: input_capacity,
                },
            ),
        };
        let best = candidates[selected];
        for c in &mut candidates {
            if c.decision == Larger {
                c.decision = if c.layout == best.layout {
                    Selected
                } else if c.bytes == best.bytes {
                    Tie
                } else if c.bytes < best.bytes {
                    Decision::Fallback
                } else {
                    Larger
                };
            }
        }
        let result = Self {
            domain,
            count,
            repr: Arc::new(repr),
        };
        let retained_bytes = result.retained_bytes();
        let layout = result.layout();
        let peak_bytes = if layout == Packed {
            input_capacity
        } else {
            input_capacity + retained_bytes
        };
        debug_assert!(peak_bytes <= options.max_bytes);
        Ok((
            result,
            Selection {
                domain,
                members,
                options,
                input_capacity,
                candidates,
                layout,
                retained_bytes,
                peak_bytes,
            },
        ))
    }
}

#[cfg(test)]
thread_local! {
    // Exercise refusal after pricing without exhausting the test machine.
    static FAIL_BUILD: std::cell::Cell<bool> = const {std::cell::Cell::new(false)};
}

#[test]
fn winning_allocation_failure_is_not_an_optimality_claim() {
    let d = Domain::new(64).unwrap();
    let raw: Vec<_> = (0u64..1024).flat_map(u64::to_be_bytes).collect();
    FAIL_BUILD.with(|flag| flag.set(true));
    let (set, report) = AdaptiveSet::try_import(d, raw.clone(), Options::default()).unwrap();
    assert_eq!(set.layout(), Layout::Packed);
    assert_eq!(set.to_sorted_bytes(1024).unwrap(), raw);
    assert_eq!(report.gap_bytes(), None);
    assert_eq!(report.candidates[0].decision, Decision::Selected);
    assert_eq!(report.candidates[1].decision, Decision::Fallback);
    assert_eq!(report.candidates[3].decision, Decision::AllocationFailed);
    FAIL_BUILD.with(|flag| flag.set(true));
    let refusal = AdaptiveSet::try_import(
        d,
        raw.clone(),
        Options {
            force: Some(Layout::Dense),
            ..Options::default()
        },
    )
    .unwrap_err();
    assert_eq!(refusal.decision, Some(Decision::AllocationFailed));
    assert_eq!(refusal.input, raw);
}

#[test]
fn incomplete_diagnostics_cannot_certify_the_search() {
    let d = Domain::new(64).unwrap();
    let raw = (0u64..300).flat_map(u64::to_be_bytes).collect();
    let (_, r) = AdaptiveSet::from_sorted_bytes_explained(d, raw, Options::default()).unwrap();
    for i in 0..r.candidates.len() {
        let mut bad = r.clone();
        bad.candidates[i] = r.candidates[(i + 1) % r.candidates.len()];
        assert_eq!(bad.gap_bytes(), None);
    }
    let mut wrong = r;
    wrong.candidates[0].decision = Decision::PeakLimit;
    assert_eq!(wrong.gap_bytes(), None);
}
