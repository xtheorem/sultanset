//! Rules whose required rows form repeating low-bit patterns, against
//! finite inventories in every layout. The oracles filter plain integers or
//! hash sets and share no code with the compiler, cursors or key codec.
use std::collections::{BTreeSet, HashSet};
use sultanset::{
    AdaptiveSet, Error as SetError, Rule, Set,
    adaptive::{Layout, Options, Search},
    coverage::{Case, Error, Field, Requirement, Schema},
};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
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

/// Every kind of finite inventory that accepts these sorted keys.
fn stocks(s: &Schema, keys: &[Vec<u8>]) -> (Vec<AdaptiveSet>, Set) {
    let sorted = s.domain().sorted_keys(keys).unwrap();
    let mut out = vec![AdaptiveSet::from_keys(s.domain(), keys).unwrap()];
    for layout in LAYOUTS {
        let mut options = Options::default()
            .with_max_bytes(1 << 24)
            .with_layout(layout);
        if layout == Layout::Regional {
            options.search = Search::Regions;
        }
        if let Ok((set, _)) = AdaptiveSet::try_import(s.domain(), sorted.clone(), options) {
            assert_eq!(set.layout(), layout);
            out.push(set);
        }
    }
    (out, Set::packed(s.domain(), keys).unwrap())
}

/// Compare every query with the expected gaps. `held` counts the inventory.
fn check(need: &Requirement, stocks: &(Vec<AdaptiveSet>, Set), held: usize, gaps: &[Vec<u8>]) {
    let required = need.cardinality().try_usize().unwrap();
    let covered = required - gaps.len();
    macro_rules! one {
        ($stock:expr) => {{
            let report = need.coverage($stock).unwrap();
            assert_eq!(report.covered, (covered as u64).into());
            assert_eq!(report.missing, (gaps.len() as u64).into());
            assert_eq!(report.extra, ((held - covered) as u64).into());
            for limit in [1, 2, 17, gaps.len(), usize::MAX] {
                let want = &gaps[..limit.min(gaps.len())];
                assert_eq!(need.first_missing($stock, limit).unwrap(), want);
            }
            assert_eq!(need.missing($stock, gaps.len()).unwrap(), gaps);
            if let Some(short) = gaps.len().checked_sub(1) {
                let refused = need.missing($stock, short).unwrap_err();
                assert_eq!(refused, Error::Set(SetError::OutputLimit));
            }
        }};
    }
    stocks.0.iter().for_each(|s| one!(s));
    one!(&stocks.1);
}

fn cut(key: u128, bytes: usize) -> Vec<u8> {
    key.to_be_bytes()[16 - bytes..].to_vec()
}

