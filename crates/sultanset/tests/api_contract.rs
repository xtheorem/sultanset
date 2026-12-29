//! Acceptance tests for the Rust convenience API.
//!
//! Paired with `bindings/python/tests/test_contract.py`. Both files use the
//! same fixtures and expected numbers, so a difference between languages is
//! a finding. Expected values come from plain arithmetic in this file or
//! from the 0.2.0 calls `rank`, `Set::packed` and `Set::from_sorted_bytes`.
//!
//! Surface under test:
//! * `sultanset::AdaptiveSet` at the crate root
//! * `AdaptiveSet::from_u64(domain, iterable of u64)`
//! * `AdaptiveSet::from_keys(domain, iterable of AsRef<[u8]>)`
//! * `AdaptiveSet::from_sorted(domain, Vec<u8>)`, strict
//! * `contains_u64`, `count_below` and `intersection_count` on both
//!   `AdaptiveSet` and `Set`
//!
//! ```text
//! cargo test --manifest-path crates/sultanset/Cargo.toml \
//!     --test api_contract
//! ```

use sultanset::adaptive::{Layout, Options};
use sultanset::{AdaptiveSet, Count, Domain, Error, Rule, Set};

type Check = Result<(), Error>;

const LAYOUTS: [Layout; 6] = [
    Layout::Packed,
    Layout::Projected,
    Layout::MaskedList,
    Layout::Dense,
    Layout::MaskedExceptions,
    Layout::DenseExceptions,
];

fn n(value: u64) -> Count {
    Count::from(value)
}

fn big(value: u128) -> Count {
    Count::from_u128(value)
}

/// Fixed-width big-endian key of `len` bytes.
fn key(len: usize, value: u128) -> Vec<u8> {
    let mut bytes = vec![0; len.max(16)];
    let at = bytes.len() - 16;
    bytes[at..].copy_from_slice(&value.to_be_bytes());
    let cut = bytes.len() - len;
    assert!(
        bytes[..cut].iter().all(|&b| b == 0),
        "{value} needs more than {len} bytes"
    );
    bytes.split_off(cut)
}

fn ones(key: &[u8]) -> u32 {
    key.iter().map(|b| b.count_ones()).sum()
}

fn err<T>(result: Result<T, Error>) -> Error {
    match result {
        Ok(_) => panic!("expected an error"),
        Err(error) => error,
    }
}

/// The default import plus every layout that 0.2.0 can force for this input.
fn every_layout(domain: Domain, sorted: &[u8]) -> Vec<AdaptiveSet> {
    let mut sets = vec![AdaptiveSet::from_sorted(domain, sorted.to_vec()).expect("default import")];
    for layout in LAYOUTS {
        let options = Options {
            force: Some(layout),
            max_bytes: 1 << 26,
            ..Default::default()
        };
        match AdaptiveSet::from_sorted_bytes(domain, sorted.to_vec(), options) {
            Ok(set) => {
                assert_eq!(set.layout(), layout);
                sets.push(set);
            }
            Err(error) => assert_eq!(
                error,
                Error::Capacity,
                "{layout:?} refused for another reason"
            ),
        }
    }
    assert!(sets.len() >= 2, "the packed layout is always feasible");
    sets
}

// Exercise 1: [7, 2, 7] in [0, 10).

