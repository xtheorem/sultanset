//! M8 differential checks of mixed and unequal layouts against plain sets.
//!
//! Universe: fixed-width big-endian keys in [0, length), 6 to 1,024 bits
//! wide, full or clipped. Membership: explicit lists. The model is an ordered
//! set of key bytes, or one `u64` holding a bit per value of a six-bit space.
//! Expected answers come from set intersection, a binary search in the sorted
//! model and bit counts. No library call computes an expected value, and no
//! check depends on which internal path gives the answer.
//!
//! Operations: intersection counts in both operand orders, between adaptive
//! sets in every layout pair the importer accepts and with a packed `Set`.
//! Then membership, rank by key and by endpoint, select and the first member
//! of a window, at members, their neighbors and keys that break a fixed bit.
//! Nothing is timed and no bytes are counted.
//!
//! The importer decides which forced layouts are feasible, so every test
//! counts the layout pairs it reached and requires the ones it was written
//! for. The seeds are fixed. A failure names its case. `--nocapture` prints
//! the counts. Run it optimized, as the release checks do:
//!
//! ```sh
//! cargo test --release --test m8_oracle -- --nocapture
//! ```
use std::collections::BTreeSet;
use sultanset::{
    Count, Domain, Error, Set,
    adaptive::{AdaptiveSet, Layout, Options},
};

type Key = Vec<u8>;
type Model = BTreeSet<Key>;

const LAYOUTS: [Layout; 6] = [
    Layout::Packed,
    Layout::Projected,
    Layout::MaskedList,
    Layout::Dense,
    Layout::MaskedExceptions,
    Layout::DenseExceptions,
];
/// Layout bytes a forced import may add to its input.
const BUDGET: usize = 1 << 20;

fn slot(layout: Layout) -> usize {
    LAYOUTS.iter().position(|&l| l == layout).unwrap()
}

fn mix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        mix(self.0)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// Bit zero is the least significant bit of the last byte.
fn flip(key: &mut [u8], position: usize) {
    let last = key.len() - 1;
    key[last - position / 8] ^= 1 << (position % 8);
}

/// A copy of `template` with bit `i` of `code` added at `positions[i]`.
/// The template must be clear there.
fn place(template: &[u8], positions: &[usize], code: u64) -> Key {
    let mut key = template.to_vec();
    for (i, &position) in positions.iter().enumerate() {
        if code >> i & 1 == 1 {
            flip(&mut key, position);
        }
    }
    key
}

/// The next or previous unsigned integer of the same byte length.
fn step(key: &[u8], up: bool) -> Option<Key> {
    let mut out = key.to_vec();
    for byte in out.iter_mut().rev() {
        let (value, wrapped) = if up {
            byte.overflowing_add(1)
        } else {
            byte.overflowing_sub(1)
        };
        *byte = value;
        if !wrapped {
            return Some(out);
        }
    }
    None
}

struct Universe {
    name: &'static str,
    domain: Domain,
    width: usize,
    clipped: bool,
    /// The largest key.
    last: Key,
}

impl Universe {
    fn full(name: &'static str, width: usize) -> Self {
        let mut last = vec![255; width.div_ceil(8)];
        last[0] >>= last.len() * 8 - width;
        Self {
            name,
            domain: Domain::new(width).unwrap(),
            width,
            clipped: false,
            last,
        }
    }

    /// Keys below `length`, itself written as a key of this width.
    fn below(name: &'static str, width: usize, length: Key) -> Self {
        let whole = Domain::new(width).unwrap();
        let end = Count::from_be_bytes(whole, &length).unwrap();
        Self {
            name,
            domain: Domain::with_len(width, end).unwrap(),
            width,
            clipped: true,
            last: step(&length, false).unwrap(),
        }
    }

    fn zero(&self) -> Key {
        vec![0; self.last.len()]
    }

    fn one_bit(&self, position: usize) -> Key {
        place(&self.zero(), &[position], 1)
    }

