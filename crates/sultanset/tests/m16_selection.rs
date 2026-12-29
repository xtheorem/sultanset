//! Selecting a mask by which keys each rare bit loses. Inputs repeat the
//! constructions of the matched-log record. Expected prices come from
//! enumerating masks over plain integers, without the library.
use std::collections::BTreeSet;
use sultanset::{
    Domain, Error, Rule, Set,
    adaptive::{AdaptiveSet, Decision, Layout, Options, Search, Selection},
};

const STRIDE: usize = 128;
const ROWS: usize = 4096;
/// Bytes of one gather step, 64 on common targets.
const STEP: usize = size_of::<[u64; 7]>() + align_of::<u64>();
type Key = [u8; STRIDE];

fn put(key: &mut Key, bit: usize) {
    key[STRIDE - 1 - bit / 8] ^= 1 << (bit % 8);
}

/// All combinations of twelve flags at bits 0, 80, ..., 880, in label order.
fn flags(i: usize) -> Key {
    let mut key = [0; STRIDE];
    (0..12)
        .filter(|j| i >> j & 1 == 1)
        .for_each(|j| put(&mut key, 80 * j));
    key
}

/// Mark each row with six rare switches, one bit of `marks(i)` each.
fn log(positions: &[usize; 6], marks: impl Fn(usize) -> u8) -> (Vec<Key>, Vec<u8>) {
    let marks: Vec<u8> = (0..ROWS).map(marks).collect();
    let keys = (0..ROWS).map(|i| {
        let mut key = flags(i);
        for (j, &bit) in positions.iter().enumerate() {
            if marks[i] >> j & 1 == 1 {
                put(&mut key, bit);
            }
        }
        key
    });
    (keys.collect(), marks)
}

/// List and bitmap bytes for each of the 64 ways to fix switches at zero,
/// with the twelve flags free. The switches must share words with a flag.
fn prices(marks: &[u8]) -> Vec<[usize; 2]> {
    let price = |fixed: u8| {
        let lost = marks.iter().filter(|&&m| m & fixed != 0).count();
        let free = 12 + (6 - fixed.count_ones() as usize);
        let shared = STRIDE + 12 * STEP + lost * STRIDE;
        [
            shared + (ROWS - lost) * free.div_ceil(8),
            shared + (1 << free) / 8,
        ]
    };
    (0..64).map(price).collect()
}

fn minimum(marks: &[u8]) -> usize {
    prices(marks).into_iter().flatten().min().unwrap()
}

fn sorted(keys: &[Key]) -> Vec<u8> {
    let mut keys = keys.to_vec();
    keys.sort_unstable();
    keys.concat()
}

fn import(raw: &[u8], options: Options) -> (AdaptiveSet, Selection) {
    let d = Domain::new(8 * STRIDE).unwrap();
    AdaptiveSet::try_import(d, raw.to_vec(), options).unwrap()
}

/// Every query against the sorted keys.
fn exact(set: &AdaptiveSet, raw: &[u8]) {
    let keys: Vec<&[u8]> = raw.as_chunks::<STRIDE>().0.iter().map(|k| &k[..]).collect();
    let n = keys.len();
    assert_eq!(set.to_sorted_bytes(n).unwrap(), raw);
    let odd = Set::rule(set.domain(), Rule::OddParity).unwrap();
    let ones = |k: &&[u8]| k.iter().map(|b| b.count_ones()).sum::<u32>() % 2;
    let expected = keys.iter().map(ones).sum::<u32>();
    assert_eq!(
        set.intersection_count(&odd).unwrap(),
        u64::from(expected).into()
    );
    for i in (0..n).step_by(61).chain(0..24).chain([n - 1]) {
        assert!(set.contains_bytes(keys[i]).unwrap());
        assert_eq!(set.select(i as u64).as_deref(), Some(keys[i]));
        for bit in [0, 1, 6, 63, 64, 700, 1023] {
            let mut near = keys[i].to_vec();
            near[STRIDE - 1 - bit / 8] ^= 1 << (bit % 8);
            let member = keys.binary_search(&near.as_slice()).is_ok();
            assert_eq!(set.contains_bytes(&near).unwrap(), member);
        }
    }
}

