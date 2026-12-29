use num_bigint::BigUint;
use std::collections::BTreeSet;
use sultanset::adaptive::{AdaptiveSet, Layout, Options, Search};
use sultanset::{Count, Domain, Error, Order, Rule, Set};

const FORCED: [Layout; 2] = [Layout::Packed, Layout::Projected];

fn force(layout: Layout) -> Options {
    Options {
        force: Some(layout),
        ..Default::default()
    }
}

fn within(force: Option<Layout>, max_bytes: usize) -> Options {
    Options {
        force,
        max_bytes,
        search: Search::Span,
    }
}

fn key(value: &BigUint, stride: usize) -> Vec<u8> {
    let bytes = value.to_bytes_be();
    let mut key = vec![0; stride];
    key[stride - bytes.len()..].copy_from_slice(&bytes);
    key
}

fn random(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

/// A number of `bits` random bits.
fn wide(state: &mut u64, bits: usize) -> BigUint {
    let bytes: Vec<u8> = (0..bits.div_ceil(8)).map(|_| random(state) as u8).collect();
    BigUint::from_bytes_be(&bytes) >> (8 * bytes.len() - bits)
}

/// Import under both forced layouts and automatic selection, and compare
/// contents with an independent ordered set.
fn imports(domain: Domain, members: &BTreeSet<Vec<u8>>) -> [AdaptiveSet; 3] {
    let bytes: Vec<u8> = members.iter().flatten().copied().collect();
    let options = [force(FORCED[0]), force(FORCED[1]), Options::default()];
    options.map(|options| {
        let set = AdaptiveSet::from_sorted_bytes(domain, bytes.clone(), options).unwrap();
        assert!(options.force.is_none_or(|layout| set.layout() == layout));
        assert_eq!(set.domain(), domain);
        assert_eq!(set.cardinality(), &(members.len() as u64).into());
        assert_eq!(set.iter().len(), members.len());
        assert!(set.iter().eq(members.iter().cloned()));
        set
    })
}

#[test]
fn every_pair_of_small_sets() {
    let mut pairs = 0;
    for length in 0..=8u64 {
        let domain = Domain::with_len(9, length).unwrap();
        let odd = Set::rule(domain, Rule::Bit(8)).unwrap();
        let bytes = |mask: usize| -> BTreeSet<Vec<u8>> {
            (0..length as u8)
                .filter(|i| mask >> i & 1 == 1)
                .map(|i| vec![0, i])
                .collect()
        };
        let sets: Vec<_> = (0..1usize << length)
            .map(|mask| {
                let members = bytes(mask);
                let keys: Vec<_> = members.iter().collect();
                let packed = Set::packed(domain, &keys).unwrap();
                (imports(domain, &members), packed)
            })
            .collect();
        for (a, (imported, _)) in sets.iter().enumerate() {
            for set in imported {
                for i in 0..512u64 {
                    let expected = if i < length {
                        Ok(a >> i & 1 == 1)
                    } else {
                        Err(Error::OutOfDomain)
                    };
                    let key = (i as u16).to_be_bytes();
                    assert_eq!(set.contains_bytes(&key), expected);
                }
                let expected = Count::from(u64::from((a & 0xaa).count_ones()));
                assert_eq!(set.intersection_count(&odd), Ok(expected));
            }
            for (b, (_, other)) in sets.iter().enumerate() {
                let common = Count::from(u64::from((a & b).count_ones()));
                let only = Count::from(u64::from((a & !b).count_ones()));
                let complement = other.complement();
                for set in imported {
                    assert_eq!(set.intersection_count(other).as_ref(), Ok(&common));
                    assert_eq!(set.intersection_count(&complement).as_ref(), Ok(&only));
                }
                pairs += 1;
            }
        }
    }
    assert_eq!(pairs, 87_381);
}

#[test]
fn all_widths_with_both_endpoints() {
    for w in 1..=1024 {
        let full = Domain::new(w).unwrap();
        let stride = full.byte_len();
        let end = BigUint::from(1u8) << w;
        let zero = vec![0; stride];
        let max = key(&(&end - 1u8), stride);
        let previous = key(&(&end - 2u8), stride);
        let list = Set::packed(full, &[&max]).unwrap();
        for keys in [vec![], vec![&zero], vec![&max], vec![&zero, &max]] {
            let members: BTreeSet<_> = keys.into_iter().cloned().collect();
            for set in imports(full, &members) {
                for probe in [&zero, &previous, &max] {
                    assert_eq!(set.contains_bytes(probe), Ok(members.contains(probe)));
                }
                let hits = u64::from(members.contains(&max));
                assert_eq!(set.intersection_count(&list), Ok(hits.into()));
            }
        }
        // Excluding the top address must not change the reported universe.
        let length = Count::from_be_bytes(full, &(&end - 1u8).to_bytes_be()).unwrap();
        let clipped = Domain::with_len(w, length).unwrap();
        for set in imports(clipped, &BTreeSet::from([previous.clone()])) {
            assert_eq!(set.contains_bytes(&previous), Ok(true));
            assert_eq!(set.contains_bytes(&max), Err(Error::OutOfDomain));
            assert_eq!(set.intersection_count(&list), Err(Error::WrongDomain));
        }
    }
}

// Generated spans at every alignment. Operands mix members, near misses in
// the fixed bits and keys that share only the projected bits.
fn planted_spans(rounds: std::ops::Range<usize>) {
    let mut state = 0x5eed_2026_1226 + rounds.start as u64;
    for round in rounds {
        let w = [1, 7, 8, 9, 31, 63, 64, 65, 127, 200, 512, 1000, 1023, 1024][round % 14];
        let low = random(&mut state) as usize % w;
        let b = 1 + random(&mut state) as usize % (w - low).min([4, 13, 70, w][round % 4]);
        let domain = Domain::new(w).unwrap();
        let stride = domain.byte_len();
        let mask = ((BigUint::from(1u8) << b) - 1u8) << low;
        let base = wide(&mut state, w);
        let fixed = &base - (&base & &mask);
        let sizes = [(300, 300), (900, 7), (7, 900), (60, 200)][round / 4 % 4];
        let member = |state: &mut u64| &fixed + (wide(state, b) << low);
        let members: BTreeSet<_> = (0..sizes.0)
            .map(|_| key(&member(&mut state), stride))
            .collect();
        let pool: Vec<_> = members.iter().cloned().collect();
        let mut others = BTreeSet::new();
        for i in 0..sizes.1 {
            let mut other = match i % 3 {
                0 => pool[random(&mut state) as usize % pool.len()].clone(),
                1 => key(&member(&mut state), stride),
                _ => key(&wide(&mut state, w), stride),
            };
            if i % 4 == 0 {
                let bit = random(&mut state) as usize % w;
                other[stride - 1 - bit / 8] ^= 1 << (bit % 8);
            }
            others.insert(other);
        }
        let list: Vec<_> = others.iter().collect();
        let packed = Set::packed(domain, &list).unwrap();
        let diagram = Set::diagram(domain, &list, Order::Natural).unwrap();
        let mut edited = Set::rule(domain, Rule::OddParity).unwrap();
        for other in &others {
            edited.toggle(other).unwrap();
        }
        let odd = |k: &Vec<u8>| k.iter().map(|b| b.count_ones()).sum::<u32>() % 2 == 1;
        let common = members.intersection(&others).count();
        let changed = members
            .iter()
            .filter(|k| odd(k) != others.contains(*k))
            .count();
        let absent = members.len() - common;
        for set in imports(domain, &members) {
            for probe in members.iter().chain(&others) {
                assert_eq!(set.contains_bytes(probe), Ok(members.contains(probe)));
            }
            for (operand, expected) in [
                (&packed, common),
                (&packed.complement(), absent),
                (&diagram, common),
                (&diagram.complement(), absent),
                (&edited, changed),
                (&edited.complement(), members.len() - changed),
            ] {
                let count = set.intersection_count(operand).unwrap();
                assert_eq!(count, (expected as u64).into(), "{w} {low} {b}");
            }
        }
    }
}

#[test]
fn planted_spans_match_an_ordered_set() {
    std::thread::scope(|scope| {
        for start in (0..400).step_by(100) {
            scope.spawn(move || planted_spans(start..start + 100));
        }
    });
}

#[test]
fn positions_across_adjacent_exceptions_and_word_boundaries() {
    let d = Domain::new(64).unwrap();
    let mut members: Vec<u64> = (0..4096).map(|x| x * 4 + 2).collect();
    members.extend([0, 1, 3, 253, 255, 256, 257, 259, 8193, 16383, u64::MAX]);
    members.sort_unstable();
    let raw: Vec<_> = members.iter().flat_map(|k| k.to_be_bytes()).collect();
    for layout in [Layout::DenseExceptions, Layout::MaskedExceptions] {
        let set = AdaptiveSet::from_sorted_bytes(d, raw.clone(), force(layout)).unwrap();
        for (i, &key) in members.iter().enumerate() {
            assert_eq!(set.select(i as u64).unwrap(), key.to_be_bytes());
            assert_eq!(set.rank(key).unwrap().try_usize(), Ok(i));
            assert_eq!(
                set.members(Count::from(key)..d.length())
                    .unwrap()
                    .next()
                    .unwrap(),
                key.to_be_bytes()
            );
        }
        assert_eq!(set.select(members.len() as u64), None);
    }
}

#[test]
fn projected_seek_compares_both_fixed_ends() {
    let domain = Domain::with_len(16, 0xd037).unwrap();
    let raw: Vec<u16> = (0..2048).map(|i| 0x8003 + 8 * i).collect();
    let make = |delta| {
        let input = raw
            .iter()
            .map(|&k| k + delta)
            .flat_map(u16::to_be_bytes)
            .collect();
        AdaptiveSet::from_sorted_bytes(domain, input, force(Layout::Projected)).unwrap()
    };
    let set = make(0u16);
    assert_eq!(set.overlap(&make(1)).unwrap(), 0.into());
    assert_eq!(set.overlap(&make(0)).unwrap(), 2048.into());
    for endpoint in [
        0, 0x7fff, 0x8002, 0x8003, 0x8004, 0xabca, 0xabcb, 0xabcc, 0xbffb, 0xbffc, 0xd037,
    ] {
        let pos = raw.partition_point(|&k| k < endpoint);
        let end = u64::from(endpoint);
        assert_eq!(set.rank(end).unwrap().try_usize(), Ok(pos));
        let key = raw.get(pos).map(|k| k.to_be_bytes().to_vec());
        assert_eq!(set.select(pos as u64), key);
        assert_eq!(set.members(end..0xd037).unwrap().next(), key);
    }
    assert_eq!(set.rank(0xd038), Err(Error::InvalidWindow));
    assert!(set.members(0xd037..0xd038).is_err());
}

#[test]
fn selection_pays_for_its_template() {
    let choose = |width: usize, keys: Vec<Vec<u8>>| {
        let domain = Domain::new(width).unwrap();
        AdaptiveSet::from_sorted_bytes(
            domain,
            keys.concat(),
            Options {
                search: Search::Span,
                ..Default::default()
            },
        )
        .unwrap()
    };
    // 960 shared high bits.
    let prefix = |i: u64| [&[0x5a; 120][..], &((i << 40) | i).to_be_bytes()].concat();
    let set = choose(1024, (1..=1000).map(prefix).collect());
    assert_eq!(set.layout(), Layout::Projected);
    assert_eq!(set.retained_bytes(), 128 + 1000 * 7);
    // 40 shared low bits.
    let stride = |i: u64| ((i * 16_771) << 40 | 0xab_cdef_0123).to_be_bytes().to_vec();
    let set = choose(64, (0..1000).map(stride).collect());
    assert_eq!(set.layout(), Layout::Projected);
    assert_eq!(set.retained_bytes(), 8 + 1000 * 3);
    // One key outside the pattern removes the saving but not the answer.
    let mut keys: Vec<_> = (0..1000).map(stride).collect();
    keys.push(vec![255; 8]);
    let set = choose(64, keys);
    assert_eq!(set.layout(), Layout::Packed);
    assert_eq!(set.contains_bytes(&[255; 8]), Ok(true));
    // Too few keys to recover the template, including an exact tie.
    assert_eq!(choose(16, vec![]).layout(), Layout::Packed);
    assert_eq!(choose(16, vec![vec![1, 1]]).layout(), Layout::Packed);
    let pair = vec![vec![1, 1], vec![1, 2]];
    assert_eq!(choose(16, pair.clone()).layout(), Layout::Packed);
    let three = [pair, vec![vec![1, 3]]].concat();
    assert_eq!(choose(16, three).layout(), Layout::Projected);
}

#[test]
fn limits_cover_the_live_input() {
    let domain = Domain::new(64).unwrap();
    let mut bytes = Vec::with_capacity(1000);
    for i in 0..100u64 {
        bytes.extend((i << 48).to_be_bytes());
    }
    let input = bytes.capacity();
    // Vec::clone drops spare capacity. Rebuild it for each import.
    let import = |options| {
        let mut copy = Vec::with_capacity(input);
        copy.extend_from_slice(&bytes);
        assert_eq!(copy.capacity(), input);
        AdaptiveSet::from_sorted_bytes(domain, copy, options)
    };
    let peak = input + 8 + 100;
    let layout = |options| import(options).map(|s| (s.layout(), s.retained_bytes()));
    let projected = Some(Layout::Projected);
    let small = Ok((Layout::Projected, 108));
    let large = Ok((Layout::Packed, input));
    assert_eq!(layout(within(None, peak)), small);
    assert_eq!(layout(within(projected, peak)), small);
    assert_eq!(layout(within(None, peak - 1)), large);
    assert_eq!(layout(within(projected, peak - 1)), Err(Error::Capacity));
    assert_eq!(layout(within(None, input)), large);
    assert_eq!(layout(within(Some(Layout::Packed), input)), large);
    for force in [None, projected, Some(Layout::Packed)] {
        assert_eq!(layout(within(force, input - 1)), Err(Error::Capacity));
    }
    let clone = import(within(None, peak)).unwrap().clone();
    assert_eq!(clone.retained_bytes(), 108);
    assert!(clone.iter().flatten().eq(bytes.iter().copied()));
}

#[test]
fn malformed_input_and_keys() {
    let domain = Domain::with_len(12, 0x900).unwrap();
    let good = [1, 0, 1, 1, 1, 2, 1, 3];
    let reject = |tail: &[u8], error| {
        let bytes = [&good, tail].concat();
        for force in [None, Some(FORCED[0]), Some(FORCED[1])] {
            // Input errors take precedence over an impossible limit.
            for max_bytes in [0, usize::MAX] {
                let options = within(force, max_bytes);
                let result = AdaptiveSet::from_sorted_bytes(domain, bytes.clone(), options);
                assert_eq!(result.err(), Some(error));
            }
        }
    };
    reject(&[2], Error::WrongLength);
    reject(&[1, 3], Error::UnsortedKeys);
    reject(&[1, 2], Error::UnsortedKeys);
    reject(&[9, 0], Error::OutOfDomain);
    reject(&[16, 0], Error::NonzeroPadding);
    for layout in FORCED {
        let set = AdaptiveSet::from_sorted_bytes(domain, good.to_vec(), force(layout)).unwrap();
        assert_eq!(set.contains_bytes(&[1]), Err(Error::WrongLength));
        assert_eq!(set.contains_bytes(&[17, 0]), Err(Error::NonzeroPadding));
        assert_eq!(set.contains_bytes(&[9, 0]), Err(Error::OutOfDomain));
        assert_eq!(set.contains_bytes(&[2, 0]), Ok(false));
        for other in [Domain::new(12).unwrap(), Domain::new(16).unwrap()] {
            let other = Set::from_u64(other, &[256]).unwrap();
            assert_eq!(set.intersection_count(&other), Err(Error::WrongDomain));
        }
    }
}
