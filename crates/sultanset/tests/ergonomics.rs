//! The short path must agree with the explicit one, and with a BTreeSet.
use std::{collections::BTreeSet, rc::Rc, sync::Arc};
use sultanset::{
    AdaptiveSet, Count, Domain, Error, Rule, Set,
    adaptive::{Decision, Layout, Options, Search},
};

const LAYOUTS: [Layout; 6] = [
    Layout::Packed,
    Layout::Projected,
    Layout::MaskedList,
    Layout::Dense,
    Layout::MaskedExceptions,
    Layout::DenseExceptions,
];

fn key(value: u128, d: Domain) -> Vec<u8> {
    let n = d.byte_len();
    let mut out = vec![0; n.max(16)];
    let start = out.len() - 16;
    out[start..].copy_from_slice(&value.to_be_bytes());
    out.split_off(out.len() - n)
}

fn shuffle<T>(items: &mut [T]) {
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    for i in (1..items.len()).rev() {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        items.swap(i, (state % (i as u64 + 1)) as usize);
    }
}

/// Every layout that can hold these keys.
fn layouts(d: Domain, sorted: &[u8]) -> Vec<AdaptiveSet> {
    LAYOUTS
        .iter()
        .filter_map(|&layout| {
            let options = Options::default().with_layout(layout);
            match AdaptiveSet::try_import(d, sorted.to_vec(), options) {
                Ok((set, _)) => {
                    assert_eq!(set.layout(), layout);
                    Some(set)
                }
                Err(refusal) => {
                    assert_eq!(refusal.input, sorted);
                    None
                }
            }
        })
        .collect()
}

#[test]
fn first_exercise_reads_like_the_problem() -> Result<(), Error> {
    let d = Domain::with_len(64, 10)?;
    let stock = AdaptiveSet::from_u64(d, [7, 2, 7])?;
    assert!(stock.contains_u64(7)?);
    assert!(stock.members(2..7)?.eq([key(2, d)]));
    assert_eq!(stock.count_below(7)?, 1.into());
    assert_eq!(stock.count_below(8)?, 2.into());
    assert_eq!(stock.count_below(10)?, 2.into());
    assert_eq!(stock.count_below(11), Err(Error::InvalidWindow));
    assert_eq!(stock.contains_u64(10), Err(Error::OutOfDomain));
    assert_eq!(stock.rank_bytes(&key(10, d)), Err(Error::OutOfDomain));
    assert_eq!(stock.select(1), Some(key(7, d)));
    assert_eq!(stock.to_packed(2)?.complement().cardinality(), &8.into());
    // A strict buffer keeps rejecting what the convenient path repairs.
    let raw = [key(7, d), key(2, d)].concat();
    let refused = AdaptiveSet::from_sorted(d, raw).err();
    assert_eq!(refused, Some(Error::UnsortedKeys));
    Ok(())
}

#[test]
fn any_iterator_of_keys_gives_the_same_buffer() -> Result<(), Error> {
    let d = Domain::new(64)?;
    let list = vec![3, 1, 2, 3];
    let expected = d.sorted_u64(1..4)?;
    for keys in [
        d.sorted_u64(list.iter().copied())?,
        d.sorted_u64(list.iter().copied().collect::<BTreeSet<_>>())?,
        d.sorted_u64(list)?,
        d.sorted_keys((1u64..4).map(u64::to_be_bytes))?,
        d.sorted_keys([&[0, 0, 0, 0, 0, 0, 0, 3][..], &key(1, d), &key(2, d)])?,
    ] {
        assert_eq!(keys, expected);
    }
    let none = AdaptiveSet::from_u64(d, [])?;
    assert_eq!(none.cardinality(), &0.into());
    assert_eq!(none.intersection_count(&none)?, 0.into());
    Ok(())
}

