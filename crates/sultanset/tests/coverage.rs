//! Coverage against answers computed row by row from plain tuples.
//! The oracle never calls the rule compiler, the key codec or a set.
use std::collections::BTreeSet;
use sultanset::{
    AdaptiveSet, Count, Domain, Error as SetError, Rule, Set,
    adaptive::{Layout, Options},
    coverage::{Case, Error, Field, Schema, Value},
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

const OS: [&str; 3] = ["linux", "mac", "windows"];
const MODE: [&str; 5] = ["a", "b", "c", "d", "e"];

fn schema() -> Schema {
    // 2 + 1 + 4 + 3 = 10 bits, with unused codes in both choices.
    Schema::new([
        Field::choice("os", OS),
        Field::flag("v6"),
        Field::uint("n", 4),
        Field::choice("mode", MODE),
    ])
    .unwrap()
}

type Row = (u64, u64, u64, u64);
type Test = Box<dyn Fn(&Row) -> bool>;

/// A random case and the same condition as a plain closure.
fn random_case(r: &mut Rng) -> (Case, Test) {
    let mut case = Case::new();
    let mut tests: Vec<Test> = Vec::new();
    if r.below(2) == 0 {
        let mask = r.below(8);
        case = case.choices("os", (0..3).filter(|i| mask >> i & 1 == 1).map(|i| OS[i]));
        tests.push(Box::new(move |t| mask >> t.0 & 1 == 1));
    }
    if r.below(3) == 0 {
        let want = r.below(2);
        case = case.flag("v6", want == 1);
        tests.push(Box::new(move |t| t.1 == want));
    }
    match r.below(4) {
        0 => {
            let (a, b) = (r.below(16), r.below(17));
            case = case.range("n", a as u128..b as u128);
            tests.push(Box::new(move |t| a <= t.2 && t.2 < b));
        }
        1 => {
            let mask = r.below(1 << 16);
            case = case
                .uints("n", (0..16u128).filter(|i| mask >> i & 1 == 1))
                .range("n", 3..);
            tests.push(Box::new(move |t| mask >> t.2 & 1 == 1 && t.2 >= 3));
        }
        _ => {}
    }
    if r.below(2) == 0 {
        let want = r.below(5);
        case = case.choice("mode", MODE[want as usize]);
        tests.push(Box::new(move |t| t.3 == want));
    }
    (case, Box::new(move |t| tests.iter().all(|f| f(t))))
}

fn bytes(keys: &BTreeSet<u64>) -> Vec<[u8; 2]> {
    keys.iter().map(|&k| (k as u16).to_be_bytes()).collect()
}

/// Four independent streams, so the test runner can use four threads.
macro_rules! oracle_shards {
    ($($name:ident: $seed:expr;)*) => {$(
        #[test]
        fn $name() {
            matches_a_row_by_row_oracle($seed, 375);
        }
    )*};
}
oracle_shards! {
    small_answers_match_the_oracle_1: 0x5eed_0013;
    small_answers_match_the_oracle_2: 0x5eed_1013;
    small_answers_match_the_oracle_3: 0x5eed_2013;
    small_answers_match_the_oracle_4: 0x5eed_3013;
}

fn matches_a_row_by_row_oracle(seed: u64, rounds: usize) {
    let mut r = Rng(seed);
    let base = schema();
    let (mut partial, mut clipped) = (0, 0);
    for round in 0..rounds {
        let length = [1024, 1024, 0, 1, 777, r.below(1025)][round % 6];
        let s = base.with_len(length).unwrap();
        clipped += usize::from(length < 1024);
        let pick = |r: &mut Rng, n| (0..n).map(|_| random_case(r)).collect::<Vec<_>>();
        let n = 1 + r.below(5);
        let yes = pick(&mut r, n);
        let n = r.below(3);
        let no = pick(&mut r, n);

        let mut want = BTreeSet::new();
        for os in 0..3 {
            for v6 in 0..2 {
                for n in 0..16 {
                    for mode in 0..5 {
                        let row = (os, v6, n, mode);
                        let key = os * 256 + v6 * 128 + n * 8 + mode;
                        if key < length
                            && yes.iter().any(|c| (c.1)(&row))
                            && !no.iter().any(|c| (c.1)(&row))
                        {
                            want.insert(key);
                        }
                    }
                }
            }
        }
        let need = s
            .require_except(yes.into_iter().map(|c| c.0), no.into_iter().map(|c| c.0))
            .unwrap();
        assert_eq!(need.cardinality(), &(want.len() as u64).into());
        for k in 0..length {
            let key = (k as u16).to_be_bytes();
            assert_eq!(need.contains_bytes(&key).unwrap(), want.contains(&k));
        }

        // Empty, sparse, nearly complete and arbitrary stock, valid or not.
        let have: BTreeSet<u64> = match round % 4 {
            0 => BTreeSet::new(),
            1 => (0..length).filter(|_| r.below(20) == 0).collect(),
            2 => (0..length).filter(|_| r.below(20) != 0).collect(),
            _ => want.iter().copied().filter(|_| r.below(3) != 0).collect(),
        };
        let gaps: BTreeSet<u64> = want.difference(&have).copied().collect();
        partial += usize::from(!gaps.is_empty() && gaps.len() < want.len());
        let common = (want.len() - gaps.len()) as u64;
        let limit = r.below(40) as usize;
        let first: Vec<_> = bytes(&gaps).into_iter().take(limit).collect();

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
                assert_eq!(need.first_missing($stock, limit).unwrap(), first);
                assert_eq!(need.missing($stock, gaps.len()).unwrap(), bytes(&gaps));
                if let Some(short) = gaps.len().checked_sub(1) {
                    let refused = need.missing($stock, short).unwrap_err();
                    assert_eq!(refused, Error::Set(SetError::OutputLimit));
                }
            }};
        }
        check!(&adaptive);
        check!(&packed);
        check!(&symbolic);
        if round % 10 == 0 {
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
    // The generator must not have produced only trivial inventories.
    assert!(partial > 125 && clipped > 125, "{partial} {clipped}");
}

