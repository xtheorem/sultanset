//! Cursors over a rule for keys that arrive in ascending order.
//!
//! Both describe the rule as blocks. A block is an interval of keys in which
//! the answer depends only on the lowest bits, up to six of them, looked up
//! in a 64-bit mask. A pinned flag after a long range is therefore one block
//! and not one range per value. Neither cursor allocates per key.
use super::{
    Slot,
    rule::{Graph, PATTERN, Walk},
};
use std::cmp::Ordering;

/// The last eight bytes of a key as an integer, or all of a shorter one.
#[inline]
fn tail(key: &[u8]) -> u64 {
    match key.last_chunk::<8>() {
        Some(bytes) => u64::from_be_bytes(*bytes),
        None => key.iter().fold(0, |n, &b| n << 8 | u64::from(b)),
    }
}

#[inline]
fn set_tail(key: &mut [u8], value: u64) {
    let bytes = value.to_be_bytes();
    match key.last_chunk_mut::<8>() {
        Some(low) => *low = bytes,
        None => {
            let skip = 8 - key.len();
            key.copy_from_slice(&bytes[skip..]);
        }
    }
}

/// An interval of tails, counted in steps of `1 << shift`.
#[derive(Clone, Copy)]
struct Block {
    first: u64,
    more: u64,
    shift: u32,
    mask: u64,
}

impl Block {
    fn new(first: u64, last: u64, shift: u32, mask: u64) -> Self {
        Self {
            first,
            more: last - first,
            shift,
            mask,
        }
    }

    #[inline]
    fn holds(&self, tail: u64) -> bool {
        (tail >> self.shift).wrapping_sub(self.first) <= self.more
    }
}

/// Tests keys against a rule and remembers the block of the last one. Any
/// order gives the right answer. Nearby keys are cheap.
pub(super) struct Checker<'a> {
    graph: &'a Graph,
    slots: &'a [Slot],
    /// The bytes above the tail for which the two blocks hold.
    head: Vec<u8>,
    block: Option<Block>,
    /// Keys that reach the same node at a later field.
    resume: Option<(Block, usize, usize)>,
}

impl<'a> Checker<'a> {
    pub fn new(graph: &'a Graph, slots: &'a [Slot], bytes: usize) -> Self {
        Self {
            graph,
            slots,
            head: vec![0; bytes.saturating_sub(8)],
            block: None,
            resume: None,
        }
    }

    /// Same answer as [`Graph::contains`].
    #[inline]
    pub fn accepts(&mut self, key: &[u8]) -> bool {
        let low = tail(key);
        let block = match self.block {
            Some(b)
                if b.holds(low)
                    && (self.head.is_empty() || key[..self.head.len()] == *self.head) =>
            {
                b
            }
            _ => self.locate(key, low),
        };
        block.mask >> (low & ((1 << block.shift) - 1)) & 1 == 1
    }

    #[inline(never)]
    fn locate(&mut self, key: &[u8], low: u64) -> Block {
        let head = &key[..self.head.len()];
        if self.block.is_none() || *head != *self.head {
            self.head.copy_from_slice(head);
            self.resume = None;
        }
        let (mut level, mut node) = (0, self.graph.root());
        match self.resume {
            Some((b, l, n)) if b.holds(low) => (level, node) = (l, Some(n)),
            _ => self.resume = None,
        }
        let block = loop {
            let Some(at) = node.filter(|&n| !self.graph.full(n)) else {
                // The whole rule is empty or accepts everything.
                break Block::new(0, u64::MAX, 0, node.is_some().into());
            };
            let slot = &self.slots[level];
            let value = if slot.shift + slot.width <= 64 {
                u128::from(low >> slot.shift & (u64::MAX >> (64 - slot.width)))
            } else {
                slot.read(key)
            };
            let (lo, hi, child) = self.graph.interval(at, value, slot.width);
            let open = child.filter(|&c| !self.graph.full(c));
            let (first, last) = slot.tails(low, value, lo, hi);
            let Some(child) = open else {
                let accepted = child.is_some().into();
                if slot.shift >= 64 {
                    break Block::new(0, u64::MAX, 0, accepted);
                }
                let ones = (1u64 << slot.shift) - 1;
                break Block::new(first << slot.shift, last << slot.shift | ones, 0, accepted);
            };
            if slot.shift <= PATTERN {
                break Block::new(first, last, slot.shift as u32, self.graph.mask(child));
            }
            level += 1;
            node = Some(child);
            if first < last {
                let shift = if slot.shift >= 64 { 0 } else { slot.shift };
                self.resume = Some((Block::new(first, last, shift as u32, 0), level, child));
            }
        };
        self.block = Some(block);
        block
    }
}

