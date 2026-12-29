//! Independent answers and inputs for the adversarial test. Nothing here
//! calls the adaptive module. A set is an ordered set of big-endian byte
//! strings. Bit positions count from the least significant bit. Endpoints
//! carry one extra leading byte, so that 2^width has a representation.
use std::collections::BTreeSet;
use sultanset::{Count, Domain, Error};

pub type Key = Vec<u8>;
pub type Keys = BTreeSet<Key>;

/// SplitMix64. Every case owns a generator derived from its seed and index.
pub struct Rng(u64);

fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

impl Rng {
    pub fn for_case(seed: u64, case: u64) -> Self {
        Self(mix(seed ^ mix(case.wrapping_add(0x51ed_270b_1d2f_a3c7))))
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        mix(self.0)
    }

    pub fn wide(&mut self) -> u128 {
        u128::from(self.next()) << 64 | u128::from(self.next())
    }

    /// Uniform enough for test inputs. `n` must be positive.
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    /// Inclusive at both ends.
    pub fn range(&mut self, low: usize, high: usize) -> usize {
        low + self.below(high - low + 1)
    }

    pub fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    pub fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len())]
    }
}

pub fn bit(key: &[u8], i: usize) -> bool {
    key[key.len() - 1 - i / 8] >> (i % 8) & 1 == 1
}

pub fn flip(key: &mut [u8], i: usize) {
    let last = key.len() - 1;
    key[last - i / 8] ^= 1 << (i % 8);
}

/// The key as an endpoint.
pub fn endpoint(key: &[u8]) -> Vec<u8> {
    [&[0], key].concat()
}

/// Add or subtract one. The caller rules out a borrow below zero. The
/// extra byte absorbs a carry out of 2^width.
pub fn step(end: &[u8], up: bool) -> Vec<u8> {
    let mut out = end.to_vec();
    for byte in out.iter_mut().rev() {
        let (value, wrapped) = if up {
            byte.overflowing_add(1)
        } else {
            byte.overflowing_sub(1)
        };
        *byte = value;
        if !wrapped {
            break;
        }
    }
    out
}

/// An endpoint as the library's count, or none above 2^1024.
pub fn count(end: &[u8]) -> Option<Count> {
    Count::from_be_bytes(Domain::new(1024).unwrap(), end).ok()
}

/// Addresses `[0, end)` of `width` bits.
pub struct Universe {
    pub width: usize,
    pub stride: usize,
    pub end: Vec<u8>,
    pub domain: Domain,
}

impl Universe {
    pub fn full_end(width: usize) -> Vec<u8> {
        let mut end = vec![0; width.div_ceil(8) + 1];
        flip(&mut end, width);
        end
    }

    pub fn new(width: usize, end: Vec<u8>) -> Self {
        let length = count(&end).unwrap();
        Self {
            width,
            stride: width.div_ceil(8),
            domain: Domain::with_len(width, length).unwrap(),
            end,
        }
    }

    pub fn clipped(&self) -> bool {
        self.end != Self::full_end(self.width)
    }

    /// What the documented key checks say, in their documented order.
    pub fn classify(&self, key: &[u8]) -> Result<(), Error> {
        if key.len() != self.stride {
            return Err(Error::WrongLength);
        }
        if (self.width..8 * self.stride).any(|i| bit(key, i)) {
            return Err(Error::NonzeroPadding);
        }
        if endpoint(key) >= self.end {
            return Err(Error::OutOfDomain);
        }
        Ok(())
    }

    /// The whole width, the least length holding every key, or a length
    /// drawn between the two. An empty set can have an empty universe.
    pub fn around(rng: &mut Rng, width: usize, greatest: Option<&Key>) -> Self {
        let tight = greatest.map_or(vec![0; width.div_ceil(8) + 1], |key| {
            step(&endpoint(key), true)
        });
        let end = match rng.below(10) {
            0..=3 => Self::full_end(width),
            4..=6 => tight,
            _ => endpoint(&random_key(rng, width)).max(tight),
        };
        Self::new(width, end)
    }
}

pub fn random_key(rng: &mut Rng, width: usize) -> Key {
    let mut key: Key = (0..width.div_ceil(8)).map(|_| rng.next() as u8).collect();
    for i in width..8 * key.len() {
        if bit(&key, i) {
            flip(&mut key, i);
        }
    }
    key
}

/// Keys that share a template outside some varying bits. Flipping a group
/// of fixed bits gives a parallel family that the first one's mask cannot
/// hold, the source of exceptions and of conflicting templates.
#[derive(Clone)]
pub struct Shape {
    pub template: Key,
    /// Varying bits in increasing significance.
    pub positions: Vec<usize>,
    /// Groups of fixed bits. Each subset of the groups is one family.
    pub flips: Vec<Vec<usize>>,
}