#[test]
fn first_exercise_with_plain_integers() -> Check {
    let d = Domain::with_len(64, 10u64)?;
    let set = AdaptiveSet::from_u64(d, [7u64, 2, 7])?;

    assert_eq!(set.cardinality(), &n(2), "duplicates collapse");
    assert!(set.contains_u64(7)? && set.contains_u64(2)?);
    assert!(!set.contains_u64(0)? && !set.contains_u64(3)? && !set.contains_u64(9)?);

    // Half-open windows: [2, 7) holds 2 only.
    assert!(set.members(n(2)..n(7))?.eq([key(8, 2)]));
    assert_eq!(
        set.count_below(7u64)?,
        n(1),
        "a present endpoint is excluded"
    );
    assert_eq!(set.count_below(8u64)?, n(2));
    assert_eq!(set.count_below(0u64)?, n(0));
    assert_eq!(set.select(1u64), Some(key(8, 7)));
    assert_eq!(set.select(2u64), None);

    // Ten is a valid endpoint and an invalid key.
    assert_eq!(set.count_below(10u64)?, n(2));
    assert_eq!(set.contains_u64(10), Err(Error::OutOfDomain));
    assert_eq!(
        err(AdaptiveSet::from_u64(d, [2u64, 10])),
        Error::OutOfDomain
    );
    assert!(set.count_below(11u64).is_err());
    assert_eq!(
        set.count_below(11u64),
        set.rank(11u64),
        "same refusal as rank"
    );
    assert!(set.contains_u64(u64::MAX).is_err());

    let other = AdaptiveSet::from_u64(d, [9u64, 7, 0])?;
    assert_eq!(set.intersection_count(&other)?, n(1));
    assert_eq!(other.intersection_count(&set)?, n(1));
    assert_eq!(set.intersection_count(&set)?, n(2));

    let complement = set.to_packed(2)?.complement();
    assert_eq!(complement.cardinality(), &n(8));
    assert_eq!(set.intersection_count(&complement)?, n(0));
    assert!(complement.contains_u64(3)? && !complement.contains_u64(7)?);
    assert_eq!(complement.count_below(7u64)?, n(6));
    Ok(())
}

#[test]
fn three_constructors_build_the_same_set() -> Check {
    let d = Domain::with_len(64, 10u64)?;
    let sorted = [key(8, 2), key(8, 7)].concat();
    let strict = AdaptiveSet::from_sorted(d, sorted.clone())?;
    let integers = AdaptiveSet::from_u64(d, vec![7u64, 2, 7].into_iter().rev())?;
    let keys = AdaptiveSet::from_keys(d, [key(8, 7), key(8, 2), key(8, 7)])?;
    for set in [&integers, &keys] {
        assert!(set.iter().eq(strict.iter()));
        assert_eq!(set.cardinality(), strict.cardinality());
        assert_eq!(set.to_sorted_bytes(2)?, sorted);
    }
    // Borrowed keys, array keys and slices from an iterator adapter.
    let owned = vec![key(8, 7), key(8, 2)];
    assert!(AdaptiveSet::from_keys(d, &owned)?.iter().eq(strict.iter()));
    assert!(
        AdaptiveSet::from_keys(d, owned.iter().map(Vec::as_slice))?
            .iter()
            .eq(strict.iter())
    );
    assert!(
        AdaptiveSet::from_keys(d, [7u64.to_be_bytes(), 2u64.to_be_bytes()])?
            .iter()
            .eq(strict.iter())
    );
    // Ranges and other lazy sources work without a temporary vector.
    let range = AdaptiveSet::from_u64(d, (0..10u64).filter(|v| v % 5 == 2))?;
    assert!(range.iter().eq(strict.iter()));
    Ok(())
}

#[test]
fn strict_sorted_import_rejects_what_the_others_repair() -> Check {
    let d = Domain::with_len(64, 10u64)?;
    let cases = [
        ([key(8, 7), key(8, 2)].concat(), Error::UnsortedKeys),
        ([key(8, 7), key(8, 7)].concat(), Error::UnsortedKeys),
        ([key(8, 2), key(8, 10)].concat(), Error::OutOfDomain),
        (key(8, 2)[..7].to_vec(), Error::WrongLength),
        ([key(8, 2), vec![0; 3]].concat(), Error::WrongLength),
    ];
    for (bytes, expected) in cases {
        assert_eq!(err(AdaptiveSet::from_sorted(d, bytes.clone())), expected);
        assert_eq!(
            err(Set::from_sorted_bytes(d, bytes)),
            expected,
            "same as 0.2.0"
        );
    }
    // The unordered constructors sort and deduplicate the first two cases.
    assert_eq!(
        AdaptiveSet::from_keys(d, [key(8, 7), key(8, 2)])?.cardinality(),
        &n(2)
    );
    assert_eq!(AdaptiveSet::from_u64(d, [7u64, 7])?.cardinality(), &n(1));
    Ok(())
}