#[test]
fn every_width_and_clip_agrees_with_a_model() -> Result<(), Error> {
    for width in [
        1, 2, 7, 8, 9, 13, 31, 33, 63, 64, 65, 72, 127, 128, 1023, 1024,
    ] {
        let full = 1u128.checked_shl(width as u32);
        // A few lengths inside the width, then the whole width.
        let clips = [1u128, 2, 3, 100, 257, 1 << 40, (1 << 72) + 5];
        let lengths = clips.into_iter().filter(|&n| full.is_none_or(|f| n < f));
        for length in lengths.map(Some).chain([None]) {
            let d = match length {
                Some(n) => Domain::with_len(width, Count::from_u128(n))?,
                None => Domain::new(width)?,
            };
            let last = length.or(full).map_or(u128::MAX, |n| n - 1);
            let wanted = (0..40)
                .map(|i| i * 3)
                .chain([255, 256, last - last / 3, last]);
            let model: BTreeSet<u128> = wanted.filter(|&v| v <= last).collect();
            let mut keys: Vec<_> = model.iter().map(|&v| key(v, d)).collect();
            let sorted = keys.concat();
            keys.extend(keys.clone());
            shuffle(&mut keys);
            assert_eq!(d.sorted_keys(&keys)?, sorted);
            let small = || model.iter().filter_map(|&v| u64::try_from(v).ok());
            if small().count() == model.len() {
                assert_eq!(d.sorted_u64(small().chain(small()))?, sorted);
            }

            let plain = Set::packed(d, &keys)?;
            let mut sets = layouts(d, &sorted);
            assert!(sets.len() >= 2);
            sets.push(AdaptiveSet::from_keys(d, &keys)?);
            let probes = model
                .iter()
                .flat_map(|&v| [v.saturating_sub(1), v, v.saturating_add(1)])
                .chain([u128::from(u64::MAX), 1 << 64]);
            for v in probes {
                let below = Count::from_u128(model.range(..v).count() as u128);
                let member = model.contains(&v);
                for set in &sets {
                    if v <= last {
                        assert_eq!(set.rank_bytes(&key(v, d))?, below);
                        assert_eq!(plain.rank_bytes(&key(v, d))?, below);
                        assert_eq!(set.count_below(Count::from_u128(v))?, below);
                        assert_eq!(plain.count_below(Count::from_u128(v))?, below);
                    }
                    if let Ok(v) = u64::try_from(v) {
                        let expected = if u128::from(v) <= last {
                            Ok(member)
                        } else {
                            Err(Error::OutOfDomain)
                        };
                        assert_eq!(set.contains_u64(v), expected, "{width} {length:?} {v}");
                        assert_eq!(plain.contains_u64(v), expected);
                        assert_eq!(plain.complement().contains_u64(v), expected.map(|b| !b));
                    }
                }
            }
            for set in &sets {
                assert_eq!(&set.count_below(d.length())?, plain.cardinality());
            }
        }
    }
    Ok(())
}

