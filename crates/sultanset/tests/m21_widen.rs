//! Independent model, budget and refusal tests for exact domain widening.
//!
//! The model is a sorted set of byte keys. Widening it prepends zero bytes,
//! which is written here without any of the library's key helpers.

use std::collections::BTreeSet;
use sultanset::{
    AdaptiveSet, Count, Domain, Error, Rule, Set,
    adaptive::{Layout, Options, Search},
};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

type Model = BTreeSet<Vec<u8>>;

/// Right-align an unsigned big-endian number in `len` bytes, if it fits.
fn aligned(raw: &[u8], len: usize) -> Option<Vec<u8>> {
    let first = raw.iter().position(|&b| b != 0).unwrap_or(raw.len());
    let digits = &raw[first..];
    if digits.len() > len {
        return None;
    }
    let mut key = vec![0; len];
    key[len - digits.len()..].copy_from_slice(digits);
    Some(key)
}

fn zero_extend(model: &Model, len: usize) -> Model {
    model
        .iter()
        .map(|key| {
            let mut wide = vec![0; len - key.len()];
            wide.extend_from_slice(key);
            wide
        })
        .collect()
}

fn flat(model: &Model) -> Vec<u8> {
    model.iter().flatten().copied().collect()
}

/// The declared length as a number, when it fits sixteen bytes.
fn length_u128(domain: Domain) -> Option<u128> {
    let raw = aligned(&domain.length().to_be_bytes(), 16)?;
    Some(u128::from_be_bytes(raw.try_into().unwrap()))
}

fn random_key(domain: Domain, rng: &mut Rng) -> Option<Vec<u8>> {
    let len = domain.byte_len();
    let key = match length_u128(domain) {
        Some(0) => return None,
        Some(length) => {
            let value = ((u128::from(rng.next()) << 64) | u128::from(rng.next())) % length;
            aligned(&value.to_be_bytes(), len)?
        }
        None => {
            let mut key: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
            key[0] &= 0xff >> (8 * len - domain.width());
            key
        }
    };
    domain.address(&key).is_ok().then_some(key)
}

/// Empty, a low run, scattered keys, both extremes and one tight cluster.
fn shapes(domain: Domain, rng: &mut Rng) -> Vec<Model> {
    let len = domain.byte_len();
    let valid = |key: Vec<u8>| domain.address(&key).is_ok().then_some(key);
    let low: Model = (0u32..300)
        .filter_map(|i| valid(aligned(&i.to_be_bytes(), len)?))
        .collect();
    let scattered: Model = (0..200).filter_map(|_| random_key(domain, rng)).collect();
    let mut extremes: Model = (0..20).filter_map(|_| random_key(domain, rng)).collect();
    extremes.extend(valid(vec![0; len]));
    let mut last = vec![0xff; len];
    last[0] >>= 8 * len - domain.width();
    extremes.extend(match length_u128(domain) {
        Some(0) => None,
        Some(length) => aligned(&(length - 1).to_be_bytes(), len),
        None => Some(last),
    });
    let mut cluster = Model::new();
    if let Some(seed) = random_key(domain, rng) {
        for i in 0u16..500 {
            let mut key = seed.clone();
            let tail = len.min(2);
            key[len - tail..].copy_from_slice(&i.to_be_bytes()[2 - tail..]);
            cluster.extend(valid(key));
        }
        // Two far keys push the selector toward exceptions.
        cluster.extend((0..2).filter_map(|_| random_key(domain, rng)));
    }
    vec![Model::new(), low, scattered, extremes, cluster]
}

fn source_options() -> Vec<Options> {
    let forced = [
        Layout::Packed,
        Layout::Projected,
        Layout::MaskedList,
        Layout::Dense,
        Layout::MaskedExceptions,
        Layout::DenseExceptions,
    ];
    let mut all = vec![
        Options::default(),
        Options::default().with_search(Search::Regions),
    ];
    all.extend(
        forced
            .into_iter()
            .map(|layout| Options::default().with_layout(layout)),
    );
    all
}