#[test]
fn empty_sets() -> Check {
    let d = Domain::with_len(72, 10u64)?;
    let none: [Vec<u8>; 0] = [];
    let sets = [
        AdaptiveSet::from_u64(d, std::iter::empty::<u64>())?,
        AdaptiveSet::from_keys(d, none)?,
        AdaptiveSet::from_sorted(d, Vec::new())?,
    ];
    let stock = AdaptiveSet::from_u64(d, [3u64])?;
    for set in &sets {
        assert_eq!(set.cardinality(), &n(0));
        assert!(!set.contains_u64(0)?);
        assert_eq!(set.count_below(10u64)?, n(0));
        assert_eq!(set.select(0u64), None);
        assert_eq!(set.intersection_count(&stock)?, n(0));
        assert_eq!(stock.intersection_count(set)?, n(0));
        assert_eq!(set.intersection_count(&Set::rule(d, Rule::Full)?)?, n(0));
    }
    // A declared length of zero has no valid key and one valid endpoint.
    let nothing = Domain::with_len(8, 0u64)?;
    let set = AdaptiveSet::from_u64(nothing, std::iter::empty::<u64>())?;
    assert_eq!(set.count_below(0u64)?, n(0));
    assert!(set.contains_u64(0).is_err());
    assert!(AdaptiveSet::from_u64(nothing, [0u64]).is_err());
    Ok(())
}

#[test]
fn integers_are_never_truncated_to_the_width() -> Check {
    let byte = Domain::new(8)?;
    let set = AdaptiveSet::from_u64(byte, [255u64, 0])?;
    assert!(set.contains_u64(255)? && set.contains_u64(0)?);
    // 256 must not wrap to the member 0.
    assert!(set.contains_u64(256).is_err());
    assert!(AdaptiveSet::from_u64(byte, [256u64]).is_err());
    assert!(Set::packed(byte, &[[0u8]])?.contains_u64(256).is_err());

    // Nine bits occupy two bytes. The padding bits stay zero.
    let odd = Domain::with_len(9, 300u64)?;
    let set = AdaptiveSet::from_u64(odd, [299u64, 256, 7])?;
    assert_eq!(set.to_sorted_bytes(3)?, [0, 7, 1, 0, 1, 43]);
    assert_eq!(set.contains_u64(300), Err(Error::OutOfDomain));
    assert!(set.contains_u64(512).is_err() && set.contains_u64(1 << 40).is_err());
    let padded = [[0xfeu8, 0x00]];
    assert_eq!(
        err(AdaptiveSet::from_keys(odd, padded)),
        err(Set::packed(odd, &padded))
    );
    assert_eq!(
        err(AdaptiveSet::from_keys(odd, [[7u8]])),
        Error::WrongLength
    );
    assert_eq!(
        err(AdaptiveSet::from_keys(odd, [[0u8, 0, 7]])),
        Error::WrongLength
    );

    // A wide domain zero-extends every u64.
    let wide = Domain::new(1024)?;
    let set = AdaptiveSet::from_u64(wide, [u64::MAX, 0])?;
    assert!(set.contains_u64(u64::MAX)? && !set.contains_u64(u64::MAX - 1)?);
    assert_eq!(set.select(1u64), Some(key(128, u64::MAX as u128)));
    Ok(())
}

// Every end in a small clipped domain, against a brute-force count.