#[test]
fn rows_round_trip_at_every_alignment() {
    for left in 1..=17usize {
        for width in [1, 7, 8, 63, 64, 65, 120, 127, 128] {
            for right in [1usize, 3, 8, 64, 125] {
                let s = Schema::new([
                    Field::uint("left", left),
                    Field::uint("x", width),
                    Field::uint("right", right),
                ])
                .unwrap();
                let max = |w: usize| u128::MAX >> (128 - w);
                for x in [0, 1, max(width) / 3, max(width)] {
                    for edge in [0, u128::MAX] {
                        let row = [
                            Value::Uint(edge & max(left)),
                            Value::Uint(x),
                            Value::Uint(edge & max(right)),
                        ];
                        let key = s.key(&row).unwrap();
                        let got: Vec<_> = s.row(&key).unwrap().iter().map(|v| v.1).collect();
                        assert_eq!(got, row);
                        let need = s.require([Case::new().uint("x", x)]).unwrap();
                        assert!(need.contains_bytes(&key).unwrap());
                    }
                }
            }
        }
    }
}

#[test]
fn counts_past_native_integers_need_no_expansion() {
    let s = Schema::new([
        Field::uint("tenant", 128),
        Field::uint("hash", 128),
        Field::uint("shard", 8),
    ])
    .unwrap();
    let all = s.require([Case::new()]).unwrap();
    let two264 = "29642774844752946028434172162224104410437116074403984394101141506025761187823616";
    assert_eq!(all.cardinality().to_string(), two264);
    let empty = AdaptiveSet::from_keys(s.domain(), Vec::<Vec<u8>>::new()).unwrap();
    assert_eq!(all.coverage(&empty).unwrap().missing, *all.cardinality());

    // A covered run of 2^136 rows is skipped by counting.
    let zero_tenant_missing = s
        .require([Case::new().uints("tenant", [0, u128::MAX])])
        .unwrap();
    let low = Set::rule(s.domain(), Rule::Bit(0)).unwrap();
    let gaps = zero_tenant_missing
        .first_missing(&low.complement(), 2)
        .unwrap();
    let want = |shard| {
        s.key(&[u128::MAX.into(), Value::Uint(0), Value::Uint(shard)])
            .unwrap()
    };
    assert_eq!(gaps, [want(0), want(1)]);
    let report = zero_tenant_missing.coverage(&low).unwrap();
    assert_eq!(report.covered, report.missing);
    assert_eq!(report.covered.try_u64(), Err(SetError::CountOverflow));
}

#[test]
fn hard_rules_and_fragmented_queries_fail_within_a_bound() {
    // Case i tests fields i and i + 24, so 2^24 combinations stay open.
    let s = Schema::new((0..48).map(|i| Field::uint(format!("f{i}"), 2))).unwrap();
    let cases = |n: usize| {
        (0..n).map(|i| {
            Case::new()
                .uint(format!("f{i}"), 1)
                .uint(format!("f{}", i + 24), 1)
        })
    };
    assert_eq!(s.require(cases(24)).unwrap_err(), Error::RuleTooLarge);
    // Fewer cases, or the paired fields side by side, both succeed.
    // Complement count: each pair avoids one of sixteen combinations.
    let expected = |n: u32| Count::from_u128((1 << 96) - 15u128.pow(n) * (1 << (96 - 4 * n)));
    assert_eq!(s.require(cases(8)).unwrap().cardinality(), &expected(8));
    let order = (0..24).flat_map(|i| [i, i + 24]);
    let paired = Schema::new(order.map(|i| Field::uint(format!("f{i}"), 2))).unwrap();
    assert_eq!(
        paired.require(cases(24)).unwrap().cardinality(),
        &expected(24)
    );

    // The last bit splits this rule into 2^63 ranges.
    let s = Schema::new([Field::uint("n", 63), Field::flag("even")]).unwrap();
    let need = s.require([Case::new().flag("even", true)]).unwrap();
    let rule = Set::rule(s.domain(), Rule::OddParity).unwrap();
    assert_eq!(need.coverage(&rule).unwrap_err(), Error::TooManyRanges);
    assert_eq!(need.first_missing(&rule, 3).unwrap().len(), 3);
    let covered = Set::rule(s.domain(), Rule::Bit(63)).unwrap();
    assert_eq!(
        need.first_missing(&covered, 1).unwrap_err(),
        Error::TooManyRanges
    );
    let finite = AdaptiveSet::from_u64(s.domain(), [1, 2, 3]).unwrap();
    assert_eq!(need.coverage(&finite).unwrap().covered, 2.into());
}