/// Compare a widened set with the zero-extended model on every query.
fn check(wide: &AdaptiveSet, source: Domain, target: Domain, model: &Model, rng: &mut Rng) {
    let expect = zero_extend(model, target.byte_len());
    let n = expect.len();
    assert_eq!(wide.domain(), target);
    assert_eq!(wide.cardinality(), &Count::from(n as u64));
    assert!(wide.iter().eq(expect.iter().cloned()));
    assert_eq!(wide.to_sorted_bytes(n).unwrap(), flat(&expect));
    let step = n.div_ceil(48).max(1);
    for (index, key) in expect.iter().enumerate().step_by(step) {
        assert_eq!(wide.contains_bytes(key), Ok(true));
        assert_eq!(wide.rank_bytes(key), Ok(Count::from(index as u64)));
        assert_eq!(wide.select(index as u64).as_ref(), Some(key));
    }
    assert_eq!(wide.select(n as u64), None);
    // Every member lies below the old length, which is a valid endpoint.
    assert_eq!(wide.count_below(source.length()), Ok(Count::from(n as u64)));
    assert_eq!(
        wide.range_count(source.length()..target.length()),
        Ok(0.into())
    );
    // The first address the old domain lacked, when the target has it.
    if let Some(edge) = aligned(&source.length().to_be_bytes(), target.byte_len())
        && target.address(&edge).is_ok()
    {
        assert_eq!(wide.contains_bytes(&edge), Ok(false));
    }
    for _ in 0..48 {
        if let Some(key) = random_key(target, rng) {
            assert_eq!(wide.contains_bytes(&key), Ok(expect.contains(&key)));
        }
        if let Some(key) = random_key(source, rng) {
            let present = model.contains(&key);
            let mut probe = vec![0; target.byte_len() - key.len()];
            probe.extend_from_slice(&key);
            assert_eq!(wide.contains_bytes(&probe), Ok(present));
        }
    }
}

fn domain_pairs() -> Vec<(Domain, Domain)> {
    let new = |width| Domain::new(width).unwrap();
    let cut = |width, length: u128| Domain::with_len(width, Count::from_u128(length)).unwrap();
    vec![
        (new(1), new(1)),
        (new(1), new(2)),
        (new(7), new(8)),
        (new(8), new(9)),
        // Same byte length, more live bits.
        (new(9), new(12)),
        // Same width, longer declared length.
        (cut(9, 300), cut(9, 301)),
        (cut(9, 300), new(9)),
        // Same length at a greater width.
        (cut(13, 5000), cut(64, 5000)),
        (cut(13, 0), cut(64, 1)),
        (new(32), new(64)),
        (new(64), cut(72, 1 << 64)),
        (new(64), new(1024)),
        (cut(100, 1 << 70), new(1024)),
        (cut(100, 1 << 70), cut(1000, (1 << 70) + 1)),
        (new(1023), new(1024)),
        (new(1024), new(1024)),
    ]
}

#[test]
fn every_layout_keeps_its_values_in_every_wider_domain() {
    let mut rng = Rng(21);
    let mut sources = BTreeSet::new();
    let mut results = BTreeSet::new();
    let mut trials = 0;
    for (source, target) in domain_pairs() {
        for model in shapes(source, &mut rng) {
            for options in source_options() {
                let Ok(set) = AdaptiveSet::from_sorted_bytes(source, flat(&model), options) else {
                    // A forced layout this input cannot use.
                    assert!(options.force.is_some());
                    continue;
                };
                let wide = set.widen(target, usize::MAX).unwrap();
                check(&wide, source, target, &model, &mut rng);
                sources.insert(format!("{:?}", set.layout()));
                results.insert(format!("{:?}", wide.layout()));
                trials += 1;
            }
        }
    }
    println!("m21_widen trials={trials} source_layouts={sources:?} result_layouts={results:?}");
    for layout in [
        Layout::Packed,
        Layout::Projected,
        Layout::MaskedList,
        Layout::Dense,
        Layout::Regional,
    ] {
        assert!(sources.contains(&format!("{layout:?}")), "{layout:?}");
    }
    assert!(results.len() >= 3);
}

