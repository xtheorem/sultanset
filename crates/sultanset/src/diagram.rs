use crate::{Count, Domain, Error, Packed, algebra::Op};
use biodivine_lib_bdd::{Bdd, BddNode, BddPointer as Ptr, BddVariable as Var, BddVariableSet};
use num_bigint::BigUint;
use std::collections::HashMap;

mod list;
mod numeric;
mod order;
#[cfg(feature = "snapshots")]
mod snapshot;
#[cfg(test)]
mod tests;

// Bound both the graph and the distinct unresolved node pairs visited by
// apply. A tiny result alone does not limit the size of its memo table.
const MAX_NODES: usize = 1_000_000;
const MAX_PAIRS: usize = 1_000_000;

/// Logical bit order in a binary decision diagram. Every order gives the
/// same members and counts, but graph sizes can differ exponentially.
///
/// Set algebra keeps a custom or paired order that both operands use. A rule
/// other than [`Rule::EqualHalves`] adopts the order of an existing diagram.
/// Combinations are otherwise natural, unless equal halves are involved or
/// paired order proves far smaller. To control the order, build every rule
/// in the expression with the same `Custom` value.
#[derive(Clone, Copy, Debug)]
pub enum Order<'a> {
    /// Test bits from most to least significant.
    Natural,
    /// Alternate corresponding bits of the two halves. Requires even width.
    Paired,
    /// Logical bit at each diagram level. Bit zero is the most significant live bit.
    Custom(&'a [usize]),
}