#[test]
fn mistakes_name_the_field_and_change_nothing() {
    let s = schema();
    let bad = |case| s.require([case]).unwrap_err();
    assert_eq!(s.require([]).unwrap_err(), Error::NoCases);
    assert_eq!(
        bad(Case::new().flag("x", true)),
        Error::UnknownField("x".into())
    );
    assert_eq!(
        bad(Case::new().flag("n", true)),
        Error::WrongType("n".into())
    );
    assert_eq!(
        bad(Case::new().range("os", 0..2)),
        Error::WrongType("os".into())
    );
    assert_eq!(
        bad(Case::new().uint("n", 16)),
        Error::OutOfRange("n".into())
    );
    assert_eq!(
        bad(Case::new().range("n", 0..17)),
        Error::OutOfRange("n".into())
    );
    let past = Error::OutOfRange("n".into());
    assert_eq!(bad(Case::new().range("n", 0..=u128::MAX)), past);
    assert_eq!(bad(Case::new().range("n", 16..)), past);
    let whole = [Case::new().range("n", 0..16), Case::new().range("n", ..)];
    for case in whole {
        assert_eq!(s.require([case]).unwrap().cardinality(), &480.into());
    }
    let none = s.require([Case::new().range("n", 5..5)]).unwrap();
    assert_eq!(none.cardinality(), &0.into());
    assert!(matches!(
        bad(Case::new().choice("os", "bsd")),
        Error::UnknownLabel { .. }
    ));
    assert_eq!(s.key(&[]).unwrap_err(), Error::WrongRow);
    // os code 3 is unused, so this key is not a row.
    assert_eq!(s.row(&[3, 0]).unwrap_err(), Error::OutOfRange("os".into()));

    let field = |w| Schema::new([Field::uint("a", w)]).unwrap_err();
    assert_eq!(field(0), Error::InvalidField("a".into()));
    assert_eq!(field(129), Error::InvalidField("a".into()));
    let twice = Schema::new([Field::flag("a"), Field::flag("a")]);
    assert_eq!(twice.unwrap_err(), Error::Duplicate("a".into()));
    let wide = (0..9).map(|i| Field::uint(format!("{i}"), 128));
    assert_eq!(
        Schema::new(wide).unwrap_err(),
        Error::Set(SetError::InvalidWidth)
    );

    let need = s.require([Case::new()]).unwrap();
    for d in [Domain::new(11), Domain::with_len(10, 1023)] {
        let other = AdaptiveSet::from_u64(d.unwrap(), [1]).unwrap();
        let mismatch = Error::Set(SetError::WrongDomain);
        assert_eq!(need.coverage(&other).unwrap_err(), mismatch);
        assert_eq!(need.first_missing(&other, 1).unwrap_err(), mismatch);
    }
}

#[test]
fn a_thousand_one_bit_fields_compile_without_recursion() {
    let s = Schema::new((0..1024).map(|i| Field::flag(format!("{i}")))).unwrap();
    let case = (0..1024).fold(Case::new(), |c, i| c.flag(format!("{i}"), i % 2 == 1));
    let need = s.require([case]).unwrap();
    let empty = Set::from_u64(s.domain(), &[]).unwrap();
    assert_eq!(need.first_missing(&empty, 9).unwrap(), [vec![0x55; 128]]);
}

#[test]
fn clipped_cost_and_bounded_expansion() {
    let schema = Schema::new([Field::uint("a", 32), Field::uint("b", 32)])
        .unwrap()
        .with_len(4_000_000u64)
        .unwrap();
    let s = Set::rule(schema.domain(), Rule::OddParity).unwrap();
    let one = schema.require([Case::new().uint("b", 1)]).unwrap();
    assert_eq!(one.coverage(&s).unwrap().covered, 1.into());
    let zero = schema
        .require([Case::new().uint("a", 1).uint("b", 1)])
        .unwrap();
    assert_eq!(zero.coverage(&s).unwrap().required, 0.into());
    let many = Schema::new((0..1024).map(|i| Field::flag(i.to_string()))).unwrap();
    let empty = Set::from_u64(many.domain(), &[]).unwrap();
    let all = many.require([Case::new()]).unwrap();
    assert_eq!(
        all.missing(&empty, usize::MAX),
        Err(Error::Set(SetError::OutputLimit))
    );
    assert_eq!(
        many.require(std::iter::repeat_with(Case::new)).unwrap_err(),
        Error::RuleTooLarge
    );
    use std::ops::Bound::{Excluded, Unbounded};
    let past = Case::new().range("a", (Excluded(u128::MAX), Unbounded));
    assert_eq!(
        schema.require([past]).unwrap_err(),
        Error::OutOfRange("a".into())
    );
}
