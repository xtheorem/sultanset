//! Differential checks of `AdaptiveSet::prepare32` across stored layouts.
//!
//! Universe: every `u32`. Membership: the generated sorted, distinct keys.
//! The converted index must have the same `Debug` form as one built by
//! `Prepared32::from_sorted` from the model. That form shows every field and
//! payload. Keys are placed under random masks one bit at a time, without
//! library help. The cases vary mask shape, code width, density, template
//! and the number and position of keys that break the pattern. Seeds are
//! fixed. Nothing is timed.
use std::collections::BTreeSet;
use sultanset::{
    Domain, Prepared32,
    adaptive::{AdaptiveSet, Layout, Options},
};

const LAYOUTS: [Layout; 6] = [
    Layout::Packed,
    Layout::Projected,
    Layout::MaskedList,
    Layout::Dense,
    Layout::MaskedExceptions,
    Layout::DenseExceptions,
];

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u32 {
        // xorshift64*, high half.
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 32) as u32
    }

    fn below(&mut self, n: u32) -> u32 {
        self.next() % n
    }
}

/// Convert from the automatic layout and all accepted forced ones.
fn check(name: &str, keys: &BTreeSet<u32>, reached: &mut [usize; 6]) {
    let keys: Vec<u32> = keys.iter().copied().collect();
    let expected = format!("{:?}", Prepared32::from_sorted(&keys).unwrap());
    let bytes: Vec<u8> = keys.iter().flat_map(|key| key.to_be_bytes()).collect();
    for force in [None].into_iter().chain(LAYOUTS.map(Some)) {
        let options = Options {
            force,
            max_bytes: 1 << 22,
            ..Options::default()
        };
        let domain = Domain::new(32).unwrap();
        let Ok(set) = AdaptiveSet::from_sorted_bytes(domain, bytes.clone(), options) else {
            assert!(force.is_some(), "{name}: automatic import failed");
            continue;
        };
        let layout = set.layout();
        assert!(force.is_none_or(|wanted| wanted == layout));
        reached[LAYOUTS.iter().position(|&x| x == layout).unwrap()] += 1;
        let prepared = set.prepare32().unwrap();
        assert_eq!(set.to_sorted_u32(keys.len()).unwrap(), keys);
        if !keys.is_empty() {
            assert_eq!(
                set.to_sorted_u32(keys.len() - 1),
                Err(sultanset::Error::OutputLimit)
            );
        }
        // Avoid printing two whole indexes on failure.
        assert!(
            format!("{prepared:?}") == expected,
            "{name}: {layout:?} with {} keys converts to a different index",
            keys.len()
        );
    }
}

fn deposit(code: u32, mask: u32) -> u32 {
    let places = (0..32).filter(|i| mask >> i & 1 == 1);
    places
        .enumerate()
        .fold(0, |key, (j, i)| key | (code >> j & 1) << i)
}

/// `bits` adjacent, scattered or two-run varying bits.
fn mask(rng: &mut Rng, bits: u32, shape: u32) -> u32 {
    let run = ((1u64 << bits) - 1) as u32;
    match shape {
        0 => run << rng.below(33 - bits),
        1 => {
            let mut mask = 0u32;
            while mask.count_ones() < bits {
                mask |= 1 << rng.below(32);
            }
            mask
        }
        _ => {
            let low = ((1u64 << (bits / 2)) - 1) as u32;
            low | (run & !low) << rng.below(33 - bits)
        }
    }
}

#[test]
fn random_masks_and_exceptions_convert_exactly() {
    let mut rng = Rng(0x5e7_c0de);
    let mut reached = [0; 6];
    for round in 0..360 {
        let bits = 1 + round % 24;
        let mask = mask(&mut rng, bits, round / 24 % 3);
        let template = rng.next() & !mask;
        let space = 1u32 << bits;
        let draws = [40, 700, 5000][rng.below(3) as usize];
        let mut keys: BTreeSet<u32> = if space <= 2 * draws {
            // Every position, or a random part of them.
            let skip = rng.below(5);
            let codes = (0..space).filter(|_| skip == 0 || rng.below(skip + 1) != 0);
            codes.map(|c| template | deposit(c, mask)).collect()
        } else {
            (0..draws)
                .map(|_| template | deposit(rng.below(space), mask))
                .collect()
        };
        let core = keys.len() as u32;
        let extra = [0, 1, 3, core / 50, core / 5][rng.below(5) as usize];
        for i in 0..extra {
            let key = keys.iter().nth(rng.below(core) as usize).copied();
            keys.insert(match i % 3 {
                0 => rng.next(),
                // Flip one bit of a member to land close to the core.
                _ => key.unwrap_or(0) ^ 1 << rng.below(32),
            });
        }
        check(&format!("round {round}"), &keys, &mut reached);
    }
    println!("random layouts, in LAYOUTS order: {reached:?}");
    assert!(reached.iter().all(|&n| n >= 20), "{reached:?}");
}

#[test]
fn exceptions_at_the_ends_and_inside_the_core_convert_exactly() {
    let mut reached = [0; 6];
    for (stride, start) in [(1, 1 << 20), (2, 1 << 20), (16, 0x7f00_0000)] {
        let core = (0..6000).map(|i| start + i * stride);
        let high = start + 6000 * stride;
        let inside = |i: u32| start + i * 500 * stride + stride / 2;
        let additions: [Vec<u32>; 6] = [
            vec![],
            vec![0],
            vec![u32::MAX],
            vec![0, 1, u32::MAX - 1, u32::MAX],
            (0..12).map(inside).collect(),
            (0..12).map(inside).chain([0, high + 1, u32::MAX]).collect(),
        ];
        for (i, extra) in additions.into_iter().enumerate() {
            let keys = core.clone().chain(extra).collect();
            check(&format!("stride {stride}, case {i}"), &keys, &mut reached);
        }
    }
    assert!(reached.iter().all(|&n| n > 0), "{reached:?}");
}

#[test]
fn small_and_boundary_sets_convert_exactly() {
    let mut reached = [0; 6];
    let mut cases = vec![vec![], vec![0], vec![u32::MAX], vec![0, u32::MAX]];
    // Bitmaps shorter than a word, one word and just past one word.
    for n in [2, 3, 8, 31, 32, 33, 63, 64, 65, 128, 129, 65_535, 65_536] {
        cases.push((0..n).collect());
        cases.push((0..n).map(|i| u32::MAX - i).collect());
        cases.push((0..n).map(|i| 0x00ff_ff00 + i).collect());
        cases.push((0..n).map(|i| i << 16 | 0x8001).collect());
    }
    for keys in cases {
        let name = format!("{} keys from {:?}", keys.len(), keys.first());
        check(&name, &keys.into_iter().collect(), &mut reached);
    }
}