#[test]
fn plain_and_edited_lists_widen_like_inventories() {
    let mut rng = Rng(7);
    for (source, target) in domain_pairs() {
        for mut model in shapes(source, &mut rng) {
            let mut list = Set::from_sorted_bytes(source, flat(&model)).unwrap();
            let wide = list.widen(target, usize::MAX).unwrap();
            check(&wide, source, target, &model, &mut rng);
            // Edits to a plain list leave it plain.
            for _ in 0..8 {
                let Some(key) = random_key(source, &mut rng) else {
                    break;
                };
                assert_eq!(list.insert(&key), Ok(model.insert(key)));
            }
            let dropped: Vec<_> = model.iter().step_by(3).cloned().collect();
            for key in dropped {
                assert_eq!(list.remove(&key), Ok(true));
                model.remove(&key);
            }
            let wide = list.widen(target, usize::MAX).unwrap();
            check(&wide, source, target, &model, &mut rng);
            let inventory = AdaptiveSet::from_sorted(source, flat(&model)).unwrap();
            let other = inventory.widen(target, usize::MAX).unwrap();
            assert!(wide.iter().eq(other.iter()));
        }
    }
}

#[test]
fn narrower_or_shorter_targets_are_refused() {
    let cut = |width, length: u64| Domain::with_len(width, length).unwrap();
    let full = AdaptiveSet::from_u64(Domain::new(16).unwrap(), [1, 2, 3]).unwrap();
    let narrower = full.widen(Domain::new(15).unwrap(), usize::MAX);
    assert_eq!(narrower.err(), Some(Error::WrongDomain));
    // Wider, yet one address short of the old length.
    let shorter = full.widen(cut(64, 65_535), usize::MAX);
    assert_eq!(shorter.err(), Some(Error::WrongDomain));
    assert!(full.widen(cut(64, 65_536), usize::MAX).is_ok());

    let short = cut(16, 10);
    let list = Set::from_u64(short, &[1, 2, 3]).unwrap();
    let inventory = AdaptiveSet::from_u64(short, [1, 2, 3]).unwrap();
    // Eight bits hold every member and more addresses, but narrow the width.
    for target in [Domain::new(8).unwrap(), cut(16, 9), cut(1024, 9)] {
        assert_eq!(
            list.widen(target, usize::MAX).err(),
            Some(Error::WrongDomain)
        );
        assert_eq!(
            inventory.widen(target, usize::MAX).err(),
            Some(Error::WrongDomain)
        );
    }
    for target in [short, cut(16, 11), cut(17, 10), Domain::new(1024).unwrap()] {
        let a = list.widen(target, usize::MAX).unwrap();
        let b = inventory.widen(target, usize::MAX).unwrap();
        assert_eq!(a.to_sorted_bytes(3), b.to_sorted_bytes(3));
        assert_eq!(a.domain(), target);
        assert_eq!(a.count_below(4), Ok(3.into()));
    }
}

