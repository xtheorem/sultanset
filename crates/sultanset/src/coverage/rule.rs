//! A reduced decision graph with one level per field. Edges are value ranges.
use super::{Error, Slot};
use num_bigint::BigUint;
use std::collections::HashMap;

/// Work units allowed while compiling. States, range endpoints and the
/// words that identify live cases are all charged, so this bounds both the
/// graph and the table used to build it.
const MAX_WORK: usize = 1 << 23;

/// Rules on at most this many low bits are also kept as a 64-bit mask.
pub(super) const PATTERN: usize = 6;

/// Inclusive, ascending and disjoint. `None` accepts every valid value.
pub(super) type Ranges = Option<Vec<(u128, u128)>>;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Edge {
    lo: u128,
    hi: u128,
    child: usize,
}

struct Node {
    edges: Vec<Edge>,
    count: BigUint,
    /// Every completion of the remaining bits is required.
    full: bool,
    /// Numeric ranges below this node, before joining across parents.
    segments: u128,
    /// Accepted values of the remaining bits, if at most [`PATTERN`] remain.
    mask: u64,
}

pub(super) struct Graph {
    nodes: Vec<Node>,
    root: Option<usize>,
}

/// Which cases can still match, as a bit set, and where each value leads.
struct State {
    live: Vec<u64>,
    edges: Vec<Edge>,
}

struct Cases<'a> {
    ranges: Vec<&'a [Ranges]>,
    /// The first field from which a case accepts anything.
    free: Vec<usize>,
    required: usize,
}

impl Cases<'_> {
    /// Drop cases that can no longer change the answer. `None` is a dead end.
    fn simplify(&self, live: &[u64], level: usize) -> Option<Vec<u64>> {
        let mut out = live.to_vec();
        let (mut any, mut excluded, mut open) = (false, false, None);
        for c in bits(live) {
            if c >= self.required {
                if self.free[c] <= level {
                    return None;
                }
                excluded = true;
            } else {
                any = true;
                if open.is_none() && self.free[c] <= level {
                    open = Some(c);
                }
            }
        }
        if !any {
            return None;
        }
        if open.is_some() {
            // One case already accepts every completion. Only exclusions matter.
            for c in bits(live).take_while(|&c| c < self.required) {
                out[c / 64] &= !(1 << (c % 64));
            }
            // All open cases are equivalent, so give them one name.
            if !excluded {
                out.fill(0);
            }
            out[0] |= 1;
        }
        Some(out)
    }
}

fn bits(words: &[u64]) -> impl Iterator<Item = usize> + '_ {
    words.iter().enumerate().flat_map(|(i, &word)| {
        let mut rest = word;
        std::iter::from_fn(move || {
            (rest != 0).then(|| {
                let bit = rest.trailing_zeros() as usize;
                rest &= rest - 1;
                64 * i + bit
            })
        })
    })
}