#[test]
fn intersection_count_accepts_both_types_in_both_orders() -> Result<(), Error> {
    let d = Domain::with_len(72, Count::from_u128((1 << 70) + 3))?;
    let a: BTreeSet<u64> = (0..300).map(|i| i * 3).collect();
    let b: BTreeSet<u64> = (100..500).map(|i| i * 2).collect();
    let common = Count::from(a.intersection(&b).count() as u64);
    let odd = |s: &BTreeSet<u64>| Count::from(s.iter().filter(|&v| v % 2 == 1).count() as u64);

    let mut edited = Set::rule(d, Rule::Bit(71))?;
    edited.assign_u64(0, true)?;
    let edited_a = Count::from(odd(&a).try_u64()? + 1);
    let outside = Count::from(a.len() as u64 - common.try_u64()?);
    let b_list = Set::from_u64(d, &b.iter().copied().collect::<Vec<_>>())?;
    let a_list = Set::from_u64(d, &a.iter().copied().collect::<Vec<_>>())?;
    let cases = [
        (Set::rule(d, Rule::Bit(71))?, odd(&a)),
        (edited, edited_a),
        (b_list.complement(), outside),
        (b_list.clone(), common.clone()),
    ];
    let rights = layouts(d, &d.sorted_u64(b.iter().copied())?);
    for left in layouts(d, &d.sorted_u64(a.iter().copied())?) {
        for (set, expected) in &cases {
            assert_eq!(&left.intersection_count(set)?, expected);
            assert_eq!(&set.intersection_count(&left)?, expected);
            assert_eq!(&set.intersection_count(&a_list)?, expected);
        }
        for right in &rights {
            assert_eq!(left.intersection_count(right)?, common);
            assert_eq!(right.intersection_count(&left)?, common);
            assert_eq!(left.overlap(right)?, common);
        }
    }

    // Calls that relied on deref coercion before the argument was generic.
    let borrowed = &b_list;
    assert_eq!(a_list.intersection_count(&borrowed)?, common);
    assert_eq!(
        a_list.intersection_count(&Box::new(b_list.clone()))?,
        common
    );
    assert_eq!(a_list.intersection_count(&Rc::new(b_list.clone()))?, common);
    assert_eq!(
        a_list.intersection_count(&Arc::new(b_list.clone()))?,
        common
    );
    let count: fn(&Set, &Set) -> Result<Count, Error> = Set::intersection_count;
    assert_eq!(count(&a_list, &b_list)?, common);

    // Same byte length and same width, but different universes.
    for other in [Domain::new(71)?, Domain::new(72)?] {
        let set = Set::from_u64(other, &[1])?;
        let frozen = AdaptiveSet::from_u64(other, [1])?;
        let mine = AdaptiveSet::from_u64(d, [1])?;
        assert_eq!(mine.intersection_count(&set), Err(Error::WrongDomain));
        assert_eq!(mine.intersection_count(&frozen), Err(Error::WrongDomain));
        assert_eq!(set.intersection_count(&mine), Err(Error::WrongDomain));
        assert_eq!(a_list.intersection_count(&frozen), Err(Error::WrongDomain));
    }
    Ok(())
}

#[test]
fn clipped_128_bit_inventory() -> Result<(), Error> {
    let length = (1u128 << 120) + 17;
    let base = 1u128 << 112;
    let d = Domain::with_len(128, Count::from_u128(length))?;
    let stock = AdaptiveSet::from_keys(
        d,
        [base + 7, base + 2, base + 7, length - 1].map(u128::to_be_bytes),
    )?;
    assert_eq!(stock.cardinality(), &3.into());
    assert_eq!(stock.count_below(Count::from_u128(base + 7))?, 1.into());
    assert_eq!(stock.count_below(d.length())?, 3.into());
    let past = AdaptiveSet::from_keys(d, [length.to_be_bytes()]).err();
    assert_eq!(past, Some(Error::OutOfDomain));
    let odd = Set::rule(d, Rule::Bit(127))?;
    let list = stock.to_packed(3)?;
    // base + 7 is the only odd member, since the length is odd.
    assert_eq!(stock.intersection_count(&odd)?, 1.into());
    assert_eq!(stock.intersection_count(&list)?, 3.into());
    Ok(())
}

#[test]
fn positions_round_trip_on_a_clipped_72_bit_domain() -> Result<(), Error> {
    let d = Domain::with_len(72, Count::from_u128((1 << 71) + 9))?;
    let values = (0..1000u128).map(|i| (5 << 64) + 7 * i).chain([1 << 71]);
    let mut keys: Vec<_> = values.map(|v| key(v, d)).collect();
    let sorted = keys.concat();
    shuffle(&mut keys);
    let packed = Set::packed(d, &keys)?;
    assert_eq!(d.sorted_keys(&keys)?, sorted);
    for set in layouts(d, &sorted) {
        for i in 0..1001u64 {
            let member = set.select(i).unwrap();
            assert_eq!(set.rank_bytes(&member)?, i.into());
            assert_eq!(packed.rank_bytes(&member)?, i.into());
        }
        assert_eq!(set.intersection_count(&packed)?, 1001.into());
        assert_eq!(packed.intersection_count(&set)?, 1001.into());
    }
    Ok(())
}