#[test]
fn rules_diagrams_and_complements_are_refused_without_listing() {
    let source = Domain::new(1000).unwrap();
    let target = Domain::new(1024).unwrap();
    let key = [0x5a; 125];
    let list = Set::packed(source, &[key]).unwrap();
    let mut edited_rule = Set::rule(source, Rule::OddParity).unwrap();
    edited_rule.insert(&[0; 125]).unwrap();
    let symbolic = [
        Set::rule(source, Rule::Empty).unwrap(),
        Set::rule(source, Rule::Full).unwrap(),
        Set::rule(source, Rule::Bit(999)).unwrap(),
        Set::rule(source, Rule::EqualHalves).unwrap(),
        edited_rule,
        // 2^1000 - 1 members. Returning at all shows that none was listed.
        list.complement(),
        Set::diagram(source, &[key], sultanset::Order::Natural).unwrap(),
    ];
    for set in &symbolic {
        assert_eq!(
            set.widen(target, usize::MAX).err(),
            Some(Error::ExpectedPacked)
        );
        // The domain is checked first.
        let narrow = Domain::new(999).unwrap();
        assert_eq!(
            set.widen(narrow, usize::MAX).err(),
            Some(Error::WrongDomain)
        );
    }
    // Two inversions restore a plain list.
    let mut twice = list.clone();
    twice.invert();
    twice.invert();
    let wide = twice.widen(target, usize::MAX).unwrap();
    assert_eq!(wide.cardinality(), &1.into());
    // A list diagram widens after an explicit bounded conversion.
    let listed = symbolic[6].to_packed(1).unwrap();
    assert!(
        listed
            .widen(target, usize::MAX)
            .unwrap()
            .iter()
            .eq(wide.iter())
    );
}

#[test]
fn a_widened_complement_is_not_the_complement_of_the_widened_list() {
    let source = Domain::new(8).unwrap();
    let target = Domain::new(64).unwrap();
    let list = Set::from_u64(source, &[3]).unwrap();
    let complement = list.complement();
    assert_eq!(
        complement.widen(target, usize::MAX).err(),
        Some(Error::ExpectedPacked)
    );
    // Listing 255 members is the caller's explicit choice.
    let widened = complement
        .to_packed(255)
        .unwrap()
        .widen(target, usize::MAX)
        .unwrap();
    assert_eq!(widened.cardinality(), &255.into());
    assert_eq!(widened.contains_u64(3), Ok(false));
    assert_eq!(widened.contains_u64(255), Ok(true));
    assert_eq!(widened.contains_u64(256), Ok(false));
    // Complementing after widening accepts every address the old domain lacked.
    let wide = list.widen(target, usize::MAX).unwrap();
    let after = wide.to_packed(1).unwrap().complement();
    assert_eq!(after.contains_u64(256), Ok(true));
    assert_eq!(after.cardinality(), &Count::from(u64::MAX));
}

#[test]
fn inventory_budget_charges_the_source_and_the_widened_keys() {
    let source = Domain::new(16).unwrap();
    let target = Domain::new(1024).unwrap();
    let bytes: Vec<u8> = (0u16..1000).flat_map(u16::to_be_bytes).collect();
    let packed = Options::default().with_layout(Layout::Packed);
    let model: Model = bytes.chunks(2).map(<[u8]>::to_vec).collect();
    let mut rng = Rng(3);
    for options in [packed, Options::default()] {
        let set = AdaptiveSet::from_sorted_bytes(source, bytes.clone(), options).unwrap();
        let held = set.retained_bytes();
        let widened = 1000 * 128;
        for short in [0, held - 1, held, held + widened - 1] {
            assert_eq!(set.widen(target, short).err(), Some(Error::Capacity));
        }
        // The smallest budget leaves no room for a second layout.
        let tight = set.widen(target, held + widened).unwrap();
        assert_eq!(tight.layout(), Layout::Packed);
        assert_eq!(tight.retained_bytes(), widened);
        check(&tight, source, target, &model, &mut rng);
        for extra in [1, 127, 128, 129, 1024, 4096, 1 << 16, 1 << 20] {
            let max = held + widened + extra;
            let wide = set.widen(target, max).unwrap();
            assert!(wide.retained_bytes() <= max - held, "{extra}");
            assert!(wide.iter().eq(tight.iter()));
        }
        let free = set.widen(target, usize::MAX).unwrap();
        assert_ne!(free.layout(), Layout::Packed);
        assert!(free.retained_bytes() * 50 < widened);
        check(&free, source, target, &model, &mut rng);
        println!(
            "m21_widen budget source={:?}/{held}B packed={widened}B chosen={:?}/{}B",
            set.layout(),
            free.layout(),
            free.retained_bytes()
        );
    }
    let empty = AdaptiveSet::from_sorted(source, Vec::new()).unwrap();
    assert_eq!(empty.retained_bytes(), 0);
    assert_eq!(empty.widen(target, 0).unwrap().cardinality(), &0.into());
}