impl Graph {
    /// Accept rows matching a required case and no excluded case.
    pub fn new(
        slots: &[Slot],
        required: &[Vec<Ranges>],
        excluded: &[Vec<Ranges>],
    ) -> Result<Self, Error> {
        // Case zero stands for "accepts everything" after simplification.
        let anything = vec![None; slots.len()];
        let mut ranges = vec![anything.as_slice()];
        ranges.extend(required.iter().chain(excluded).map(Vec::as_slice));
        let free = ranges
            .iter()
            .map(|r| r.iter().rposition(Option::is_some).map_or(0, |i| i + 1))
            .collect();
        let cases = Cases {
            required: required.len() + 1,
            ranges,
            free,
        };
        let words = cases.ranges.len().div_ceil(64);
        let mut start = vec![0u64; words];
        for c in 1..cases.ranges.len() {
            start[c / 64] |= 1 << (c % 64);
        }
        let Some(start) = cases.simplify(&start, 0) else {
            return Ok(Self {
                nodes: Vec::new(),
                root: None,
            });
        };

        // Forward, one field at a time. No recursion over up to 1,024 fields.
        let mut work = 0usize;
        let mut levels = vec![vec![State {
            live: start,
            edges: Vec::new(),
        }]];
        for (level, slot) in slots.iter().enumerate() {
            let mut next: Vec<State> = Vec::new();
            let mut names: HashMap<Vec<u64>, usize> = HashMap::new();
            for state in levels.last_mut().unwrap() {
                let mut now = vec![0u64; words];
                let mut events = Vec::new();
                for c in bits(&state.live) {
                    match &cases.ranges[c][level] {
                        None => now[c / 64] |= 1 << (c % 64),
                        Some(list) => {
                            work = work.saturating_add(2 * list.len());
                            if work > MAX_WORK {
                                return Err(Error::RuleTooLarge);
                            }
                            for &(lo, hi) in list {
                                events.push((lo, c));
                                if hi < slot.last {
                                    events.push((hi + 1, c));
                                }
                            }
                        }
                    }
                }
                events.sort_unstable();
                work = work.saturating_add(8 + words);
                let (mut at, mut i) = (0u128, 0);
                loop {
                    while i < events.len() && events[i].0 == at {
                        now[events[i].1 / 64] ^= 1 << (events[i].1 % 64);
                        i += 1;
                    }
                    let end = events.get(i).map_or(slot.last, |e| e.0 - 1);
                    work = work.saturating_add(8 + words);
                    if work > MAX_WORK {
                        return Err(Error::RuleTooLarge);
                    }
                    if let Some(live) = cases.simplify(&now, level + 1) {
                        let child = *names.entry(live).or_insert_with_key(|live| {
                            next.push(State {
                                live: live.clone(),
                                edges: Vec::new(),
                            });
                            next.len() - 1
                        });
                        state.edges.push(Edge {
                            lo: at,
                            hi: end,
                            child,
                        });
                    }
                    if i == events.len() {
                        break;
                    }
                    at = events[i].0;
                }
            }
            levels.push(next);
        }

        // Backward: share equal nodes, join neighbouring ranges and count.
        let mut nodes = vec![Node {
            edges: Vec::new(),
            count: 1u8.into(),
            full: true,
            segments: 1,
            mask: 1,
        }];
        // `simplify` removed every rejecting state at the last level.
        let mut names: Vec<Option<usize>> = vec![Some(0); levels.pop().unwrap().len()];
        for (slot, states) in slots.iter().zip(levels).rev() {
            let mut same: HashMap<Vec<Edge>, usize> = HashMap::new();
            names = states
                .into_iter()
                .map(|state| {
                    let mut edges: Vec<Edge> = Vec::new();
                    for e in state.edges {
                        let Some(child) = names[e.child] else {
                            continue;
                        };
                        match edges.last_mut() {
                            Some(last) if last.child == child && last.hi + 1 == e.lo => {
                                last.hi = e.hi;
                            }
                            _ => edges.push(Edge { child, ..e }),
                        }
                    }
                    if edges.is_empty() {
                        return None;
                    }
                    Some(*same.entry(edges).or_insert_with_key(|edges| {
                        let mut count = BigUint::ZERO;
                        let mut segments = 0u128;
                        for e in edges {
                            let child = &nodes[e.child];
                            let values = BigUint::from(e.hi - e.lo) + 1u8;
                            count += values * &child.count;
                            segments = segments.saturating_add(if child.full {
                                1
                            } else {
                                (e.hi - e.lo)
                                    .saturating_add(1)
                                    .saturating_mul(child.segments)
                            });
                        }
                        let mut mask = 0;
                        if slot.shift + slot.width <= PATTERN {
                            for e in edges {
                                for value in e.lo..=e.hi {
                                    mask |= nodes[e.child].mask << (value << slot.shift);
                                }
                            }
                        }
                        let full = count == BigUint::from(1u8) << (slot.shift + slot.width);
                        nodes.push(Node {
                            edges: edges.clone(),
                            count,
                            full,
                            segments: if full { 1 } else { segments },
                            mask,
                        });
                        nodes.len() - 1
                    }))
                })
                .collect();
        }
        Ok(Self {
            root: names[0],
            nodes,
        })
    }

    pub fn nodes(&self) -> usize {
        self.nodes.len()
    }

    /// An upper bound on the ranges produced by [`Self::iter`].
    pub fn segments(&self) -> u128 {
        self.root.map_or(0, |r| self.nodes[r].segments)
    }

    pub fn count(&self) -> BigUint {
        self.root
            .map_or(BigUint::ZERO, |r| self.nodes[r].count.clone())
    }