#[test]
fn count_below_matches_a_scan_at_every_endpoint() -> Check {
    let d = Domain::with_len(9, 300u64)?;
    let values: Vec<u64> = (0..300u64).filter(|v| v * v % 7 < 3 || *v == 299).collect();
    let sorted: Vec<u8> = values.iter().flat_map(|&v| key(2, v as u128)).collect();
    let parity = Set::rule(d, Rule::OddParity)?;
    let packed = Set::from_sorted_bytes(d, sorted.clone())?;
    let complement = packed.complement();
    let layouts = every_layout(d, &sorted);
    for end in 0..=300u64 {
        let below = values.iter().filter(|&&v| v < end).count() as u64;
        let odd = (0..end).filter(|v| v.count_ones() % 2 == 1).count() as u64;
        for set in &layouts {
            assert_eq!(
                set.count_below(end)?,
                n(below),
                "{:?} at {end}",
                set.layout()
            );
        }
        assert_eq!(packed.count_below(end)?, n(below));
        assert_eq!(complement.count_below(end)?, n(end - below));
        assert_eq!(parity.count_below(end)?, n(odd), "parity at {end}");
        if end < 300 {
            let present = values.binary_search(&end).is_ok();
            for set in &layouts {
                assert_eq!(set.contains_u64(end)?, present);
            }
            assert_eq!(packed.contains_u64(end)?, present);
            assert_eq!(complement.contains_u64(end)?, !present);
            assert_eq!(parity.contains_u64(end)?, end.count_ones() % 2 == 1);
        }
    }
    let odd_members = values.iter().filter(|v| v.count_ones() % 2 == 1).count() as u64;
    for set in &layouts {
        assert_eq!(set.intersection_count(&parity)?, n(odd_members));
        assert_eq!(set.intersection_count(&complement)?, n(0));
        assert!(set.count_below(301u64).is_err());
    }
    Ok(())
}

// Parity counts set bits. It is not the set of odd integers.

#[test]
fn odd_parity_counts_set_bits() -> Check {
    let d = Domain::with_len(64, 10u64)?;
    let parity = Set::rule(d, Rule::OddParity)?;
    let members: Vec<u64> = (0..10)
        .filter(|&v| parity.contains_u64(v).unwrap())
        .collect();
    assert_eq!(members, [1, 2, 4, 7, 8]);
    assert!(!parity.contains_u64(3)? && !parity.contains_u64(5)? && !parity.contains_u64(9)?);
    assert_eq!(parity.cardinality(), &n(5));
    assert_eq!(parity.count_below(8u64)?, n(4));
    assert_eq!(parity.count_below(10u64)?, n(5));
    assert_eq!(parity.contains_u64(10), Err(Error::OutOfDomain));

    let stock = AdaptiveSet::from_u64(d, [7u64, 2, 7])?;
    assert_eq!(stock.intersection_count(&parity)?, n(2));
    let threes = AdaptiveSet::from_u64(d, [3u64, 5, 6, 9])?;
    assert_eq!(
        threes.intersection_count(&parity)?,
        n(0),
        "odd integers with two bits set"
    );
    assert_eq!(parity.intersection_count(&stock.to_packed(2)?)?, n(2));

    let full = Set::rule(Domain::new(64)?, Rule::OddParity)?;
    assert!(!full.contains_u64(u64::MAX)? && full.contains_u64(u64::MAX - 1)?);
    assert_eq!(full.count_below(u64::MAX)?, n(1 << 63));
    assert_eq!(full.cardinality(), &n(1 << 63));
    Ok(())
}

// A positional round trip on a clipped 72-bit domain.

const LENGTH_72: u128 = (1 << 71) + 12_345;

fn values_72() -> Vec<u128> {
    let base = 1u128 << 68;
    let mut values = vec![5, u64::MAX as u128];
    values.extend((0..1000u128).map(|i| base + i * i * 31 + i));
    values.push(LENGTH_72 - 1);
    values
}