    fn holds(&self, key: &[u8]) -> bool {
        key <= &self.last[..]
    }

    fn endpoint(&self, key: &[u8]) -> Count {
        Count::from_be_bytes(self.domain, key).unwrap()
    }

    /// A random key, biased toward both ends of the domain.
    fn random(&self, rng: &mut Rng) -> Key {
        let mut key: Key = (0..self.last.len()).map(|_| rng.next() as u8).collect();
        key[0] &= self.last[0];
        let keep = rng.below(key.len() + 1);
        let cleared = key.len() - keep;
        for byte in &mut key[..cleared] {
            *byte = 0;
        }
        if rng.below(4) == 0 {
            // Count down from the largest key instead.
            for (byte, top) in key.iter_mut().zip(&self.last).rev().take(keep.max(1)) {
                *byte = top.wrapping_sub(*byte & 3);
            }
        }
        if self.holds(&key) {
            key
        } else {
            self.last.clone()
        }
    }
}

struct Operand {
    sorted: Vec<Key>,
    model: Model,
    plain: Set,
    variants: Vec<AdaptiveSet>,
}

/// The automatic import, then every layout the importer will build by force.
fn operand(u: &Universe, model: Model) -> Operand {
    let flat = || model.iter().flatten().copied().collect::<Vec<u8>>();
    let mut variants = vec![AdaptiveSet::from_sorted(u.domain, flat()).unwrap()];
    for layout in LAYOUTS {
        let bytes = flat();
        let options = Options::default()
            .with_layout(layout)
            .with_max_bytes(bytes.capacity() + BUDGET);
        if let Ok((set, _)) = AdaptiveSet::try_import(u.domain, bytes, options) {
            assert_eq!(set.layout(), layout);
            variants.push(set);
        }
    }
    let total = Count::from(model.len() as u64);
    for set in &variants {
        assert_eq!(set.cardinality(), &total, "{} {:?}", u.name, set.layout());
        assert!(
            set.iter().eq(model.iter().cloned()),
            "{} {:?}",
            u.name,
            set.layout()
        );
    }
    Operand {
        sorted: model.iter().cloned().collect(),
        plain: Set::from_sorted_bytes(u.domain, flat()).unwrap(),
        variants,
        model,
    }
}

#[derive(Default)]
struct Tally {
    pairs: [[usize; 6]; 6],
    answers: usize,
}

impl Tally {
    fn pair(&mut self, a: &AdaptiveSet, b: &AdaptiveSet) {
        self.pairs[slot(a.layout())][slot(b.layout())] += 1;
    }

    /// Compared pairs with these layouts, in either operand order.
    fn seen(&self, a: Layout, b: Layout) -> usize {
        let (a, b) = (slot(a), slot(b));
        self.pairs[a][b] + if a == b { 0 } else { self.pairs[b][a] }
    }
}

/// Every variant of one operand against every variant of the other.
fn compare(a: &Operand, b: &Operand, tally: &mut Tally, case: &str) {
    let expected = Count::from(a.model.intersection(&b.model).count() as u64);
    for (near, far) in [(a, b), (b, a)] {
        for x in &near.variants {
            let label = || format!("{case}: {:?} with packed", x.layout());
            assert_eq!(
                x.intersection_count(&far.plain).unwrap(),
                expected,
                "{}",
                label()
            );
            assert_eq!(
                far.plain.intersection_count(x).unwrap(),
                expected,
                "{}",
                label()
            );
            tally.answers += 2;
        }
    }
    for x in &a.variants {
        for y in &b.variants {
            let label = || format!("{case}: {:?} with {:?}", x.layout(), y.layout());
            assert_eq!(x.overlap(y).unwrap(), expected, "{}", label());
            assert_eq!(y.overlap(x).unwrap(), expected, "{} reversed", label());
            assert_eq!(x.intersection_count(y).unwrap(), expected, "{}", label());
            tally.pair(x, y);
            tally.answers += 3;
        }
    }
}