impl Slot {
    /// Tails, shifted right by the field's shift, of keys that share the
    /// other high bits of `low` and hold `lo..=hi` here. `value` is what the
    /// key holds now. A field above the tail leaves every tail possible.
    fn tails(&self, low: u64, value: u128, lo: u128, hi: u128) -> (u64, u64) {
        if self.shift >= 64 {
            return (0, u64::MAX);
        }
        let room = 64 - self.shift;
        if self.width < room {
            let above = low >> self.shift >> self.width << self.width;
            return (above | lo as u64, above | hi as u64);
        }
        // The field may continue above the tail, where its bits are fixed.
        let ones = (1u128 << room) - 1;
        let base = value & !ones;
        let (lo, hi) = (lo.max(base), hi.min(base | ones));
        ((lo & ones) as u64, (hi & ones) as u64)
    }
}

pub(super) enum Next {
    /// [`Rows::key`] is the next required row.
    Key,
    /// Every key from [`Rows::key`] through [`Rows::hi`] is required.
    Run,
    End,
    /// The rule has more ranges than allowed.
    Limit,
}

/// Required rows in ascending order. Runs too long to probe stay whole.
pub(super) struct Rows<'a> {
    walk: Walk<'a>,
    pub key: Vec<u8>,
    pub hi: Vec<u8>,
    /// Shortest run returned whole.
    long: u64,
    /// Ranges left to take from the walk.
    steps: u128,
    /// Tail of the current key, its multiple of `1 << shift` and the last.
    low: u64,
    base: u64,
    end: u64,
    /// The key and `hi` agree above the tail.
    level: bool,
    /// No multiple follows the current one in this block.
    last: bool,
    /// Low bits still to visit at this multiple.
    rest: u64,
}

impl<'a> Rows<'a> {
    pub fn new(walk: Walk<'a>, bytes: usize, long: u64, steps: u128) -> Self {
        Self {
            walk,
            key: vec![0; bytes],
            hi: vec![0; bytes],
            long,
            steps,
            low: 0,
            base: 0,
            end: 0,
            level: true,
            last: true,
            rest: 0,
        }
    }

    fn place(&mut self) {
        let shift = self.walk.shift;
        self.last = self.level && self.base >> shift == self.end >> shift;
        self.rest = self.walk.mask;
    }

    #[inline]
    pub fn advance(&mut self) -> Next {
        loop {
            if self.rest != 0 {
                let low = self.base | u64::from(self.rest.trailing_zeros());
                self.rest &= self.rest - 1;
                // Only the end of the domain cuts a block short.
                if self.last && low > self.end {
                    self.rest = 0;
                    continue;
                }
                self.low = low;
                set_tail(&mut self.key, low);
                return Next::Key;
            }
            if !self.last {
                let (base, carry) = self.base.overflowing_add(1 << self.walk.shift);
                self.base = base;
                if carry {
                    let body = self.key.len() - 8;
                    for byte in self.key[..body].iter_mut().rev() {
                        *byte = byte.wrapping_add(1);
                        if *byte != 0 {
                            break;
                        }
                    }
                    self.level = self.key[..body] == self.hi[..body];
                }
                self.place();
                continue;
            }
            let Some((lo, hi)) = self.walk.next() else {
                return Next::End;
            };
            self.key.copy_from_slice(lo);
            self.hi.copy_from_slice(hi);
            let Some(left) = self.steps.checked_sub(1) else {
                return Next::Limit;
            };
            self.steps = left;
            let body = lo.len().saturating_sub(8);
            (self.base, self.end) = (tail(lo), tail(hi));
            self.level = lo[..body] == hi[..body];
            let run = (self.walk.shift, self.walk.mask) == (0, 1);
            if run && !(self.level && self.end - self.base < self.long) {
                return Next::Run;
            }
            self.place();
        }
    }

    /// Order of an inventory member relative to the current key.
    #[inline]
    pub fn compare(&self, member: &[u8]) -> Ordering {
        let low = tail(member).cmp(&self.low);
        match member.len().saturating_sub(8) {
            0 => low,
            body => member[..body].cmp(&self.key[..body]).then(low),
        }
    }
}