#[test]
fn positional_round_trip_on_a_clipped_72_bit_domain() -> Check {
    let d = Domain::with_len(72, big(LENGTH_72))?;
    assert_eq!(d.byte_len(), 9);
    let values = values_72();
    let keys: Vec<Vec<u8>> = values.iter().map(|&v| key(9, v)).collect();
    let total = keys.len() as u64;
    assert_eq!(total, 1003);

    // Unordered import with one duplicate equals the strict import.
    let mut shuffled: Vec<Vec<u8>> = keys.iter().rev().cloned().collect();
    shuffled.rotate_left(337);
    shuffled.push(keys[500].clone());
    let imported = AdaptiveSet::from_keys(d, &shuffled)?;
    assert_eq!(imported.cardinality(), &n(total));
    assert!(imported.iter().eq(keys.iter().cloned()));

    let other_keys: Vec<Vec<u8>> = keys
        .iter()
        .step_by(3)
        .cloned()
        .chain([key(9, 6), key(9, (1 << 68) + 1), key(9, LENGTH_72 - 2)])
        .collect();
    let shared = n(335);
    let other_adaptive = AdaptiveSet::from_keys(d, &other_keys)?;
    let other_packed = Set::packed(d, &other_keys)?;
    let parity = Set::rule(d, Rule::OddParity)?;
    let odd = n(keys.iter().filter(|k| ones(k) % 2 == 1).count() as u64);

    let mut layouts = every_layout(d, &keys.concat());
    layouts.push(imported);
    for set in &layouts {
        let layout = set.layout();
        assert_eq!(set.cardinality(), &n(total), "{layout:?}");
        for (i, expected) in keys.iter().enumerate() {
            let member = set.select(i as u64).expect("index below the count");
            assert_eq!(&member, expected, "{layout:?} select {i}");
            let end = Count::from_be_bytes(d, &member)?;
            assert_eq!(
                set.count_below(end)?,
                n(i as u64),
                "{layout:?} rank(select({i}))"
            );
        }
        assert_eq!(set.select(total), None);
        assert_eq!(set.count_below(big(values[1001] + 1))?, n(1002));

        // The length is a valid endpoint and an invalid key.
        assert_eq!(set.count_below(big(LENGTH_72))?, n(total));
        assert_eq!(set.count_below(big(LENGTH_72 - 1))?, n(total - 1));
        assert!(set.count_below(big(LENGTH_72 + 1)).is_err());
        assert_eq!(
            set.contains_bytes(&key(9, LENGTH_72)),
            Err(Error::OutOfDomain)
        );
        assert!(set.contains_bytes(&key(9, LENGTH_72 - 1))?);

        // u64 probes are zero-extended to nine bytes.
        assert!(set.contains_u64(5)? && set.contains_u64(u64::MAX)?);
        assert!(!set.contains_u64(6)? && !set.contains_u64(u64::MAX - 1)?);

        // From a member through the end of the domain.
        let start = Count::from_be_bytes(d, &keys[990])?;
        assert!(
            set.members(start..d.length())?
                .eq(keys[990..].iter().cloned())
        );

        // One name for adaptive, packed and symbolic operands.
        assert_eq!(
            set.intersection_count(&other_adaptive)?,
            shared,
            "{layout:?}"
        );
        assert_eq!(
            other_adaptive.intersection_count(set)?,
            shared,
            "{layout:?}"
        );
        assert_eq!(set.intersection_count(&other_packed)?, shared, "{layout:?}");
        assert_eq!(set.intersection_count(&parity)?, odd, "{layout:?}");
        for peer in &layouts {
            assert_eq!(set.intersection_count(peer)?, n(total));
        }
    }
    assert_eq!(
        err(AdaptiveSet::from_keys(d, [key(9, LENGTH_72)])),
        Error::OutOfDomain
    );
    assert_eq!(
        err(AdaptiveSet::from_sorted(d, key(9, LENGTH_72))),
        Error::OutOfDomain
    );
    Ok(())
}

// A clipped 128-bit domain.