impl Order<'_> {
    pub(crate) fn levels(self, w: usize) -> Result<Vec<usize>, Error> {
        match self {
            Self::Natural => Ok((0..w).collect()),
            Self::Paired if !w.is_multiple_of(2) => Err(Error::OddWidth),
            Self::Paired => Ok((0..w / 2).flat_map(|i| [i, i + w / 2]).collect()),
            Self::Custom(bits) => {
                let mut seen = vec![false; w];
                if bits.len() != w
                    || bits
                        .iter()
                        .any(|&i| i >= w || std::mem::replace(&mut seen[i], true))
                {
                    return Err(Error::InvalidOrder);
                }
                Ok(bits.to_vec())
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
/// Primitive membership rules, restricted to the declared domain.
pub enum Rule {
    /// Reject every address.
    Empty,
    /// Accept every address.
    Full,
    /// Require this logical bit to be one, counting from the most significant live bit.
    Bit(usize),
    /// Accept addresses containing an odd number of one bits.
    OddParity,
    /// Above 24 bits, corresponding bits must be adjacent in the chosen order.
    EqualHalves,
}

impl Rule {
    // Count a numeric prefix without building a comparison BDD in an
    // arbitrary variable order. The membership graph itself stays unchanged.
    pub(crate) fn below(self, width: usize, bound: &Count) -> BigUint {
        let n = &bound.0;
        match self {
            Self::Empty => BigUint::ZERO,
            Self::Full => n.clone(),
            Self::Bit(i) => {
                let shift = width - 1 - i;
                let half = BigUint::from(1u8) << shift;
                let cycles = n >> (shift + 1);
                let tail = if n.bit(shift as u64) {
                    n % &half
                } else {
                    BigUint::ZERO
                };
                (cycles << shift) + tail
            }
            Self::OddParity => {
                // Exactly one member per even/odd pair. An unmatched even
                // key inherits its parity from the high bits.
                let pairs = n >> 1usize;
                let extra = n.bit(0) && pairs.count_ones() % 2 == 1;
                pairs + u8::from(extra)
            }
            Self::EqualHalves => {
                // The keys are multiples of 2^(w/2)+1, starting at zero.
                let base = BigUint::from(1u8) << (width / 2);
                (n + &base) / (base + 1u8)
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Bit {
    byte: u8,
    mask: u8,
}

impl Bit {
    fn position(self, width: usize) -> usize {
        (width.div_ceil(8) - 1 - self.byte as usize) * 8 + self.mask.trailing_zeros() as usize
    }

    fn read(self, key: &[u8]) -> bool {
        key[self.byte as usize] & self.mask != 0
    }
}

fn compile(domain: Domain, levels: &[usize]) -> Box<[Bit]> {
    let padding = domain.byte_len() * 8 - domain.width();
    levels
        .iter()
        .map(|i| {
            let offset = padding + i;
            Bit {
                byte: (offset / 8) as u8,
                mask: 0x80 >> (offset % 8),
            }
        })
        .collect()
}

#[derive(Clone, Copy)]
enum Origin {
    List,
    Rule(Rule),
    // The order is chosen per operation. Always consult `bits`.
    Combined,
}

pub(crate) struct Diagram {
    bdd: Bdd,
    bits: Box<[Bit]>,
    origin: Origin,
}

impl Diagram {
    pub fn is_list(&self) -> bool {
        matches!(self.origin, Origin::List)
    }

    pub fn is_bit_rule(&self) -> bool {
        matches!(self.origin, Origin::Rule(Rule::Bit(_)))
    }

    pub fn constant(&self) -> Option<bool> {
        self.bdd.root_pointer().as_bool()
    }

    // Only primitive selection needs the difference of two closed forms.
    // All graph traversals use the same numeric counts as rank.
    pub fn completions(&self, start: &BigUint, free: usize) -> BigUint {
        let Origin::Rule(rule) = self.origin else {
            unreachable!("expected a primitive rule")
        };
        let end = start + (BigUint::from(1u8) << free);
        rule.below(self.bits.len(), &Count(end))
            - rule.below(self.bits.len(), &Count(start.clone()))
    }

    pub fn list(domain: Domain, mut keys: Vec<&[u8]>, order: Order<'_>) -> Result<Self, Error> {
        let bits = compile(domain, &order.levels(domain.width())?);
        let bdd = list_bdd(&bits, &mut keys)?;
        Ok(Self {
            bdd,
            bits,
            origin: Origin::List,
        })
    }

    pub fn rule(domain: Domain, rule: Rule, order: Order<'_>) -> Result<Self, Error> {
        let w = domain.width();
        let levels = order.levels(w)?;
        let vars = w as u16;
        let bdd = match rule {
            Rule::Empty => finish(&[BddNode::mk_zero(vars)])?,
            Rule::Full => finish(&terminals(w))?,
            Rule::Bit(i) => {
                let level = levels
                    .iter()
                    .position(|&b| b == i)
                    .ok_or(Error::InvalidBit)?;
                let mut nodes = terminals(w);
                nodes.push(BddNode::mk_node(
                    Var::from_index(level),
                    Ptr::zero(),
                    Ptr::one(),
                ));
                finish(&nodes)?
            }
            Rule::OddParity => parity(w)?,
            Rule::EqualHalves if !w.is_multiple_of(2) => return Err(Error::OddWidth),
            Rule::EqualHalves
                if levels
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .all(|[a, b]| a.abs_diff(*b) == w / 2) =>
            {
                paired(w)?
            }
            Rule::EqualHalves if w <= 24 => small_equality(&levels),
            Rule::EqualHalves => return Err(Error::UnsupportedOrder),
        };
        Ok(Self {
            bdd,
            bits: compile(domain, &levels),
            origin: Origin::Rule(rule),
        })
    }

    pub fn count(&self, domain: Domain) -> Result<Count, Error> {
        if !domain.full_width() && !self.is_list() {
            return Count::checked(domain, self.below_fast(domain, &domain.length()));
        }
        Count::checked(domain, self.bdd.exact_cardinality())
    }

    // In numeric order the remaining function after fixing a prefix is
    // a single subgraph. Carry its root down the interval stack.
    pub fn numeric_root(&self) -> Option<Ptr> {
        let w = self.bits.len();
        self.bits
            .iter()
            .enumerate()
            .all(|(i, bit)| bit.position(w) == w - 1 - i)
            .then(|| self.bdd.root_pointer())
    }

    pub fn split_numeric(&self, node: Ptr, free: usize) -> (Ptr, Ptr) {
        let level = self.bdd.var_of(node).to_index();
        debug_assert!(level >= self.bits.len() - free);
        if level == self.bits.len() - free {
            (self.bdd.low_link_of(node), self.bdd.high_link_of(node))
        } else {
            (node, node) // reduced graph skipped this bit
        }
    }

    /// Classify every completion of a numeric prefix at once. Children
    /// precede parents even when numeric order differs from diagram order.
    /// A bit mask records whether false, true, or both remain reachable.
    pub(crate) fn classify(
        &self,
        prefix: &BigUint,
        free: usize,
        positions: &[u16],
        scratch: &mut Vec<u8>,
    ) -> Option<bool> {
        if self.bdd.is_false() {
            return Some(false);
        }
        if self.bdd.is_true() {
            return Some(true);
        }
        scratch.clear();
        scratch.extend([1, 2]);
        for index in 2..self.bdd.size() {
            let node = Ptr::from_index(index);
            let position = if positions.is_empty() {
                self.bits[self.bdd.var_of(node).to_index()].position(self.bits.len())
            } else {
                positions[index] as usize
            };
            let low = scratch[self.bdd.low_link_of(node).to_index()];
            let high = scratch[self.bdd.high_link_of(node).to_index()];
            scratch.push(if position < free {
                low | high
            } else if prefix.bit(position as u64) {
                high
            } else {
                low
            });
        }
        match scratch[self.bdd.root_pointer().to_index()] {
            1 => Some(false),
            2 => Some(true),
            _ => None,
        }
    }

    pub fn contains(&self, key: &[u8]) -> bool {
        self.evaluate(|bit| bit.read(key))
    }

    pub(crate) fn count_matches<'a>(&self, keys: impl Iterator<Item = &'a [u8]>) -> usize {
        // The root of a supplied single-bit rule already names the exact
        // byte and mask. Resolve them just once for a packed batch.
        if let Origin::Rule(Rule::Bit(_)) = self.origin {
            let bit = self.bits[self.bdd.var_of(self.bdd.root_pointer()).to_index()];
            return keys.filter(|key| bit.read(key)).count();
        }
        keys.filter(|key| self.contains(key)).count()
    }

    // Only visit the selected path. Skipped variables require no reads.
    fn evaluate(&self, mut read: impl FnMut(Bit) -> bool) -> bool {
        let mut node = self.bdd.root_pointer();
        while !node.is_terminal() {
            let bit = self.bits[self.bdd.var_of(node).to_index()];
            node = if read(bit) {
                self.bdd.high_link_of(node)
            } else {
                self.bdd.low_link_of(node)
            };
        }
        node.is_one()
    }
}

// Children precede parents. Biodivine uses the last node as the root.
fn terminals(w: usize) -> Vec<BddNode> {
    vec![BddNode::mk_zero(w as u16), BddNode::mk_one(w as u16)]
}

fn push(nodes: &mut Vec<BddNode>, node: BddNode) -> Result<Ptr, Error> {
    u32::try_from(nodes.len()).map_err(|_| Error::Capacity)?;
    let ptr = Ptr::from_index(nodes.len());
    nodes.push(node);
    Ok(ptr)
}

fn finish(nodes: &[BddNode]) -> Result<Bdd, Error> {
    Bdd::from_nodes(nodes).map_err(|_| Error::InvalidDiagram)
}

// Build the two possible suffix states once per level. Only odd is needed at the root.
fn parity(w: usize) -> Result<Bdd, Error> {
    let mut nodes = terminals(w);
    let (mut odd, mut even) = (Ptr::zero(), Ptr::one());
    for i in (0..w).rev() {
        let var = Var::from_index(i);
        let next = push(&mut nodes, BddNode::mk_node(var, odd, even))?;
        if i != 0 {
            even = push(&mut nodes, BddNode::mk_node(var, even, odd))?;
        }
        odd = next;
    }
    finish(&nodes)
}

fn paired(w: usize) -> Result<Bdd, Error> {
    let mut nodes = terminals(w);
    let mut suffix = Ptr::one();
    for i in (0..w).step_by(2).rev() {
        let second = Var::from_index(i + 1);
        let low = push(&mut nodes, BddNode::mk_node(second, suffix, Ptr::zero()))?;
        let high = push(&mut nodes, BddNode::mk_node(second, Ptr::zero(), suffix))?;
        suffix = push(&mut nodes, BddNode::mk_node(Var::from_index(i), low, high))?;
    }
    finish(&nodes)
}

// Nonadjacent pairs can require exponential storage. Keep this as a small control.
fn small_equality(levels: &[usize]) -> Bdd {
    let env = BddVariableSet::new_anonymous(levels.len() as u16);
    let mut vars = env.variables();
    for (level, &logical) in levels.iter().enumerate() {
        vars[logical] = Var::from_index(level);
    }
    let half = levels.len() / 2;
    (0..half).rev().fold(env.mk_true(), |acc, i| {
        acc.and(&env.mk_var(vars[i]).iff(&env.mk_var(vars[i + half])))
    })
}

// Partition borrowed keys in place, then reduce the trie in postorder. An explicit
// stack avoids recursion through 1,024 levels. Duplicate rows end at the same leaf.
fn list_bdd(bits: &[Bit], keys: &mut [&[u8]]) -> Result<Bdd, Error> {
    enum Task<'a, 'k> {
        Split(usize, &'a mut [&'k [u8]]),
        Join(usize),
    }
    if keys.is_empty() {
        return finish(&[BddNode::mk_zero(bits.len() as u16)]);
    }
    let mut nodes = terminals(bits.len());
    let mut unique = HashMap::new();
    let mut stack = vec![Task::Split(0, keys)];
    let mut results = Vec::new();
    while let Some(task) = stack.pop() {
        match task {
            Task::Split(_, []) => results.push(Ptr::zero()),
            Task::Split(i, _) if i == bits.len() => results.push(Ptr::one()),
            Task::Split(i, rows) => {
                let mut mid = 0;
                for j in 0..rows.len() {
                    if !bits[i].read(rows[j]) {
                        rows.swap(mid, j);
                        mid += 1;
                    }
                }
                let (low, high) = rows.split_at_mut(mid);
                stack.push(Task::Join(i));
                stack.push(Task::Split(i + 1, high));
                stack.push(Task::Split(i + 1, low));
            }
            Task::Join(i) => {
                let high = results.pop().unwrap();
                let low = results.pop().unwrap();
                let ptr = if low == high {
                    low
                } else {
                    let node = BddNode::mk_node(Var::from_index(i), low, high);
                    if let Some(&ptr) = unique.get(&node) {
                        ptr
                    } else {
                        if nodes.len() >= MAX_NODES {
                            return Err(Error::Capacity);
                        }
                        nodes.try_reserve(1).map_err(|_| Error::Capacity)?;
                        unique.try_reserve(1).map_err(|_| Error::Capacity)?;
                        let ptr = push(&mut nodes, node)?;
                        unique.insert(node, ptr);
                        ptr
                    }
                };
                results.push(ptr);
            }
        }
    }
    debug_assert_eq!(results, [Ptr::from_index(nodes.len() - 1)]);
    finish(&nodes)
}