    fn step(&self, node: usize, value: u128) -> (&[Edge], Option<&Edge>) {
        let edges = &self.nodes[node].edges;
        let i = edges.partition_point(|e| e.hi < value);
        (&edges[..i], edges.get(i).filter(|e| e.lo <= value))
    }

    pub fn root(&self) -> Option<usize> {
        self.root
    }

    pub fn full(&self, node: usize) -> bool {
        self.nodes[node].full
    }

    pub fn mask(&self, node: usize) -> u64 {
        self.nodes[node].mask
    }

    /// The widest range around a value that leads to one child, or to none.
    pub fn interval(&self, node: usize, value: u128, width: usize) -> (u128, u128, Option<usize>) {
        let edges = &self.nodes[node].edges;
        let i = edges.partition_point(|e| e.hi < value);
        match edges.get(i) {
            Some(e) if e.lo <= value => (e.lo, e.hi, Some(e.child)),
            next => (
                i.checked_sub(1).map_or(0, |i| edges[i].hi + 1),
                next.map_or(u128::MAX >> (128 - width), |e| e.lo - 1),
                None,
            ),
        }
    }

    pub fn contains(&self, slots: &[Slot], key: &[u8]) -> bool {
        let Some(mut node) = self.root else {
            return false;
        };
        for slot in slots {
            if self.nodes[node].full {
                return true;
            }
            match self.step(node, slot.read(key)).1 {
                Some(e) => node = e.child,
                None => return false,
            }
        }
        true
    }

    /// Count rows and iterator segments strictly below the clipped endpoint.
    /// Full children contribute a single contiguous run across an entire
    /// edge. Only the edge containing the endpoint can be partially visible.
    pub fn below(&self, slots: &[Slot], key: &[u8]) -> (BigUint, u128) {
        let end = BigUint::from_bytes_be(key);
        let mut total = BigUint::ZERO;
        let mut segments = 0u128;
        let Some(mut node) = self.root else {
            return (total, segments);
        };
        if self.nodes[node].full {
            return (end, u128::from(key.iter().any(|&k| k != 0)));
        }
        for slot in slots {
            let value = slot.read(key);
            let (before, at) = self.step(node, value);
            for e in before {
                let child = &self.nodes[e.child];
                total += (BigUint::from(e.hi - e.lo) + 1u8) * &child.count;
                segments = segments.saturating_add(if child.full {
                    1
                } else {
                    (e.hi - e.lo)
                        .saturating_add(1)
                        .saturating_mul(child.segments)
                });
            }
            let Some(e) = at else {
                break;
            };
            node = e.child;
            let child = &self.nodes[node];
            if child.full {
                let suffix = &end % (BigUint::from(1u8) << slot.shift);
                let part = (&child.count * (value - e.lo)) + suffix;
                segments = segments.saturating_add(u128::from(part != BigUint::ZERO));
                total += part;
                break;
            }
            total += &child.count * (value - e.lo);
            segments = segments.saturating_add((value - e.lo).saturating_mul(child.segments));
        }
        (total, segments)
    }

    /// Ascending half-open numeric ranges whose union is the rule.
    pub fn iter<'a>(&'a self, slots: &'a [Slot]) -> Segments<'a> {
        let mut out = Segments {
            graph: self,
            slots,
            stack: Vec::new(),
            whole: None,
        };
        if let Some(root) = self.root {
            if self.nodes[root].full {
                out.whole = Some(self.nodes[root].count.clone());
            } else {
                out.stack.push(Frame::new(root, BigUint::ZERO));
            }
        }
        out
    }
}

struct Frame {
    node: usize,
    edge: usize,
    value: Option<u128>,
    base: BigUint,
}

impl Frame {
    fn new(node: usize, base: BigUint) -> Self {
        Self {
            node,
            edge: 0,
            value: None,
            base,
        }
    }
}

pub(super) struct Segments<'a> {
    graph: &'a Graph,
    slots: &'a [Slot],
    stack: Vec<Frame>,
    whole: Option<BigUint>,
}