#[test]
fn clipped_128_bit_domain() -> Check {
    let length = (1u128 << 120) + 17;
    let b = 1u128 << 112;
    let d = Domain::with_len(128, big(length))?;
    let set = AdaptiveSet::from_keys(d, [b + 7, b + 2, b + 7, length - 1].map(|v| key(16, v)))?;
    assert_eq!(set.cardinality(), &n(3));
    assert_eq!(set.count_below(big(b + 7))?, n(1));
    assert_eq!(set.count_below(big(b + 8))?, n(2));
    assert_eq!(set.count_below(big(length - 1))?, n(2));
    assert_eq!(set.count_below(big(length))?, n(3));
    assert!(set.count_below(big(length + 1)).is_err());
    assert!(set.count_below(big(u128::MAX)).is_err());
    assert_eq!(set.select(2u64), Some(key(16, length - 1)));
    assert!(!set.contains_u64(7)?, "b + 7 is not 7");
    assert_eq!(
        err(AdaptiveSet::from_keys(d, [key(16, length)])),
        Error::OutOfDomain
    );

    // The same call counts against an inventory and against rules.
    let inventory = AdaptiveSet::from_keys(d, [b + 2, length - 1, 5].map(|v| key(16, v)))?;
    assert_eq!(set.intersection_count(&inventory)?, n(2));
    let odd_integers = Set::rule(d, Rule::Bit(127))?;
    assert_eq!(set.intersection_count(&odd_integers)?, n(1));
    let parity = Set::rule(d, Rule::OddParity)?;
    assert_eq!(
        set.intersection_count(&parity)?,
        n(0),
        "all three have an even bit count"
    );
    assert_eq!(inventory.intersection_count(&parity)?, n(0));
    let one_bit = AdaptiveSet::from_keys(d, [b, b + 3, 1u128 << 120].map(|v| key(16, v)))?;
    assert_eq!(one_bit.intersection_count(&parity)?, n(3));

    // Parity in the clipped domain. Below an even end exactly half qualify.
    // The last address 2^120 + 16 has two bits set.
    assert_eq!(parity.cardinality(), &big((1 << 119) + 8));
    assert_eq!(parity.count_below(big(length))?, big((1 << 119) + 8));
    assert_eq!(parity.count_below(big(length - 1))?, big((1 << 119) + 8));
    assert_eq!(parity.count_below(big(1 << 120))?, big(1 << 119));
    assert_eq!(
        parity.count_below(big((1 << 120) + 1))?,
        big((1 << 119) + 1)
    );
    assert_eq!(parity.count_below(big(1 << 64))?, big(1 << 63));
    assert!(parity.count_below(big(length + 1)).is_err());
    assert!(parity.contains_u64(7)? && !parity.contains_u64(3)?);
    assert!(!parity.contains_u64(u64::MAX)? && parity.contains_u64(u64::MAX - 1)?);
    Ok(())
}

// Paging through 1,024-bit keys with an outlier.

fn key_1024(value: u64) -> [u8; 128] {
    let mut bytes = [0; 128];
    bytes[120..].copy_from_slice(&value.to_be_bytes());
    bytes
}

fn power_1024(domain: Domain, exponent: usize) -> Count {
    let mut bytes = [0u8; 128];
    bytes[127 - exponent / 8] = 1 << (exponent % 8);
    Count::from_be_bytes(domain, &bytes).expect("below the domain length")
}