impl Shape {
    pub fn random(rng: &mut Rng, width: usize, varying: usize) -> Self {
        let style = rng.below(4);
        Self::styled(rng, width, varying, style)
    }

    /// Style 0 is one run, 1 hugs word boundaries, 2 is two runs at the
    /// ends of the key and 3 is scattered.
    pub fn styled(rng: &mut Rng, width: usize, varying: usize, style: usize) -> Self {
        let mut chosen = BTreeSet::new();
        match style {
            // One contiguous span, often touching either end of the key.
            0 => {
                let low = match rng.below(4) {
                    0 => 0,
                    1 => width - varying,
                    _ => rng.below(width - varying + 1),
                };
                chosen.extend(low..low + varying);
            }
            // Bits beside the 64-bit word boundaries and both ends.
            1 => {
                let mut edges: Vec<usize> = (0..=width / 64)
                    .flat_map(|word| [64 * word, 64 * word + 1, 64 * word + 63])
                    .chain([width - 1, width.saturating_sub(2), 7, 8])
                    .filter(|&i| i < width)
                    .collect();
                while chosen.len() < varying && !edges.is_empty() {
                    chosen.insert(edges.swap_remove(rng.below(edges.len())));
                }
            }
            // A low run and a high run, so that the span is far wider.
            2 => {
                let low = varying / 2;
                chosen.extend(0..low);
                chosen.extend(width - (varying - low)..width);
            }
            _ => {}
        }
        while chosen.len() < varying {
            chosen.insert(rng.below(width));
        }
        let mut template = match rng.below(6) {
            0 => vec![0; width.div_ceil(8)],
            1 => {
                let mut ones = vec![0; width.div_ceil(8)];
                (0..width).for_each(|i| flip(&mut ones, i));
                ones
            }
            _ => random_key(rng, width),
        };
        for &i in &chosen {
            if bit(&template, i) {
                flip(&mut template, i);
            }
        }
        let mut shape = Self {
            template,
            positions: chosen.into_iter().collect(),
            flips: vec![],
        };
        shape.choose_flips(rng, width, false);
        shape
    }

    /// Up to three groups of fixed bits. A group starts at the top bit,
    /// beside a varying bit or anywhere. A single bit rarely pays for an
    /// exception, so most groups are wide enough to save bytes in every
    /// member once they are fixed. `wide` asks for exactly two such groups.
    pub fn choose_flips(&mut self, rng: &mut Rng, width: usize, wide: bool) {
        let mut taken: BTreeSet<usize> = self.positions.iter().copied().collect();
        let beside = self.positions.first().map_or(0, |&p| p + 1);
        self.flips.clear();
        for start in [width - 1, beside, rng.below(width)] {
            if (wide && self.flips.len() == 2) || (!wide && !rng.chance(70)) {
                continue;
            }
            let size = match wide {
                true => rng.pick(&[8, 12, 20]),
                false => rng.pick(&[1, 1, 2, 8, 12, 20, 30]),
            };
            let mut group = vec![];
            for i in 0..4 * size {
                // The first tries are the start and its lower neighbors.
                let candidate = if i < size && i <= start {
                    start - i
                } else {
                    rng.below(width)
                };
                if group.len() < size && candidate < width && taken.insert(candidate) {
                    group.push(candidate);
                }
            }
            if !group.is_empty() {
                self.flips.push(group);
            }
        }
    }

    /// Change the mask and keep the template wherever both masks fix a bit.
    pub fn neighbor(&self, rng: &mut Rng, width: usize) -> Self {
        let mut positions: BTreeSet<usize> = self.positions.iter().copied().collect();
        match rng.below(3) {
            0 if !positions.is_empty() => {
                let drop = self.positions[rng.below(self.positions.len())];
                positions.remove(&drop);
            }
            1 => positions = positions.iter().map(|&p| (p + 1) % width).collect(),
            _ => {
                positions.insert(rng.below(width));
            }
        }
        let mut template = self.template.clone();
        for &i in &positions {
            if bit(&template, i) {
                flip(&mut template, i);
            }
        }
        let mut shape = Self {
            template,
            positions: positions.into_iter().collect(),
            flips: vec![],
        };
        shape.choose_flips(rng, width, false);
        shape
    }

    pub fn families(&self) -> usize {
        1 << self.flips.len()
    }