/// The target, the key before it and the key after it, where they exist.
fn beside(u: &Universe, key: &[u8], targets: &mut BTreeSet<Key>) {
    for near in [Some(key.to_vec()), step(key, false), step(key, true)] {
        if let Some(near) = near.filter(|k| u.holds(k)) {
            targets.insert(near);
        }
    }
}

/// Rank and membership at each target. Select and the first member of a
/// window at one target in `sparse`, which keeps exhaustive runs short.
fn audit(u: &Universe, set: &Operand, targets: &BTreeSet<Key>, sparse: usize, case: &str) -> usize {
    let total = Count::from(set.sorted.len() as u64);
    let length = u.domain.length();
    let stride = u.last.len();
    let past = step(&u.last, true);
    for x in &set.variants {
        let label = |what: &str| format!("{case} {} {:?}: {what}", u.name, x.layout());
        assert_eq!(
            x.rank(length.clone()).unwrap(),
            total,
            "{}",
            label("endpoint")
        );
        assert_eq!(x.count_below(length.clone()).unwrap(), total);
        assert_eq!(
            x.select(total.clone()),
            None,
            "{}",
            label("select past the end")
        );
        assert!(
            x.members(length.clone()..length.clone())
                .unwrap()
                .next()
                .is_none()
        );
        assert_eq!(x.rank_bytes(&vec![0; stride + 1]), Err(Error::WrongLength));
        assert_eq!(x.rank_bytes(&u.last[1..]), Err(Error::WrongLength));
        // The first integer that is not a key: the length, or a set padding bit.
        if let Some(past) = &past {
            let refusal = if u.clipped {
                Error::OutOfDomain
            } else {
                Error::NonzeroPadding
            };
            assert_eq!(x.rank_bytes(past), Err(refusal), "{}", label("rank past"));
            assert_eq!(
                x.contains_bytes(past),
                Err(refusal),
                "{}",
                label("probe past")
            );
        }
        if stride <= 15 {
            let mut wide = [0; 16];
            wide[16 - stride..].copy_from_slice(&u.last);
            let beyond = Count::from_u128(u128::from_be_bytes(wide) + 2);
            assert_eq!(x.rank(beyond.clone()), Err(Error::InvalidWindow));
            assert_eq!(x.count_below(beyond), Err(Error::InvalidWindow));
        }
        for (index, target) in targets.iter().enumerate() {
            let below = set.sorted.partition_point(|k| k < target);
            let expected = Count::from(below as u64);
            let next = set.sorted.get(below);
            let at = || label(&format!("target {target:02x?}"));
            assert_eq!(x.rank_bytes(target).unwrap(), expected, "{}", at());
            assert_eq!(
                x.contains_bytes(target).unwrap(),
                next == Some(target),
                "{}",
                at()
            );
            if index % sparse != 0 {
                continue;
            }
            let end = u.endpoint(target);
            assert_eq!(x.rank(end.clone()).unwrap(), expected, "{}", at());
            assert_eq!(x.select(expected).as_ref(), next, "{}", at());
            let mut window = x.members(end..length.clone()).unwrap();
            assert_eq!(window.next().as_ref(), next, "{}", at());
        }
    }
    targets.len() * set.variants.len()
}

/// Digit `i` in base three: fix bit `i` at zero, fix it at one, or let it vary.
/// Returns one bit per six-bit value in the set: about two thirds of the
/// values that follow the frame, always with the smallest and the largest.
fn six_bit_population(frame: u64) -> u64 {
    let digit = |i: u32| frame / 3u64.pow(i) % 3;
    let follows = |v: u64| (0..6).all(|i| digit(i) == 2 || v >> i & 1 == digit(i));
    let smallest = (0..6)
        .filter(|&i| digit(i) == 1)
        .map(|i| 1 << i)
        .sum::<u64>();
    let largest = (0..6)
        .filter(|&i| digit(i) != 0)
        .map(|i| 1 << i)
        .sum::<u64>();
    (0..64)
        .filter(|&v| follows(v))
        .filter(|&v| v == smallest || v == largest || !mix(frame << 6 | v).is_multiple_of(3))
        .map(|v| 1u64 << v)
        .sum()
}