#[test]
fn paging_1024_bit_keys_with_an_outlier() -> Check {
    const COUNT: u64 = 100_000;
    let d = Domain::new(1024)?;
    // 7,919 is coprime to 100,000, so this visits every value once.
    let mut keys: Vec<[u8; 128]> = (0..COUNT)
        .map(|i| key_1024((i * 7_919 + 13) % COUNT))
        .collect();
    keys.push([0xff; 128]);
    keys.push(key_1024(4_242));
    let set = AdaptiveSet::from_keys(d, &keys)?;
    drop(keys);

    assert_eq!(set.cardinality(), &n(COUNT + 1));
    assert!(set.contains_u64(0)? && set.contains_u64(COUNT - 1)?);
    assert!(!set.contains_u64(COUNT)? && !set.contains_u64(u64::MAX)?);
    assert!(set.contains_bytes(&[0xff; 128])?);

    assert_eq!(
        set.intersection_count(&Set::rule(d, Rule::Bit(1023))?)?,
        n(50_001)
    );
    let odd_bits = (0..COUNT).filter(|v| v.count_ones() % 2 == 1).count() as u64;
    assert_eq!(
        set.intersection_count(&Set::rule(d, Rule::OddParity)?)?,
        n(odd_bits),
        "the all-ones outlier has 1,024 bits set"
    );

    // The last ten by index and by range.
    let mut last: Vec<Vec<u8>> = (COUNT - 9..COUNT).map(|v| key_1024(v).to_vec()).collect();
    last.push(vec![0xff; 128]);
    let by_index: Vec<Vec<u8>> = (COUNT - 9..=COUNT)
        .map(|i| set.select(i).unwrap())
        .collect();
    assert_eq!(by_index, last);
    assert!(
        set.members(n(COUNT - 9)..d.length())?
            .eq(last.iter().cloned())
    );
    assert_eq!(set.select(COUNT + 1), None);

    assert_eq!(set.count_below(COUNT)?, n(COUNT));
    assert_eq!(set.count_below(power_1024(d, 1023))?, n(COUNT));
    assert_eq!(set.count_below(d.length())?, n(COUNT + 1));
    let outlier = Count::from_be_bytes(d, &[0xff; 128])?;
    assert_eq!(
        set.count_below(outlier)?,
        n(COUNT),
        "the last address is excluded"
    );

    let integers = AdaptiveSet::from_u64(d, 0..COUNT)?;
    assert_eq!(integers.cardinality(), &n(COUNT));
    assert_eq!(set.intersection_count(&integers)?, n(COUNT));
    assert_eq!(integers.intersection_count(&set)?, n(COUNT));
    assert!(integers.iter().eq(set.iter().take(COUNT as usize)));
    Ok(())
}

#[test]
fn full_1024_bit_parity() -> Check {
    let d = Domain::new(1024)?;
    let parity = Set::rule(d, Rule::OddParity)?;
    assert_eq!(parity.cardinality(), &power_1024(d, 1023));
    assert_eq!(parity.cardinality().try_u64(), Err(Error::CountOverflow));
    assert_eq!(parity.count_below(d.length())?, power_1024(d, 1023));
    assert_eq!(
        parity.count_below(power_1024(d, 1023))?,
        power_1024(d, 1022)
    );
    assert_eq!(parity.count_below(power_1024(d, 64))?, n(1 << 63));
    for (end, below) in [
        (0u64, 0u64),
        (1, 0),
        (2, 1),
        (3, 2),
        (4, 2),
        (8, 4),
        (20, 10),
    ] {
        assert_eq!(parity.count_below(end)?, n(below), "below {end}");
    }
    assert!(parity.contains_u64(1)? && parity.contains_u64(7)?);
    assert!(!parity.contains_u64(0)? && !parity.contains_u64(3)?);
    assert!(!parity.contains_bytes(&[0xff; 128])?);

    let finite = AdaptiveSet::from_u64(d, [1u64, 2, 3, 4, 7, 8, 11, 12])?;
    assert_eq!(finite.intersection_count(&parity)?, n(6));
    assert_eq!(parity.intersection_count(&finite.to_packed(8)?)?, n(6));
    assert_eq!(
        parity.intersection_count(&parity.complement())?.try_u64(),
        Ok(0),
        "disjoint symbolic halves"
    );
    Ok(())
}

// Mismatched domains fail before any counting.