#[test]
fn list_budget_charges_the_live_key_buffer() {
    let source = Domain::new(32).unwrap();
    let target = Domain::new(64).unwrap();
    let mut bytes = Vec::with_capacity(8192);
    bytes.extend((0u32..1000).flat_map(|i| (i * 7919).to_be_bytes()));
    let held = bytes.capacity();
    let model: Model = bytes.chunks(4).map(<[u8]>::to_vec).collect();
    let list = Set::from_sorted_bytes(source, bytes).unwrap();
    let widened = 1000 * 8;
    for short in [0, held - 1, held, held + widened - 1] {
        assert_eq!(list.widen(target, short).err(), Some(Error::Capacity));
    }
    let mut rng = Rng(5);
    for max in [held + widened, held + widened + 4096, usize::MAX] {
        let wide = list.widen(target, max).unwrap();
        assert!(wide.retained_bytes() <= max - held);
        check(&wide, source, target, &model, &mut rng);
    }
    // The source is untouched.
    assert_eq!(list.cardinality(), &1000.into());
    assert_eq!(list.contains_u64(7919), Ok(true));
}

#[test]
fn widening_composes_and_an_identical_target_shares_storage() {
    let a = Domain::with_len(12, 3000).unwrap();
    let b = Domain::with_len(40, 3000).unwrap();
    let c = Domain::new(1024).unwrap();
    let values = (0..3000).filter(|v| v % 7 != 3);
    let set = AdaptiveSet::from_u64(a, values).unwrap();
    let n = set.cardinality().try_usize().unwrap();
    let direct = set.widen(c, usize::MAX).unwrap();
    let staged = set
        .widen(b, usize::MAX)
        .unwrap()
        .widen(c, usize::MAX)
        .unwrap();
    assert_eq!(direct.to_sorted_bytes(n), staged.to_sorted_bytes(n));
    assert_eq!(direct.overlap(&staged), Ok(Count::from(n as u64)));

    let held = set.retained_bytes();
    let same = set.widen(a, held).unwrap();
    assert_eq!(same.layout(), set.layout());
    assert_eq!(same.retained_bytes(), held);
    assert!(same.iter().eq(set.iter()));
    assert_eq!(set.widen(a, held - 1).err(), Some(Error::Capacity));
}

#[test]
fn inventories_from_two_widths_combine_after_widening() {
    let narrow = Domain::new(8).unwrap();
    let medium = Domain::with_len(16, 40_000).unwrap();
    let target = Domain::new(64).unwrap();
    let a = AdaptiveSet::from_u64(narrow, 0..=255).unwrap();
    let b = AdaptiveSet::from_u64(medium, (200..39_000).step_by(3)).unwrap();
    assert_eq!(a.overlap(&b).err(), Some(Error::WrongDomain));
    let a = a.widen(target, usize::MAX).unwrap();
    let b = b.widen(target, usize::MAX).unwrap();
    let model_a: BTreeSet<u64> = (0..=255).collect();
    let model_b: BTreeSet<u64> = (200..39_000).step_by(3).collect();
    let common = model_a.intersection(&model_b).count() as u64;
    assert_eq!(a.overlap(&b), Ok(common.into()));
    let union = a.union(&b).unwrap();
    let expect: Vec<u64> = model_a.union(&model_b).copied().collect();
    assert_eq!(union.to_u64_vec(expect.len()).unwrap(), expect);
    // The lowest bit of the new width is bit 63, not bit 7 or bit 15.
    let odd = Set::rule(target, Rule::Bit(63)).unwrap();
    let odd_b = model_b.iter().filter(|v| *v % 2 == 1).count() as u64;
    assert_eq!(b.intersection_count(&odd), Ok(odd_b.into()));
    assert_eq!(a.intersection_count(&odd), Ok(128.into()));
}