struct Frames {
    universe: Universe,
    /// Where the six logical bits sit in a key.
    positions: [usize; 6],
    /// Compare one ordered pair in this many.
    every: usize,
}

#[test]
fn every_pair_of_six_bit_frames() {
    let populations: Vec<u64> = (0..729).map(six_bit_population).collect();
    // The sample keeps its two extremes, so its varying bits are the frame's.
    assert_eq!(populations[0], 1);
    assert_eq!(populations[728] & (1 | 1 << 63), 1 | 1 << 63);
    assert_eq!(populations[728].count_ones(), 41, "the fixture changed");
    let spaces = [
        Frames {
            universe: Universe::full("six bits", 6),
            positions: [0, 1, 2, 3, 4, 5],
            every: 1,
        },
        Frames {
            universe: Universe::below("fifty addresses", 6, vec![50]),
            positions: [0, 1, 2, 3, 4, 5],
            every: 2,
        },
        Frames {
            universe: Universe::full("across a word", 70),
            positions: [61, 62, 63, 64, 65, 66],
            every: 11,
        },
        Frames {
            universe: Universe::full("top of 1,024 bits", 1024),
            positions: [1018, 1019, 1020, 1021, 1022, 1023],
            every: 11,
        },
        Frames {
            universe: Universe::full("spread over 1,024 bits", 1024),
            positions: [0, 9, 64, 517, 1000, 1023],
            every: 11,
        },
    ];
    let mut tally = Tally::default();
    let mut ranks = 0;
    for space in &spaces {
        let u = &space.universe;
        let zero = u.zero();
        let key = |v: u64| place(&zero, &space.positions, v);
        let live: u64 = (0..64).filter(|&v| u.holds(&key(v))).map(|v| 1 << v).sum();
        let targets: BTreeSet<Key> = (0..64).map(key).filter(|k| u.holds(k)).collect();
        let mut sets: Vec<(u64, Operand)> = populations
            .iter()
            .map(|&all| {
                let kept = all & live;
                let model = (0..64).filter(|v| kept >> v & 1 == 1).map(key).collect();
                (kept, operand(u, model))
            })
            .collect();
        for (frame, (kept, set)) in sets.iter_mut().enumerate() {
            // Rank at all 64 addresses, checked against the bits below each.
            for (v, target) in (0..64).map(|v| (v, key(v))).filter(|(_, k)| u.holds(k)) {
                let below = (*kept & ((1 << v) - 1)).count_ones() as usize;
                assert_eq!(set.sorted.partition_point(|k| k < &target), below);
            }
            ranks += audit(u, set, &targets, 4, &format!("frame {frame}"));
            // Pairs below use the automatic choice, the bitmap and the span.
            let mut index = 0;
            set.variants.retain(|x| {
                index += 1;
                index == 1 || matches!(x.layout(), Layout::Dense | Layout::Projected)
            });
        }
        for (i, (left, a)) in sets.iter().enumerate() {
            for (j, (right, b)) in sets.iter().enumerate() {
                if (i * 729 + j) % space.every != 0 {
                    continue;
                }
                let expected = Count::from(u64::from((left & right).count_ones()));
                for x in &a.variants {
                    for y in &b.variants {
                        assert_eq!(
                            x.overlap(y).unwrap(),
                            expected,
                            "{} frames {i} and {j}: {:?} with {:?}",
                            u.name,
                            x.layout(),
                            y.layout()
                        );
                        tally.pair(x, y);
                    }
                }
            }
        }
    }
    println!(
        "six-bit frames: layout pairs {:?}, rank targets {ranks}",
        tally.pairs
    );
    use Layout::*;
    // Ordered pairs, so both operand orders of every mixed pair are included.
    for (a, b, least) in [
        (Dense, Dense, 800_000),
        (Projected, Dense, 1_800_000),
        (Projected, Projected, 1_000_000),
    ] {
        assert!(
            tally.seen(a, b) >= least,
            "{a:?} with {b:?}: {:?}",
            tally.pairs
        );
    }
    assert!(ranks > 1_000_000, "{ranks}");
}