/// Random rules over the low 13 bits of keys of several widths. The bits
/// above them are pinned, which moves the varying fields across the 64-bit
/// boundary and across byte boundaries.
fn random_patterns(seed: u64, rounds: usize) {
    let mut r = Rng(seed);
    let mut seen = HashSet::new();
    for round in 0..rounds {
        // Widths of the fields, most significant first, sum to 13.
        let widths = [
            [6, 4, 2, 1],
            [2, 5, 3, 3],
            [5, 1, 6, 1],
            [1, 3, 7, 2],
            [4, 2, 1, 6],
        ][round % 5];
        let (pad, top) = [(0, 0), (3, 5), (51, 9), (57, 3), (100, 1 << 99 | 7)][round / 5 % 5];
        let mut fields = vec![];
        if pad > 0 {
            fields.push(Field::uint("top", pad));
        }
        fields.extend((0..4).map(|i| Field::uint(format!("f{i}"), widths[i])));
        let s = Schema::new(fields).unwrap();
        let bytes = (pad + 13).div_ceil(8);
        let split = |low: u64| {
            let mut shift = 13;
            widths.map(|w| {
                shift -= w;
                low >> shift & ((1 << w) - 1)
            })
        };
        // Each case lists the accepted values of every field.
        let mut tables = |n: u64| -> Vec<[Vec<u64>; 4]> {
            (0..n)
                .map(|_| {
                    widths.map(|w| {
                        let (all, keep) = (1u64 << w, r.below(4));
                        let start = r.below(all);
                        (0..all)
                            .filter(|&v| match keep {
                                0 => true,
                                1 => v == start,
                                2 => v >= start / 2 && v <= start,
                                _ => r.below(3) != 0,
                            })
                            .collect()
                    })
                })
                .collect()
        };
        let (yes, no) = (tables(1 + round as u64 % 3), tables(round as u64 % 2));
        let case = |t: &[Vec<u64>; 4]| {
            let mut case = Case::new();
            if pad > 0 {
                case = case.uint("top", top);
            }
            for (i, values) in t.iter().enumerate() {
                case = case.uints(format!("f{i}"), values.iter().map(|&v| v as u128));
            }
            case
        };
        let need = s
            .require_except(yes.iter().map(case), no.iter().map(case))
            .unwrap();
        let hit = |t: &[Vec<u64>; 4], row: &[u64; 4]| (0..4).all(|i| t[i].contains(&row[i]));
        let want: BTreeSet<u64> = (0..1 << 13)
            .filter(|&low| {
                let row = split(low);
                yes.iter().any(|t| hit(t, &row)) && !no.iter().any(|t| hit(t, &row))
            })
            .collect();
        assert_eq!(need.cardinality(), &(want.len() as u64).into());
        let late = r.below(want.len() as u64 + 1) as usize;
        let mut have: BTreeSet<u64> = match round % 4 {
            0 => want.iter().copied().take(late).collect(),
            1 => want.iter().copied().filter(|_| r.below(50) != 0).collect(),
            2 => want.iter().copied().skip(1).collect(),
            _ => (0..1 << 13).filter(|_| r.below(3) == 0).collect(),
        };
        // Stretches of unrelated members, longer and shorter than a skip.
        for _ in 0..r.below(6) {
            let (a, n) = (r.below(1 << 13), r.below(60));
            have.extend((a..(a + n).min(1 << 13)).filter(|k| !want.contains(k)));
        }
        let full = |low: u64| cut(top << 13 | u128::from(low), bytes);
        let mut keys: Vec<Vec<u8>> = have.iter().map(|&k| full(k)).collect();
        // Members under other prefixes surround the rule.
        if pad > 0 {
            let others = (0..40).map(|_| {
                let other = top ^ (1 << r.below(pad as u64));
                cut(other << 13 | u128::from(r.below(1 << 13)), bytes)
            });
            keys.extend(others.collect::<BTreeSet<_>>());
            keys.sort();
        }
        let gaps: Vec<_> = want.difference(&have).map(|&k| full(k)).collect();
        let stocks = stocks(&s, &keys);
        seen.extend(stocks.0.iter().map(|s| format!("{:?}", s.layout())));
        check(&need, &stocks, keys.len(), &gaps);
    }
    assert_eq!(seen.len(), LAYOUTS.len(), "{seen:?}");
}

#[test]
fn patterns_match_the_oracle_in_every_layout() {
    random_patterns(0x5eed_0027, 100);
}

#[test]
fn more_patterns_match_the_oracle_in_every_layout() {
    random_patterns(0x5eed_1027, 100);
}

#[test]
fn a_pattern_carries_past_the_low_64_bits() {
    // 70 + 2 bits. Required rows straddle key 2^64.
    let s = Schema::new([Field::uint("n", 70), Field::uint("t", 2)]).unwrap();
    let edge = 1u128 << 62;
    let case = Case::new()
        .range("n", edge - 300..edge + 300)
        .uints("t", [1, 3]);
    let need = s.require([case]).unwrap();
    let rows: Vec<u128> = (edge - 300..edge + 300)
        .flat_map(|n| [n << 2 | 1, n << 2 | 3])
        .collect();
    for skip in [1usize, 7, 599, 600, 601, 1199, 5000] {
        let ran = |i: usize| i % skip != skip - 1;
        let mut log: Vec<u128> = (0..1200).filter(|&i| ran(i)).map(|i| rows[i]).collect();
        log.extend((edge - 90..edge + 90).map(|n| n << 2));
        log.sort();
        let keys: Vec<_> = log.iter().map(|&k| cut(k, 9)).collect();
        let gaps: Vec<_> = (0..1200)
            .filter(|&i| !ran(i))
            .map(|i| cut(rows[i], 9))
            .collect();
        check(&need, &stocks(&s, &keys), keys.len(), &gaps);
    }
}