    /// The member with this code in one family. Codes order the members of
    /// a family. Beyond 128 varying bits the rest follow from the code.
    pub fn key(&self, code: u128, family: usize) -> Key {
        let mut key = self.template.clone();
        for (j, &position) in self.positions.iter().enumerate() {
            let set = if j < 128 {
                code >> j & 1 == 1
            } else {
                mix(code as u64 ^ (code >> 64) as u64 ^ (j as u64) << 48) & 1 == 1
            };
            if set {
                flip(&mut key, position);
            }
        }
        for (i, group) in self.flips.iter().enumerate() {
            if family >> i & 1 == 1 {
                group.iter().for_each(|&position| flip(&mut key, position));
            }
        }
        key
    }

    fn code_mask(&self) -> u128 {
        match self.positions.len() {
            0 => 0,
            v if v >= 128 => u128::MAX,
            v => (1 << v) - 1,
        }
    }

    pub fn random_code(&self, rng: &mut Rng) -> u128 {
        rng.wide() & self.code_mask()
    }

    /// About `n` distinct codes: a dense subset of a small space, a run of
    /// neighbors or scattered draws. Sometimes both extreme codes.
    pub fn codes(&self, rng: &mut Rng, n: usize) -> Vec<u128> {
        let (v, mask) = (self.positions.len(), self.code_mask());
        let mut out = BTreeSet::new();
        if v < 20 && n >= (1 << v) / 2 {
            out.extend((0..1u128 << v).filter(|_| rng.below(1 << v) < n));
        } else {
            if rng.chance(25) {
                let base = rng.wide();
                out.extend((0..n as u128).map(|i| base.wrapping_add(i) & mask));
            }
            for _ in 0..4 * n + 16 {
                if out.len() >= n {
                    break;
                }
                out.insert(rng.wide() & mask);
            }
        }
        if rng.chance(30) {
            out.extend([0, mask]);
        }
        out.into_iter().collect()
    }

    /// `core` members of one family and `outliers` members of the others,
    /// with codes drawn from a pool that both operands of a pair share.
    pub fn population(
        &self,
        rng: &mut Rng,
        pool: &[u128],
        family: usize,
        core: usize,
        outliers: usize,
    ) -> Keys {
        let mut keys = Keys::new();
        if pool.is_empty() {
            return keys;
        }
        let mut pool = pool.to_vec();
        for i in 0..core.min(pool.len()) {
            let j = rng.range(i, pool.len() - 1);
            pool.swap(i, j);
            keys.insert(self.key(pool[i], family));
        }
        if self.families() > 1 {
            for _ in 0..outliers {
                let other = (family + rng.range(1, self.families() - 1)) % self.families();
                keys.insert(self.key(rng.pick(&pool), other));
            }
        }
        keys
    }
}

/// How the second operand's pattern relates to the first.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Relation {
    /// The same mask and template.
    Same,
    /// The same mask with a template that differs on a fixed bit, so only
    /// off-pattern keys can be shared.
    Conflict,
    /// A different mask.
    OtherMask,
    /// Unstructured keys.
    Scattered,
}

pub struct Case {
    pub universe: Universe,
    pub a: Keys,
    pub b: Keys,
    pub relation: Relation,
    /// The first operand's mask, for the failure report.
    pub varying: usize,
}

const WIDTHS: [usize; 32] = [
    1, 2, 3, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 64, 65, 71, 127, 128, 129, 191, 192, 193,
    255, 256, 257, 511, 512, 513, 1023, 1024, 1024,
];

fn size(rng: &mut Rng, scale: usize) -> usize {
    match rng.below(20) {
        0 => rng.below(5),
        1..=9 => rng.range(5, 130),
        10..=17 => rng.range(131, 700.min(131 + scale)),
        _ => rng.range(700.min(131 + scale), 3000.min(700 + 4 * scale)),
    }
}

fn subset(rng: &mut Rng, keys: &Keys, percent: usize) -> Keys {
    keys.iter()
        .filter(|_| rng.chance(percent))
        .cloned()
        .collect()
}