/// Coordinates of two cores inside a fourteen-bit window, with the window
/// bits each side fixes at one. Bit 14 is free for a conflict.
struct Shape {
    name: &'static str,
    left: &'static [usize],
    left_ones: &'static [usize],
    right: &'static [usize],
    right_ones: &'static [usize],
}

const SHAPES: [Shape; 10] = [
    Shape {
        name: "equal masks",
        left: &[0, 1, 2, 3, 4, 5, 6, 7],
        left_ones: &[],
        right: &[0, 1, 2, 3, 4, 5, 6, 7],
        right_ones: &[],
    },
    Shape {
        name: "nested above one run",
        left: &[0, 1, 2, 3, 4, 5],
        left_ones: &[],
        right: &[0, 1, 2, 3, 4, 5, 6, 7, 8],
        right_ones: &[],
    },
    Shape {
        name: "private bits above on both sides",
        left: &[0, 1, 2, 3, 4, 10],
        left_ones: &[],
        right: &[0, 1, 2, 3, 4, 7, 8],
        right_ones: &[],
    },
    Shape {
        name: "one private bit below the run",
        left: &[1, 2, 3, 4, 5, 6, 7],
        left_ones: &[],
        right: &[0, 1, 2, 3, 4, 5, 6, 7],
        right_ones: &[],
    },
    Shape {
        name: "one private bit below, fixed at one",
        left: &[1, 2, 3, 4, 5, 6, 7],
        left_ones: &[0, 9],
        right: &[0, 1, 2, 3, 4, 5, 6, 7, 9],
        right_ones: &[],
    },
    Shape {
        name: "a fixed bit splits the run",
        left: &[0, 1, 2, 3, 5, 6, 7, 8],
        left_ones: &[4],
        right: &[0, 1, 2, 3, 4, 5, 6, 7, 8],
        right_ones: &[],
    },
    Shape {
        name: "shared run of two bits",
        left: &[0, 1, 5, 6, 7, 8],
        left_ones: &[],
        right: &[0, 1, 3, 4, 10, 11],
        right_ones: &[],
    },
    Shape {
        name: "block at a nonzero offset on both sides",
        left: &[0, 1, 2, 3, 4, 5, 8],
        left_ones: &[7, 10],
        right: &[0, 1, 2, 3, 4, 5, 7, 10, 11],
        right_ones: &[8],
    },
    Shape {
        name: "no shared coordinate",
        left: &[0, 1, 2, 3, 4],
        left_ones: &[6],
        right: &[5, 6, 7, 8, 9],
        right_ones: &[1, 3],
    },
    Shape {
        name: "conflicting fixed bit",
        left: &[0, 1, 2, 3, 4, 5, 6, 7],
        left_ones: &[],
        right: &[0, 1, 2, 3, 4, 5, 6, 7],
        right_ones: &[14],
    },
];

/// A universe, the lowest window bit and a fixed bit above the window.
fn places() -> Vec<(Universe, usize, usize)> {
    let length = |width: usize, bits: &[usize]| {
        let whole = Universe::full("", width);
        bits.iter().fold(whole.zero(), |mut key, &bit| {
            flip(&mut key, bit);
            key
        })
    };
    vec![
        (Universe::full("32 bits", 32), 0, 30),
        (
            Universe::below("64 bits clipped", 64, length(64, &[63, 13, 12, 5, 0])),
            3,
            40,
        ),
        (Universe::full("72 bits across a word", 72), 56, 71),
        (
            // The clipped fixture of review 11: [0, 2^120 + 17).
            Universe::below("128 bits clipped", 128, length(128, &[120, 4, 0])),
            0,
            112,
        ),
        (Universe::full("1,024 bits, high window", 1024), 1000, 1023),
        (
            Universe::below("1,024 bits clipped", 1024, length(1024, &[1023, 512, 3, 0])),
            500,
            700,
        ),
    ]
}