/// Automatic and forced offers agree, and budgets still bind exactly.
fn accounted(raw: &[u8], report: &Selection) {
    let d = report.domain;
    let least = report.offers().iter().filter_map(|c| c.bytes).min();
    assert_eq!(Some(report.retained_bytes), least);
    assert_eq!(report.peak_bytes, raw.len() + report.retained_bytes);
    assert_eq!(report.gap_bytes(), Some(0));
    for c in report.offers() {
        let Some(bytes) = c.bytes.filter(|_| c.layout != Layout::Packed) else {
            continue;
        };
        let forced = |max_bytes| {
            let force = Some(c.layout);
            let options = Options {
                force,
                max_bytes,
                ..Options::default()
            };
            AdaptiveSet::try_import(d, raw.to_vec(), options)
        };
        let (set, own) = forced(raw.len() + bytes).unwrap();
        assert_eq!((set.layout(), set.retained_bytes()), (c.layout, bytes));
        assert_eq!(own.peak_bytes, raw.len() + bytes);
        assert_eq!(set.to_sorted_bytes(report.members).unwrap(), raw);
        let refusal = forced(raw.len() + bytes - 1).unwrap_err();
        assert_eq!(refusal.error, Error::Capacity);
        assert_eq!(refusal.decision, Some(Decision::PeakLimit));
        assert_eq!(refusal.input, raw);
    }
}

fn partitions() -> Vec<[usize; 6]> {
    let mut out = vec![vec![0]];
    for _ in 1..6 {
        out = out
            .into_iter()
            .flat_map(|p: Vec<usize>| {
                let groups = p.iter().max().unwrap() + 2;
                (0..groups).map(move |g| [p.as_slice(), &[g]].concat())
            })
            .collect();
    }
    out.into_iter().map(|p| p.try_into().unwrap()).collect()
}

/// The earlier selector reached 12 of these 203 minima and missed by up to
/// 5,120 bytes on 64-bit targets.
#[test]
fn all_partitions_of_six_switches_reach_the_minimum() {
    let cases = partitions();
    assert_eq!(cases.len(), 203);
    for (index, groups) in cases.iter().enumerate() {
        let (keys, marks) = log(&[1, 2, 3, 4, 5, 6], |i| {
            (0..6).map(|j| u8::from(groups[j] == i / 24) << j).sum()
        });
        let raw = sorted(&keys);
        let (set, report) = import(&raw, Options::default());
        assert_eq!(set.retained_bytes(), minimum(&marks), "{groups:?}");
        if index % 20 == 0 {
            exact(&set, &raw);
            accounted(&raw, &report);
        }
    }
}

#[test]
fn equal_pair_counts_get_their_own_masks() {
    for (flip, expected) in [(0, 3712), (1, 4224)] {
        let (keys, marks) = log(&[1, 2, 3, 4, 5, 6], |i| {
            let label = i.min(ROWS - 1 - i);
            if label < 12 {
                [0, 3, 5, 6][label / 3] ^ flip
            } else {
                0
            }
        });
        let raw = sorted(&keys);
        let (set, report) = import(&raw, Options::default());
        assert_eq!(set.retained_bytes(), minimum(&marks));
        if STEP == 64 {
            assert_eq!(set.retained_bytes(), expected);
        }
        exact(&set, &raw);
        accounted(&raw, &report);
    }
}