impl Iterator for Segments<'_> {
    type Item = (BigUint, BigUint);

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(end) = self.whole.take() {
            return Some((BigUint::ZERO, end));
        }
        loop {
            let shift = self.slots.get(self.stack.len().checked_sub(1)?)?.shift;
            let top = self.stack.last_mut()?;
            let Some(&e) = self.graph.nodes[top.node].edges.get(top.edge) else {
                self.stack.pop();
                continue;
            };
            if self.graph.nodes[e.child].full {
                top.edge += 1;
                let start = &top.base + (BigUint::from(e.lo) << shift);
                let end = &top.base + ((BigUint::from(e.hi) + 1u8) << shift);
                return Some((start, end));
            }
            let value = top.value.unwrap_or(e.lo);
            if value == e.hi {
                top.edge += 1;
                top.value = None;
            } else {
                top.value = Some(value + 1);
            }
            let base = &top.base + (BigUint::from(value) << shift);
            self.stack.push(Frame::new(e.child, base));
        }
    }
}

/// The ranges of [`Graph::iter`] as inclusive byte keys, clipped to the
/// domain. Stepping to the next range rewrites only the fields that change,
/// so a rule made of single keys costs no arithmetic on whole keys.
pub(super) struct Walk<'a> {
    graph: &'a Graph,
    slots: &'a [Slot],
    /// Node, next edge and next value within it, for each open field.
    stack: Vec<(usize, usize, Option<u128>)>,
    lo: Vec<u8>,
    hi: Vec<u8>,
    /// The largest key of the domain, or `None` once nothing remains.
    last: Option<Vec<u8>>,
    whole: bool,
    /// Join ranges that differ only in a few low bits into one block.
    join: bool,
    /// The keys `k` of the latest range that the rule accepts are those with
    /// bit `k % (1 << shift)` of `mask` set.
    pub shift: usize,
    pub mask: u64,
}

impl Graph {
    /// `last` is the largest key of the domain, or `None` if it is empty.
    /// Without `join`, every key of every range returned is accepted.
    pub fn walk<'a>(&'a self, slots: &'a [Slot], last: Option<Vec<u8>>, join: bool) -> Walk<'a> {
        let bytes = last.as_ref().map_or(0, Vec::len);
        let whole = self.root.is_some_and(|r| self.nodes[r].full);
        Walk {
            graph: self,
            slots,
            stack: self
                .root
                .filter(|_| !whole)
                .map(|r| (r, 0, None))
                .into_iter()
                .collect(),
            lo: vec![0; bytes],
            hi: vec![0; bytes],
            last,
            whole,
            join,
            shift: 0,
            mask: 1,
        }
    }
}

impl Walk<'_> {
    /// The next range as its first and last key, in ascending order.
    pub fn next(&mut self) -> Option<(&[u8], &[u8])> {
        if self.whole {
            self.whole = false;
            self.hi = self.last.take()?;
            return Some((&self.lo, &self.hi));
        }
        self.last.as_ref()?;
        loop {
            let slot = self.slots.get(self.stack.len().checked_sub(1)?)?;
            let top = self.stack.last_mut()?;
            let Some(&e) = self.graph.nodes[top.0].edges.get(top.1) else {
                self.stack.pop();
                continue;
            };
            let child = &self.graph.nodes[e.child];
            if !(child.full || self.join && slot.shift <= PATTERN) {
                let value = top.2.unwrap_or(e.lo);
                (top.1, top.2) = if value == e.hi {
                    (top.1 + 1, None)
                } else {
                    (top.1, Some(value + 1))
                };
                slot.write(&mut self.lo, value);
                self.stack.push((e.child, 0, None));
                continue;
            }
            (self.shift, self.mask) = if child.full {
                (0, 1)
            } else {
                (slot.shift, child.mask)
            };
            top.1 += 1;
            slot.write(&mut self.lo, e.lo);
            slot.fill(&mut self.lo, false);
            self.hi.copy_from_slice(&self.lo);
            slot.write(&mut self.hi, e.hi);
            slot.fill(&mut self.hi, true);
            // Ranges ascend, so nothing follows one that reaches the end.
            let last = self.last.as_deref()?;
            if *self.lo > *last {
                self.last = None;
                return None;
            }
            if *self.hi >= *last {
                self.hi.copy_from_slice(last);
                self.last = None;
            }
            return Some((&self.lo, &self.hi));
        }
    }
}