/// Codes of one core. Both extremes are present, so every coordinate varies.
fn codes(rng: &mut Rng, bits: usize, dense: bool) -> Vec<u64> {
    let top = (1u64 << bits) - 1;
    let mut out = vec![0, top];
    if dense {
        out.extend((1..top).filter(|_| rng.next() & 1 == 1));
    } else {
        out.extend((0..40).map(|_| rng.next() & top));
    }
    out
}

fn core(
    u: &Universe,
    base: &[u8],
    shift: usize,
    at: &[usize],
    ones: &[usize],
    codes: &[u64],
) -> Model {
    let moved = |bits: &[usize]| bits.iter().map(|b| b + shift).collect::<Vec<_>>();
    let template = place(base, &moved(ones), u64::MAX);
    let at = moved(at);
    let keys: Model = codes
        .iter()
        .map(|&code| place(&template, &at, code))
        .collect();
    assert!(
        keys.iter().all(|key| u.holds(key)),
        "{} core leaves the domain",
        u.name
    );
    keys
}

/// Keys added to each side after its core. Most break that side's pattern.
fn outliers(
    mix: usize,
    u: &Universe,
    rng: &mut Rng,
    left: &Model,
    right: &Model,
) -> (Vec<Key>, Vec<Key>) {
    let any = |rng: &mut Rng, keys: &Model| keys.iter().nth(rng.below(keys.len())).unwrap().clone();
    match mix {
        0 => (vec![], vec![]),
        // Both ends of the domain on one side only.
        1 => (vec![u.zero(), u.last.clone()], vec![]),
        // The same outlier on both sides, and a core key of the other side.
        2 => (vec![u.last.clone(), any(rng, right)], vec![u.last.clone()]),
        // Keys of the other core and the key after this side's last one.
        3 => {
            let after = step(left.iter().next_back().unwrap(), true).unwrap();
            (
                vec![u.zero(), any(rng, right), any(rng, right)],
                vec![u.zero(), any(rng, left), after],
            )
        }
        _ => {
            let shared = u.random(rng);
            let mut a = vec![shared.clone(), u.random(rng), u.random(rng), u.random(rng)];
            let mut b = vec![shared, u.random(rng), u.random(rng)];
            a.push(any(rng, right));
            b.push(any(rng, left));
            (a, b)
        }
    }
}

/// Targets around the outliers, some core keys and keys breaking a fixed bit.
fn targets(u: &Universe, rng: &mut Rng, set: &Model, extra: &[Key], shift: usize) -> BTreeSet<Key> {
    let mut out = BTreeSet::new();
    beside(u, &u.zero(), &mut out);
    beside(u, &u.last, &mut out);
    for key in extra {
        beside(u, key, &mut out);
    }
    let sorted: Vec<&Key> = set.iter().collect();
    for i in [0, 1, sorted.len() / 2, sorted.len() - 2, sorted.len() - 1] {
        beside(u, sorted[i], &mut out);
    }
    for _ in 0..3 {
        let member = sorted[rng.below(sorted.len())];
        beside(u, member, &mut out);
        // Every window bit, its neighbors and the top bit, one flip at a time.
        let low = shift.saturating_sub(1);
        for position in (low..(shift + 16).min(u.width)).chain([u.width - 1]) {
            let mut other = member.clone();
            flip(&mut other, position);
            beside(u, &other, &mut out);
        }
    }
    out
}