#[test]
fn page_through_wide_shuffled_keys() -> Result<(), Error> {
    let d = Domain::new(1024)?;
    let mut keys: Vec<_> = (0..100_000).map(|v| key(v, d)).collect();
    keys.extend([key(41, d), vec![255; 128]]);
    shuffle(&mut keys);
    let sorted = d.sorted_keys(&keys)?;
    assert_eq!(sorted.capacity(), sorted.len());

    let dense = Options::default().with_layout(Layout::Dense);
    let refused = AdaptiveSet::try_import(d, sorted, dense).unwrap_err();
    assert_eq!(refused.decision, Some(Decision::TooLarge));
    let stock = AdaptiveSet::from_sorted(d, refused.input)?;
    assert_eq!(stock.cardinality(), &100_001.into());
    let odd = Set::rule(d, Rule::Bit(1023))?;
    assert_eq!(stock.intersection_count(&odd)?, 50_001.into());
    assert_eq!(odd.intersection_count(&stock)?, 50_001.into());

    let by_index: Vec<_> = (99_991u64..100_001)
        .filter_map(|i| stock.select(i))
        .collect();
    let start = Count::from_be_bytes(d, &by_index[0])?;
    let by_range: Vec<_> = stock.members(start..d.length())?.collect();
    assert_eq!(by_range, by_index);
    assert_eq!(by_index.last(), Some(&vec![255; 128]));
    Ok(())
}

#[test]
fn sorting_reports_bad_keys_and_impossible_sizes() -> Result<(), Error> {
    let d = Domain::with_len(9, 300)?;
    for (bad, error) in [
        (&[1][..], Error::WrongLength),
        (&[0, 0, 1], Error::WrongLength),
        (&[2, 0], Error::NonzeroPadding),
        (&[1, 44], Error::OutOfDomain),
    ] {
        assert_eq!(d.sorted_keys([&[0, 1][..], bad]), Err(error));
        assert_eq!(AdaptiveSet::from_keys(d, [bad]).err(), Some(error));
    }
    // 512 + 1 would alias key 1 if it were cut to nine bits.
    for bad in [300, 513, u64::MAX] {
        assert_eq!(d.sorted_u64([1, bad]), Err(Error::OutOfDomain));
    }
    // Refused from the size hint, before pulling an item.
    let wide = Domain::new(64)?;
    assert_eq!(wide.sorted_u64(0..u64::MAX), Err(Error::Capacity));
    let endless = std::iter::repeat([0; 8]).inspect(|_| panic!("pulled"));
    assert_eq!(wide.sorted_keys(endless), Err(Error::Capacity));
    // An unsized iterator leaves no spare capacity to charge to the import.
    for reversed in [false, true] {
        let at = |i: u64| if reversed { 999 - i } else { i };
        let keys = (0..1000).filter(|_| true).map(|i| at(i).to_be_bytes());
        let sorted = wide.sorted_keys(keys)?;
        assert_eq!((sorted.len(), sorted.capacity()), (8000, 8000));
    }
    Ok(())
}

#[test]
fn overrides_change_the_choice_but_not_the_answers() -> Result<(), Error> {
    let d = Domain::new(64)?;
    let keys = d.sorted_u64((0..1000).rev())?;
    let default = Options::default();
    let plain = Options {
        force: Some(Layout::Projected),
        max_bytes: 20_000,
        search: Search::Span,
    };
    let chained = default
        .with_layout(Layout::Projected)
        .with_max_bytes(20_000)
        .with_search(Search::Span);
    assert_eq!(chained, plain);

    let import = |options| AdaptiveSet::try_import(d, keys.clone(), options).unwrap();
    let (automatic, _) = import(default);
    assert_eq!(automatic.layout(), Layout::Dense);
    for (options, layout) in [
        (default.with_search(Search::Span), Layout::Projected),
        (default.with_layout(Layout::MaskedList), Layout::MaskedList),
        (default.with_max_bytes(keys.len()), Layout::Packed),
    ] {
        let (set, report) = import(options);
        assert_eq!(set.layout(), layout);
        assert!(report.peak_bytes <= options.max_bytes);
        assert!(set.iter().eq(automatic.iter()));
    }
    let tight = default.with_max_bytes(keys.len() - 1);
    let refused = AdaptiveSet::try_import(d, keys.clone(), tight).unwrap_err();
    assert_eq!((refused.error, refused.decision), (Error::Capacity, None));
    assert_eq!(refused.input, keys);
    Ok(())
}
