//! Rules that pin or list a low field, so most required ranges are a few
//! keys. Answers are computed row by row from plain integers. The oracles
//! share no code with the rule compiler, the range walker or the key codec.
use std::collections::BTreeSet;
use sultanset::{
    AdaptiveSet, Count, Error as SetError, Rule, Set,
    adaptive::{Layout, Options},
    coverage::{Case, Error, Field, Schema},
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

/// Field widths, most significant first, and the labels of a choice.
struct Shape {
    widths: [u32; 4],
    labels: u64,
}

/// 5 + 2 + 4 + 1 bits. Runs never leave the low byte.
const LOW: Shape = Shape {
    widths: [5, 2, 4, 1],
    labels: 3,
};
/// 3 + 2 + 9 + 2 bits. Runs of `lo` and `f` cross the byte boundary, and
/// the largest row is the largest key.
const CARRY: Shape = Shape {
    widths: [3, 2, 9, 2],
    labels: 4,
};

impl Shape {
    fn schema(&self) -> Schema {
        let [hi, _, lo, f] = self.widths;
        Schema::new([
            Field::uint("hi", hi as usize),
            Field::choice("c", (0..self.labels).map(|i| i.to_string())),
            Field::uint("lo", lo as usize),
            Field::uint("f", f as usize),
        ])
        .unwrap()
    }

    fn bits(&self) -> u32 {
        self.widths.iter().sum()
    }

    fn row(&self, key: u64) -> [u64; 4] {
        let mut shift = self.bits();
        self.widths.map(|w| {
            shift -= w;
            key >> shift & ((1 << w) - 1)
        })
    }
}

type Test = Box<dyn Fn(&[u64; 4]) -> bool>;

/// A random case that usually constrains the last two fields, and the same
/// condition as a plain closure.
fn random_case(r: &mut Rng, shape: &Shape) -> (Case, Test) {
    let [hi, _, lo, f] = shape.widths.map(|w| 1u64 << w);
    let mut case = Case::new();
    let mut tests: Vec<Test> = Vec::new();
    if r.below(5) != 0 {
        let want = r.below(f);
        case = case.uint("f", want as u128);
        tests.push(Box::new(move |t| t[3] == want));
    }
    match r.below(5) {
        0 => {}
        1 => {
            let want = [r.below(lo), r.below(lo), lo - 1, 0];
            let want = want[..1 + r.below(4) as usize].to_vec();
            case = case.uints("lo", want.iter().map(|&v| v as u128));
            tests.push(Box::new(move |t| want.contains(&t[2])));
        }
        2 => {
            // A short run, often across the byte boundary of the wider shape.
            let a = if r.below(2) == 0 {
                r.below(lo)
            } else {
                (lo / 2).saturating_sub(r.below(6))
            };
            let b = (a + r.below(10)).min(lo);
            case = case.range("lo", a as u128..b as u128);
            tests.push(Box::new(move |t| a <= t[2] && t[2] < b));
        }
        3 => {
            let a = r.below(lo);
            case = case.range("lo", a as u128..);
            tests.push(Box::new(move |t| t[2] >= a));
        }
        _ => {
            let step = 2 + r.below(5);
            case = case.uints("lo", (0..lo).step_by(step as usize).map(u128::from));
            tests.push(Box::new(move |t| t[2] % step == 0));
        }
    }
    if r.below(3) == 0 {
        let (a, b) = (r.below(hi), r.below(hi + 1));
        case = case.range("hi", a as u128..b as u128);
        tests.push(Box::new(move |t| a <= t[0] && t[0] < b));
    }
    if r.below(3) == 0 {
        let mask = r.below(1 << shape.labels);
        let picked = (0..shape.labels).filter(|i| mask >> i & 1 == 1);
        case = case.choices("c", picked.map(|i| i.to_string()));
        tests.push(Box::new(move |t| mask >> t[1] & 1 == 1));
    }
    (case, Box::new(move |t| tests.iter().all(|f| f(t))))
}

fn bytes(keys: &BTreeSet<u64>) -> Vec<[u8; 2]> {
    keys.iter().map(|&k| (k as u16).to_be_bytes()).collect()
}

fn matches_the_oracle(shape: &Shape, seed: u64, rounds: usize) {
    let mut r = Rng(seed);
    let base = shape.schema();
    let (mut late, mut clipped, mut single) = (0, 0, 0);
    for round in 0..rounds {
        let full = 1 << shape.bits();
        let length = [
            full,
            full,
            r.below(full + 1),
            1,
            0,
            full * 5 / 8 + r.below(9),
        ][round % 6];
        let s = base.with_len(length).unwrap();
        clipped += usize::from(length < full);
        let pick = |r: &mut Rng, n| (0..n).map(|_| random_case(r, shape)).collect::<Vec<_>>();
        let n = 1 + r.below(3);
        let yes = pick(&mut r, n);
        let n = r.below(2);
        let no = pick(&mut r, n);
        let want: BTreeSet<u64> = (0..length)
            .filter(|&key| {
                let row = shape.row(key);
                row[1] < shape.labels
                    && yes.iter().any(|c| (c.1)(&row))
                    && !no.iter().any(|c| (c.1)(&row))
            })
            .collect();
        let alone = |k: &u64| !want.contains(&(k + 1)) && !want.contains(&k.wrapping_sub(1));
        single += usize::from(want.iter().any(alone));
        let need = s
            .require_except(yes.into_iter().map(|c| c.0), no.into_iter().map(|c| c.0))
            .unwrap();
        assert_eq!(need.cardinality(), &(want.len() as u64).into());

        // The log that hurt M13 holds a long covered prefix of the rule.
        let cut = r.below(want.len() as u64 + 1) as usize;
        let have: BTreeSet<u64> = match round % 5 {
            0 => BTreeSet::new(),
            1 => want.iter().copied().take(cut).collect(),
            2 => want.iter().copied().filter(|_| r.below(16) != 0).collect(),
            3 => (0..length).filter(|_| r.below(20) != 0).collect(),
            _ => (0..length)
                .filter(|k| r.below(if want.contains(k) { 3 } else { 20 }) == 0)
                .collect(),
        };
        let gaps: BTreeSet<u64> = want.difference(&have).copied().collect();
        late += usize::from(gaps.first().is_some_and(|g| want.first() != Some(g)));
        let common = (want.len() - gaps.len()) as u64;
        let limit = 1 + r.below(40) as usize;
        let all = bytes(&gaps);
        let first = &all[..limit.min(all.len())];

        let keys = bytes(&have);
        let adaptive = AdaptiveSet::from_keys(s.domain(), &keys).unwrap();
        let packed = Set::packed(s.domain(), &keys).unwrap();
        // The same members as an edited complement, which has no member list.
        let absent: BTreeSet<u64> = (0..length).filter(|k| !have.contains(k)).collect();
        let symbolic = Set::packed(s.domain(), &bytes(&absent))
            .unwrap()
            .complement();
        macro_rules! check {
            ($stock:expr) => {{
                let report = need.coverage($stock).unwrap();
                assert_eq!(report.required, (want.len() as u64).into());
                assert_eq!(report.covered, common.into());
                assert_eq!(report.missing, (gaps.len() as u64).into());
                assert_eq!(report.extra, (have.len() as u64 - common).into());
                assert_eq!(need.first_missing($stock, 0).unwrap(), [[0u8; 2]; 0]);
                assert_eq!(need.first_missing($stock, limit).unwrap(), first);
                assert_eq!(need.first_missing($stock, usize::MAX).unwrap(), all);
                assert_eq!(need.missing($stock, gaps.len()).unwrap(), all);
                if let Some(short) = gaps.len().checked_sub(1) {
                    let refused = need.missing($stock, short).unwrap_err();
                    assert_eq!(refused, Error::Set(SetError::OutputLimit));
                }
            }};
        }
        check!(&adaptive);
        check!(&packed);
        check!(&symbolic);
        if round % 8 == 0 {
            let sorted = s.domain().sorted_keys(&keys).unwrap();
            for layout in [
                Layout::Packed,
                Layout::Projected,
                Layout::MaskedList,
                Layout::Dense,
                Layout::MaskedExceptions,
            ] {
                let options = Options::default()
                    .with_max_bytes(1 << 20)
                    .with_layout(layout);
                if let Ok((set, _)) = AdaptiveSet::try_import(s.domain(), sorted.clone(), options) {
                    check!(&set);
                }
            }
        }
    }
    // The generator must reach the cases this file is about.
    let floor = rounds / 4;
    assert!(
        late > floor && clipped > floor && single > floor,
        "{late} {clipped} {single}"
    );
}

#[test]
fn pinned_low_fields_match_the_oracle() {
    matches_the_oracle(&LOW, 0x5eed_0016, 120);
}

#[test]
fn runs_across_a_byte_boundary_match_the_oracle() {
    matches_the_oracle(&CARRY, 0x5eed_1016, 120);
}

/// Bits written most significant first, as the schema defines a key.
fn pack(fields: &[(u128, usize)]) -> Vec<u8> {
    let width: usize = fields.iter().map(|f| f.1).sum();
    let mut key = vec![0u8; width.div_ceil(8)];
    let mut at = key.len() * 8 - width;
    for &(value, bits) in fields {
        for i in (0..bits).rev() {
            key[at / 8] |= ((value >> i & 1) as u8) << (7 - at % 8);
            at += 1;
        }
    }
    key
}

#[test]
fn wide_fields_step_without_overflow() {
    // 3 + 128 + 5 + 1 = 137 bits. The wide field sits across 17 bytes.
    let s = Schema::new([
        Field::uint("p", 3),
        Field::uint("x", 128),
        Field::uint("y", 5),
        Field::flag("f"),
    ])
    .unwrap();
    let xs = [0, 1, u128::MAX / 3, u128::MAX - 1, u128::MAX];
    let case = Case::new().uints("x", xs).range("y", 29..).flag("f", true);
    let need = s.require([case.clone().uints("p", [2, 7])]).unwrap();
    let mut want = Vec::new();
    for p in [2, 7] {
        for x in xs {
            for y in 29..32 {
                want.push(pack(&[(p, 3), (x, 128), (y, 5), (1, 1)]));
            }
        }
    }
    assert!(want.is_sorted());
    assert_eq!(need.cardinality(), &30.into());
    let empty = Set::from_u64(s.domain(), &[]).unwrap();
    assert_eq!(need.first_missing(&empty, usize::MAX).unwrap(), want);
    assert_eq!(need.missing(&empty, 30).unwrap(), want);
    assert_eq!(
        need.missing(&empty, 29),
        Err(Error::Set(SetError::OutputLimit))
    );

    // Neighbours that differ in one low bit are extra, not covered.
    let mut log: Vec<Vec<u8>> = want.iter().step_by(3).cloned().collect();
    log.extend(want.iter().map(|k| {
        let mut k = k.clone();
        *k.last_mut().unwrap() ^= 1;
        k
    }));
    let gaps: Vec<_> = want.iter().filter(|k| !log.contains(k)).cloned().collect();
    let adaptive = AdaptiveSet::from_keys(s.domain(), &log).unwrap();
    let report = need.coverage(&adaptive).unwrap();
    assert_eq!((report.covered, report.extra), (10.into(), 30.into()));
    assert_eq!(need.first_missing(&adaptive, 100).unwrap(), gaps);
    let packed = Set::packed(s.domain(), &log).unwrap();
    let report = need.coverage(&packed).unwrap();
    assert_eq!((report.covered, report.extra), (10.into(), 30.into()));
    assert_eq!(need.first_missing(&packed, 100).unwrap(), gaps);

    // The last row of the schema is the all-ones key. Nothing follows it.
    let top = case.clone().uint("p", 7).uint("x", u128::MAX);
    let last = s.require([top]).unwrap().first_missing(&empty, 9).unwrap();
    assert_eq!(last.len(), 3);
    assert_eq!(last[2], [vec![1], vec![0xff; 17]].concat());
    // A length that ends inside a run keeps the rows below it and stops.
    // Two whole prefixes of fifteen rows, one run of three and one row.
    let length = Count::from_be_bytes(s.domain(), &want[4]).unwrap();
    let clipped = s.with_len(length).unwrap();
    let need = clipped.require([case]).unwrap();
    let empty = Set::from_u64(clipped.domain(), &[]).unwrap();
    let rows = need.first_missing(&empty, usize::MAX).unwrap();
    assert_eq!(rows.len(), 15 + 15 + 3 + 1);
    assert_eq!(rows[30..], want[..4]);
    assert_eq!(need.cardinality(), &34.into());
}

#[test]
fn step_budget_and_refusals_are_unchanged() {
    // The last bit splits this rule into 2^63 single keys.
    let s = Schema::new([Field::uint("n", 63), Field::flag("odd")]).unwrap();
    let need = s.require([Case::new().flag("odd", true)]).unwrap();
    let parity = Set::rule(s.domain(), Rule::OddParity).unwrap();
    assert_eq!(need.coverage(&parity).unwrap_err(), Error::TooManyRanges);
    let got = need.first_missing(&parity, 4).unwrap();
    let odd_rows = (0u64..).map(|n| n << 1 | 1);
    let want: Vec<_> = odd_rows
        .filter(|k| k.count_ones() % 2 == 0)
        .take(4)
        .collect();
    assert_eq!(
        got,
        want.iter().map(|k| k.to_be_bytes()).collect::<Vec<_>>()
    );
    // A symbolic inventory that covers every row stops after a million ranges.
    let covered = Set::rule(s.domain(), Rule::Bit(63)).unwrap();
    assert_eq!(
        need.first_missing(&covered, 1).unwrap_err(),
        Error::TooManyRanges
    );
    assert_eq!(need.first_missing(&covered, 0).unwrap(), [[0u8; 8]; 0]);
    assert_eq!(need.missing(&covered, 1 << 20), Err(Error::TooManyRanges));

    // A finite one has no such limit. 1,200,000 covered rows precede the gap.
    let log: Vec<u64> = (0..1_200_000u64).map(|n| n << 1 | 1).collect();
    let prefix = AdaptiveSet::from_u64(s.domain(), log.iter().copied()).unwrap();
    let got = need.first_missing(&prefix, 2).unwrap();
    assert_eq!(
        got,
        [2_400_001u64.to_be_bytes(), 2_400_003u64.to_be_bytes()]
    );
    let report = need.coverage(&prefix).unwrap();
    assert_eq!((report.covered, report.extra), (1_200_000.into(), 0.into()));
    assert_eq!(
        need.missing(&prefix, usize::MAX),
        Err(Error::Set(SetError::OutputLimit))
    );

    // A declared length bounds the same rule, for either kind of inventory.
    for (length, rows) in [(0u64, 0usize), (1, 0), (2, 1), (9, 4), (10, 5), (11, 5)] {
        let clipped = s.with_len(length).unwrap();
        let need = clipped.require([Case::new().flag("odd", true)]).unwrap();
        let none = Set::from_u64(clipped.domain(), &[])
            .unwrap()
            .complement()
            .complement();
        let want: Vec<_> = (0..rows as u64)
            .map(|n| (n << 1 | 1).to_be_bytes())
            .collect();
        assert_eq!(need.first_missing(&none, usize::MAX).unwrap(), want);
        assert_eq!(need.coverage(&none).unwrap().missing, (rows as u64).into());
        let wrong = need.first_missing(&prefix, 1).unwrap_err();
        assert_eq!(wrong, Error::Set(SetError::WrongDomain));
    }
}

#[test]
fn long_runs_on_a_bitmap_match_a_generator() {
    // Runs of 100 keys cross a byte boundary. A bitmap of 2^21 bits makes
    // a rank dearer than probing them. The other layouts count each run.
    let s = Schema::new([Field::uint("seed", 52), Field::uint("retry", 12)]).unwrap();
    let case = Case::new().range("seed", 0..4096).range("retry", 200..300);
    let need = s.require([case]).unwrap();
    let rows = || (0..4096u64).flat_map(|n| (200..300).map(move |t| n << 12 | t));
    let ran = |k: &u64| {
        let (seed, at) = (k >> 12, (k & 0xfff) - 200);
        seed != 5 && at % 97 != 96 && !(seed % 3 == 2 && at >= 90) && !(seed == 9 && at == 0)
    };
    let mut log: Vec<u64> = rows().filter(ran).collect();
    log.extend((0..4096u64).map(|n| n << 12 | 50));
    let gaps: Vec<_> = rows().filter(|k| !ran(k)).map(u64::to_be_bytes).collect();
    let keys: Vec<_> = log.iter().map(|k| k.to_be_bytes()).collect();
    let sorted = s.domain().sorted_keys(&keys).unwrap();
    let mut bitmaps = 0;
    for layout in [
        Layout::Dense,
        Layout::Packed,
        Layout::MaskedList,
        Layout::Projected,
    ] {
        let options = Options::default()
            .with_max_bytes(1 << 24)
            .with_layout(layout);
        let Ok((stock, _)) = AdaptiveSet::try_import(s.domain(), sorted.clone(), options) else {
            continue;
        };
        bitmaps += usize::from(stock.layout() == Layout::Dense);
        let report = need.coverage(&stock).unwrap();
        assert_eq!(report.required, (4096 * 100).into());
        assert_eq!(report.missing, (gaps.len() as u64).into());
        assert_eq!(report.extra, 4096.into());
        if layout == Layout::Dense {
            assert!(
                stock.retained_bytes() >= 1 << 18,
                "too small to probe a run"
            );
        }
        assert_eq!(need.first_missing(&stock, usize::MAX).unwrap(), gaps);
        assert_eq!(need.first_missing(&stock, 7).unwrap(), gaps[..7]);
        assert_eq!(
            need.missing(&stock, gaps.len() - 1),
            Err(Error::Set(SetError::OutputLimit))
        );
    }
    assert_eq!(bitmaps, 1);
}