impl Case {
    /// `scale` bounds the larger sets, 300 for the stock run.
    pub fn random(rng: &mut Rng, scale: usize) -> Self {
        let width = if rng.chance(25) {
            rng.range(1, 1024)
        } else {
            rng.pick(&WIDTHS)
        };
        // One case in five aims two bitmaps at each other: a small mask,
        // two wide groups of fixed bits that pay for their exceptions, and
        // a few off-pattern keys on each side that use the codes, and often
        // the family, of the other side's core.
        let crossed = width >= 64 && rng.chance(20);
        // One in sixteen is a single run of about a machine word that
        // seldom starts on a byte boundary, in a key longer than a word.
        let run = !crossed && width >= 72 && rng.chance(6);
        let varying = match rng.below(10) {
            _ if crossed => rng.range(5, 12),
            _ if run => rng.range(56, 66),
            0..=4 => rng.below(13.min(width) + 1),
            5..=7 => rng.range(14.min(width), 40.min(width)),
            _ => rng.range(40.min(width), 200.min(width)),
        };
        let mut shape = match run {
            true => Shape::styled(rng, width, varying, 0),
            false => Shape::random(rng, width, varying),
        };
        if crossed {
            shape.choose_flips(rng, width, true);
        }
        let few = |rng: &mut Rng, n: usize| rng.range(1, 1 + n / 16);
        let n = if crossed {
            rng.range(40, 400)
        } else {
            size(rng, scale)
        };
        let pool = shape.codes(rng, n + n / 2 + 8);
        let rare = if crossed { few(rng, n) } else { 0 };
        let rare = rare.max(
            rng.pick(&[
                0,
                0,
                1,
                2,
                n / 50,
                n / 20,
                n / 8,
                n / 8,
                n / 3,
                n / 2,
                n / 2 + 1,
            ]) * usize::from(!crossed),
        );
        let scatter =
            |rng: &mut Rng, n: usize| -> Keys { (0..n).map(|_| random_key(rng, width)).collect() };
        let a = if !crossed && rng.chance(12) {
            scatter(rng, n)
        } else {
            shape.population(rng, &pool, 0, n, rare)
        };

        let relation = match rng.below(10) {
            0..=6 if crossed => Relation::Conflict,
            _ if crossed => Relation::Same,
            0..=3 => Relation::Same,
            4..=6 if shape.families() > 1 => Relation::Conflict,
            7..=8 => Relation::OtherMask,
            9 => Relation::Scattered,
            _ => Relation::Same,
        };
        // Sizes on both sides of the factors of eight and sixteen at which
        // the mixed intersections change strategy, and far beyond them.
        let n = a.len();
        let exact = match rng.below(18) {
            0 => Some(8 * n - usize::from(n > 0)),
            1 => Some(8 * n),
            2 => Some(8 * n + 1),
            3 => Some((n / 8).saturating_sub(1)),
            4 => Some(n / 8),
            5 => Some(n / 8 + 1),
            6 => Some(16 * n),
            7 => Some(16 * n + 1),
            8 => Some(40 * n + rng.below(9)),
            9 => Some(n / 16),
            10 => Some(n / 40),
            _ => None,
        }
        .filter(|&m| !crossed && m <= 3000.min(4 * scale));
        let m = match exact {
            Some(m) => m,
            None if crossed => rng.range(40, 400),
            None => size(rng, scale),
        };
        let other = match relation {
            Relation::OtherMask => shape.neighbor(rng, width),
            _ => shape.clone(),
        };
        let family = match relation {
            Relation::Conflict => rng.range(1, shape.families() - 1),
            _ => 0,
        };
        let rare = match crossed {
            true => few(rng, m),
            false => rng.pick(&[0, 1, 2, m / 50, m / 20, m / 8, m / 8, m / 3]),
        };
        let mut b = match relation {
            Relation::Scattered => scatter(rng, m),
            Relation::OtherMask => {
                let pool = other.codes(rng, m + 8);
                other.population(rng, &pool, family, m, rare)
            }
            _ => other.population(rng, &pool, family, m, rare),
        };
        // A third of the pairs stay pure, so that two masks can agree
        // exactly or conflict on a bit that both of them fix.
        if rng.chance(67) {
            // Shared members, whichever part of either layout they fall in.
            let shared = rng.pick(&[0, 3, 30, 100]);
            b.extend(subset(rng, &a, shared));
            // Near misses: one bit away from a member of the first operand.
            for key in subset(rng, &a, 5) {
                let mut near = key;
                flip(&mut near, rng.below(width));
                b.insert(near);
            }
        }
        if let Some(m) = exact {
            let mut all: Vec<Key> = b.into_iter().collect();
            while all.len() > m {
                all.swap_remove(rng.below(all.len()));
            }
            b = all.into_iter().collect();
            for _ in 0..4 * m + 16 {
                if b.len() >= m {
                    break;
                }
                b.insert(match relation {
                    Relation::Scattered => random_key(rng, width),
                    _ => other.key(other.random_code(rng), family),
                });
            }
        }
        let greatest = a.last().max(b.last());
        Self {
            universe: Universe::around(rng, width, greatest),
            a,
            b,
            relation,
            varying,
        }
    }
}