#[test]
fn a_length_can_end_inside_a_pattern() {
    let base = Schema::new([Field::uint("n", 20), Field::uint("t", 4)]).unwrap();
    let case = Case::new().range("n", 0..1000).uints("t", [1, 2, 7, 15]);
    for length in [0u64, 1, 2, 3, 8, 15, 16, 17, 40, 4000, 15_999, 16_000] {
        let s = base.with_len(length).unwrap();
        let need = s.require([case.clone()]).unwrap();
        let want: Vec<u64> = (0..length)
            .filter(|k| [1, 2, 7, 15].contains(&(k & 15)) && k >> 4 < 1000)
            .collect();
        let have: Vec<u64> = (0..length).filter(|k| k % 11 != 7 && k % 3 != 1).collect();
        let gap = |k: &&u64| **k % 11 == 7 || **k % 3 == 1;
        let bytes = |k: &u64| cut(u128::from(*k), 3);
        let gaps: Vec<_> = want.iter().filter(gap).map(bytes).collect();
        let keys: Vec<_> = have.iter().map(bytes).collect();
        check(&need, &stocks(&s, &keys), keys.len(), &gaps);
    }
}

#[test]
fn huge_rules_are_not_walked() {
    // One pattern of 2^100 rows and one run of 2^101 rows. The work must depend
    // on the inventory and the limit alone.
    let s = Schema::new([Field::uint("p", 8), Field::uint("n", 100), Field::flag("f")]).unwrap();
    let last = (1u128 << 100) - 1;
    let need = s
        .require([
            Case::new().uint("p", 1).flag("f", true),
            Case::new().uint("p", 200),
        ])
        .unwrap();
    let key = |p: u128, n: u128, f: u128| cut(p << 101 | n << 1 | f, 14);
    let mut keys: Vec<_> = (0..5000).map(|n| key(1, n, 1)).collect();
    keys.extend([key(1, last, 1), key(200, 0, 0), key(200, last, 1)]);
    let (adaptive, packed) = stocks(&s, &keys);
    for stock in &adaptive {
        let gaps = need.first_missing(stock, 3).unwrap();
        assert_eq!(gaps, [5000, 5001, 5002].map(|n| key(1, n, 1)));
        let report = need.coverage(stock).unwrap();
        assert_eq!((report.covered, report.extra), (5003.into(), 0.into()));
        assert_eq!(
            need.missing(stock, usize::MAX),
            Err(Error::Set(SetError::OutputLimit))
        );
    }
    assert_eq!(need.first_missing(&packed, 1).unwrap(), [key(1, 5000, 1)]);

    // A rule-shaped inventory keeps its limit on ranges, joined or not.
    let odd = Set::rule(s.domain(), Rule::Bit(108)).unwrap();
    let refused = need.first_missing(&odd, 1).unwrap_err();
    assert_eq!(refused, Error::TooManyRanges);
}

#[test]
fn runs_and_patterns_alternate() {
    // Whole seeds of 4,096 rows, then seeds with one row in three, so a merge
    // has to hand over to range counts and resume.
    let s = Schema::new([
        Field::uint("seed", 20),
        Field::uint("a", 10),
        Field::uint("b", 2),
    ])
    .unwrap();
    let whole: Vec<u128> = (0..24).step_by(3).collect();
    let need = s
        .require([
            Case::new().uints("seed", whole.iter().copied()),
            Case::new().range("seed", 0..24).uint("b", 2),
        ])
        .unwrap();
    let rows: Vec<u64> = (0..24u64 << 12)
        .filter(|k| (k >> 12) % 3 == 0 || k & 3 == 2)
        .collect();
    for (gap, extra) in [(1_000_003u64, 0), (4099, 0), (97, 1), (3, 5)] {
        let ran = |k: &u64| k % gap != gap / 2;
        let mut log: Vec<u64> = rows.iter().copied().filter(ran).collect();
        log.extend((0..24u64 << 12).filter(|k| extra > 0 && k >> 12 & 1 == 1 && k & 3 < 2));
        log.sort();
        log.dedup();
        let bytes = |k: &u64| cut(u128::from(*k), 4);
        let gaps: Vec<_> = rows
            .iter()
            .filter(|k| log.binary_search(k).is_err())
            .map(bytes)
            .collect();
        let keys: Vec<_> = log.iter().map(bytes).collect();
        check(&need, &stocks(&s, &keys), keys.len(), &gaps);
    }
}