#[test]
fn mismatched_domains_are_refused() -> Check {
    let home = Domain::with_len(64, 10u64)?;
    let set = AdaptiveSet::from_u64(home, [2u64, 7])?;
    let packed = set.to_packed(2)?;
    let others = [
        Domain::with_len(64, 11u64)?,
        Domain::new(64)?,
        Domain::with_len(72, 10u64)?,
        Domain::with_len(63, 10u64)?,
    ];
    for other in others {
        let adaptive = AdaptiveSet::from_u64(other, [2u64, 7])?;
        let list = adaptive.to_packed(2)?;
        let rule = Set::rule(other, Rule::OddParity)?;
        assert_eq!(set.intersection_count(&adaptive), Err(Error::WrongDomain));
        assert_eq!(adaptive.intersection_count(&set), Err(Error::WrongDomain));
        assert_eq!(set.intersection_count(&list), Err(Error::WrongDomain));
        assert_eq!(set.intersection_count(&rule), Err(Error::WrongDomain));
        assert_eq!(packed.intersection_count(&list), Err(Error::WrongDomain));
        assert_eq!(packed.intersection_count(&rule), Err(Error::WrongDomain));
    }
    // Equal width and length from different constructors is the same domain.
    let same = AdaptiveSet::from_keys(Domain::with_len(64, 10u64)?, [key(8, 7)])?;
    assert_eq!(set.intersection_count(&same)?, n(1));
    Ok(())
}

// Set answers the same three questions, through edits and complements.

#[test]
fn sets_answer_the_same_questions() -> Check {
    let d = Domain::with_len(64, 10u64)?;
    let mut list = Set::packed(d, &[key(8, 7), key(8, 2), key(8, 7)])?;
    assert!(list.contains_u64(7)? && !list.contains_u64(3)?);
    assert_eq!(list.contains_u64(10), Err(Error::OutOfDomain));
    assert_eq!(list.count_below(7u64)?, n(1));
    assert_eq!(list.count_below(10u64)?, n(2));
    assert!(list.count_below(11u64).is_err());
    assert_eq!(list.count_below(11u64), list.rank(11u64));
    assert_eq!(
        list.intersection_count(&Set::packed(d, &[key(8, 7), key(8, 9)])?)?,
        n(1)
    );

    list.insert(&key(8, 9))?;
    list.remove(&key(8, 2))?;
    assert!(list.contains_u64(9)? && !list.contains_u64(2)?);
    assert_eq!(list.count_below(9u64)?, n(1));
    assert_eq!(list.count_below(10u64)?, n(2));

    let mut rule = Set::rule(d, Rule::OddParity)?;
    rule.toggle(&key(8, 3))?;
    rule.toggle(&key(8, 8))?;
    // {1, 2, 3, 4, 7}
    for end in 0..=10u64 {
        let scan = (0..end).filter(|&v| rule.contains_u64(v).unwrap()).count() as u64;
        assert_eq!(rule.count_below(end)?, n(scan), "edited rule below {end}");
        assert_eq!(rule.count_below(end)?, rule.rank(end)?);
    }
    assert!(rule.contains_u64(3)? && !rule.contains_u64(8)?);
    assert_eq!(rule.count_below(10u64)?, n(5));
    let stock = AdaptiveSet::from_u64(d, [3u64, 8, 9])?;
    assert_eq!(stock.intersection_count(&rule)?, n(1));
    assert_eq!(stock.intersection_count(&rule.complement())?, n(2));
    Ok(())
}

// The reverse pair. If `Set::intersection_count` deliberately accepts only
// another `Set`, delete this test and record the asymmetry in the M7 notes.

#[test]
fn a_set_counts_against_an_adaptive_set() -> Check {
    let d = Domain::with_len(64, 10u64)?;
    let adaptive = AdaptiveSet::from_u64(d, [7u64, 2, 7])?;
    let list = Set::packed(d, &[key(8, 7), key(8, 9)])?;
    let parity = Set::rule(d, Rule::OddParity)?;
    assert_eq!(list.intersection_count(&adaptive)?, n(1));
    assert_eq!(parity.intersection_count(&adaptive)?, n(2));
    assert_eq!(parity.complement().intersection_count(&adaptive)?, n(0));
    let foreign = AdaptiveSet::from_u64(Domain::with_len(64, 11u64)?, [7u64])?;
    assert_eq!(list.intersection_count(&foreign), Err(Error::WrongDomain));
    assert_eq!(parity.intersection_count(&foreign), Err(Error::WrongDomain));
    Ok(())
}