/// Supports of unequal size that nest and overlap, on switches scattered
/// over the key and usually on for half of the trials. With one mask shared
/// by both layouts, protecting the list offer missed 8 of these minima.
#[test]
fn overlapping_switches_reach_the_minimum() {
    let mut distinct = 0;
    let mut state = 0x16u64;
    let mut below = |n: usize| {
        state = state.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
        (state >> 33) as usize % n
    };
    let positions = [3, 90, 170, 410, 655, 890];
    for trial in 0..40 {
        let spans: [_; 6] = std::array::from_fn(|_| {
            let start = below(96);
            start..start + 8 + below(40)
        });
        let (mut keys, marks) = log(&positions, |i| {
            (0..6).map(|j| u8::from(spans[j].contains(&i)) << j).sum()
        });
        if trial % 2 == 1 {
            // Complementing a column changes the template, not the price.
            for key in &mut keys {
                positions.iter().for_each(|&bit| put(key, bit));
            }
        }
        let raw = sorted(&keys);
        let (set, report) = import(&raw, Options::default());
        assert_eq!(set.retained_bytes(), minimum(&marks), "{spans:?}");
        // Each offer is a real mask with the exceptions it reports.
        let offers = &report.offers()[4..];
        for (layout, c) in offers.iter().enumerate() {
            let real = prices(&marks).iter().any(|p| Some(p[layout]) == c.bytes);
            assert!(real, "{spans:?}");
        }
        distinct += usize::from(offers[0].exceptions != offers[1].exceptions);
        exact(&set, &raw);
        if trial % 8 == 0 {
            accounted(&raw, &report);
        }
    }
    assert!(distinct > 0);
}

/// Narrower searches never see the new mask, and budgets never relax.
#[test]
fn search_levels_and_tight_budgets_still_apply() {
    let (keys, _) = log(&[1, 2, 3, 4, 5, 6], |i| match i / 24 {
        0 => 0b001111,
        1 => 0b010000,
        2 => 0b100000,
        _ => 0,
    });
    let raw = sorted(&keys);
    let (_, full) = import(&raw, Options::default());
    assert_eq!(full.layout, Layout::DenseExceptions);
    for search in [Search::Packed, Search::Span, Search::Masks] {
        let options = Options {
            search,
            ..Options::default()
        };
        let (set, report) = import(&raw, options);
        for c in &report.offers()[4..] {
            assert_eq!((c.decision, c.bytes), (Decision::SearchLimit, None));
        }
        assert!(set.retained_bytes() > full.retained_bytes);
    }
    for (max_bytes, layout) in [
        (full.peak_bytes, full.layout),
        (full.peak_bytes - 1, Layout::Packed),
        (raw.len(), Layout::Packed),
    ] {
        let options = Options {
            max_bytes,
            ..Options::default()
        };
        let (set, report) = import(&raw, options);
        assert_eq!(set.layout(), layout);
        assert!(report.peak_bytes <= max_bytes);
    }
}

/// Unrelated keys give no rare bits, and unrelated flips give too many
/// patterns to separate. Both keep an exact import.
#[test]
fn unrelated_keys_and_flips_stay_exact() {
    let mut state = 1u64;
    let mut next = || {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = (state ^ (state >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    };
    let random: BTreeSet<Key> = (0..600)
        .map(|_| std::array::from_fn(|_| next() as u8))
        .collect();
    let raw = sorted(&random.into_iter().collect::<Vec<_>>());
    let (set, report) = import(&raw, Options::default());
    assert_eq!(set.layout(), Layout::Packed);
    assert_eq!(report.offers()[4].decision, Decision::NoProposal);
    exact(&set, &raw);

    // One in eight rows has two random flips above the flags.
    let (mut keys, _) = log(&[1, 2, 3, 4, 5, 6], |_| 0);
    for key in keys.iter_mut().step_by(8) {
        for _ in 0..2 {
            put(key, 890 + next() as usize % 130);
        }
    }
    let raw = sorted(&keys);
    let (set, report) = import(&raw, Options::default());
    exact(&set, &raw);
    accounted(&raw, &report);
}