#[test]
fn unequal_masks_and_off_pattern_keys() {
    let mut rng = Rng(0x0826_0001);
    let mut tally = Tally::default();
    let mut ranks = 0;
    for (u, shift, high) in places() {
        let base = u.one_bit(high);
        for (index, shape) in SHAPES.iter().enumerate() {
            // No outliers, then two of the four mixes. Each shape meets
            // every mix in some universe.
            for mix in [0, 1 + (index + shift) % 4, 1 + (index + shift + 1) % 4] {
                let case = format!("{}, {}, outliers {mix}", u.name, shape.name);
                let mut sides = [
                    (shape.left, shape.left_ones),
                    (shape.right, shape.right_ones),
                ]
                .map(|(at, ones)| {
                    [true, false].map(|dense| {
                        core(
                            &u,
                            &base,
                            shift,
                            at,
                            ones,
                            &codes(&mut rng, at.len(), dense),
                        )
                    })
                });
                let extra = outliers(mix, &u, &mut rng, &sides[0][0], &sides[1][0]);
                let extra = [extra.0, extra.1];
                for (cores, added) in sides.iter_mut().zip(&extra) {
                    for model in cores {
                        model.extend(added.iter().cloned());
                    }
                }
                let [left, right] = sides.map(|cores| cores.map(|model| operand(&u, model)));
                for a in &left {
                    for b in &right {
                        compare(a, b, &mut tally, &case);
                    }
                }
                // A set and itself, then its dense and sparse relatives.
                compare(&left[0], &left[0], &mut tally, &case);
                compare(&left[0], &left[1], &mut tally, &case);
                compare(&right[1], &right[0], &mut tally, &case);
                for (side, added) in [&left, &right].into_iter().zip(&extra) {
                    for set in side {
                        let at = targets(&u, &mut rng, &set.model, added, shift);
                        ranks += audit(&u, set, &at, 1, &case);
                    }
                }
            }
        }
    }
    println!(
        "unequal masks: layout pairs {:?}, answers {}, rank targets {ranks}",
        tally.pairs, tally.answers
    );
    use Layout::*;
    for (a, b, least) in [
        (Dense, Dense, 1_000),
        (Projected, Dense, 2_000),
        (Projected, Projected, 1_500),
        (MaskedList, Dense, 1_500),
        (DenseExceptions, DenseExceptions, 1_500),
        (DenseExceptions, Dense, 1_000),
        (DenseExceptions, Projected, 2_000),
        (MaskedExceptions, DenseExceptions, 1_500),
        (MaskedExceptions, Projected, 1_000),
    ] {
        assert!(
            tally.seen(a, b) >= least,
            "{a:?} with {b:?}: {:?}",
            tally.pairs
        );
    }
    assert!(tally.answers > 100_000, "{}", tally.answers);
    assert!(ranks > 500_000, "{ranks}");
}

/// Eleven logical bits at these key positions, lowest first.
struct Embedding {
    universe: Universe,
    positions: [usize; 11],
}

#[test]
fn rank_at_every_address_of_small_cores() {
    let spaces = [
        Embedding {
            universe: Universe::full("eleven bits", 11),
            positions: [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
        },
        Embedding {
            universe: Universe::below("2,000 addresses", 11, vec![0x07, 0xd0]),
            positions: [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
        },
        Embedding {
            universe: Universe::full("72 bits across a word", 72),
            positions: [58, 59, 60, 61, 62, 63, 64, 65, 66, 67, 68],
        },
        Embedding {
            universe: Universe::full("spread over 1,024 bits", 1024),
            positions: [0, 1, 2, 3, 63, 64, 65, 511, 1000, 1022, 1023],
        },
    ];
    // Logical bits that vary. The rest are fixed at the template value.
    // Sizes leave a partial byte, a partial word and several words.
    let cores: [&[usize]; 8] = [
        &[0, 1, 2],
        &[0, 1, 2, 3, 4, 5, 6],
        &[0, 1, 2, 3, 4, 5, 6, 7],
        &[0, 1, 2, 3, 4, 5, 6, 7, 8],
        &[1, 3, 4, 7, 8, 10],
        &[10],
        &[2, 3, 4, 5, 6, 7, 8, 9, 10],
        &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
    ];
    let mut rng = Rng(0x0826_0002);
    let mut ranks = 0;
    let mut layouts = [0usize; 6];
    for space in &spaces {
        let u = &space.universe;
        let zero = u.zero();
        let key = |v: u64| place(&zero, &space.positions, v);
        // Every address of the narrow spaces. One in three of the wide ones,
        // whose members and their neighbors are added for each set below.
        let thin = if u.width > 11 { 3 } else { 1 };
        let mut all: BTreeSet<Key> = (0..2048)
            .step_by(thin)
            .map(key)
            .filter(|k| u.holds(k))
            .collect();
        if u.width > 11 {
            // Keys outside the logical space: beside each address of a
            // sample, and with one more bit set below, between and above.
            let sample: Vec<Key> = all.iter().step_by(37).cloned().collect();
            for member in &sample {
                beside(u, member, &mut all);
                for position in [4, 62, 66, 70, u.width - 2] {
                    let mut other = member.clone();
                    flip(&mut other, position.min(u.width - 1));
                    beside(u, &other, &mut all);
                }
            }
        }
        for (index, varying) in cores.iter().enumerate() {
            for ones in [0u64, 0b101_0101_0101] {
                let fixed = (0..11)
                    .filter(|b| !varying.contains(b))
                    .fold(0, |n, b| n | (ones & 1 << b));
                let spread = |code: u64| {
                    fixed
                        | varying
                            .iter()
                            .enumerate()
                            .map(|(i, b)| (code >> i & 1) << b)
                            .sum::<u64>()
                };
                let top = (1u64 << varying.len()) - 1;
                let fills: [Vec<u64>; 5] = [
                    (0..=top).collect(),
                    (0..=top)
                        .filter(|&c| c == 0 || c == top || mix(c ^ fixed << 20) & 1 == 1)
                        .collect(),
                    // Nothing in the low half, so a prefix count meets empty words.
                    (0..=top).filter(|&c| c == 0 || c > top / 2).collect(),
                    // Nothing in the high half, so a suffix count does.
                    (0..=top).filter(|&c| c == top || c < top / 2 + 1).collect(),
                    vec![0, top / 3, top],
                ];
                for (fill, codes) in fills.iter().enumerate() {
                    for outliers in 0..2 {
                        let mut model: Model = codes
                            .iter()
                            .map(|&c| key(spread(c)))
                            .filter(|k| u.holds(k))
                            .collect();
                        if outliers == 1 {
                            // Both ends, random keys and one more logical address.
                            model.extend([u.zero(), u.last.clone()]);
                            model.extend((0..3).map(|_| u.random(&mut rng)));
                            model.insert(key(rng.next() % 2048).min(u.last.clone()));
                        }
                        let case = format!(
                            "core {index}, ones {ones:#b}, fill {fill}, outliers {outliers}"
                        );
                        let set = operand(u, model);
                        for x in &set.variants {
                            layouts[slot(x.layout())] += 1;
                        }
                        let mut at = all.clone();
                        for member in &set.sorted {
                            beside(u, member, &mut at);
                        }
                        ranks += audit(u, &set, &at, 16, &case);
                    }
                }
            }
        }
    }
    println!("small cores: sets per layout {layouts:?}, rank targets {ranks}");
    use Layout::*;
    for (layout, least) in [
        (Dense, 400),
        (DenseExceptions, 100),
        (MaskedExceptions, 100),
        (Projected, 500),
    ] {
        assert!(layouts[slot(layout)] >= least, "{layout:?}: {layouts:?}");
    }
    assert!(ranks > 5_000_000, "{ranks}");
}
