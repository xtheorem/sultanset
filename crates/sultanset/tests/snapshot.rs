#![cfg(feature = "snapshots")]
use sultanset::{
    Domain, Order, Rule, Set,
    snapshot::{Limits, SnapshotError::*, decode, encode},
};

fn save(set: &Set) -> Vec<u8> {
    encode(set, Limits::default()).unwrap()
}
fn roundtrip(set: &Set) -> Set {
    let bytes = save(set);
    let restored = decode(&bytes, Limits::default()).unwrap();
    assert_eq!(set.domain(), restored.domain());
    assert_eq!(set.cardinality(), restored.cardinality());
    assert_eq!(save(&restored), bytes);
    restored
}

#[test]
fn every_small_set_with_edits_and_short_domains() {
    for len in 0..=8u64 {
        let d = Domain::with_len(3, len).unwrap();
        for mask in 0..1u16 << len {
            let keys: Vec<_> = (0..len).filter(|i| mask & (1 << i) != 0).collect();
            let mut rule = Set::symbolic(d, Rule::Bit(2), Order::Custom(&[2, 0, 1])).unwrap();
            let list = Set::diagram(
                d,
                &keys.iter().map(|&k| [k as u8]).collect::<Vec<_>>(),
                Order::Custom(&[1, 2, 0]),
            )
            .unwrap();
            for i in 0..len {
                rule.assign_u64(i, keys.contains(&i)).unwrap();
            }
            for mut s in [Set::from_u64(d, &keys).unwrap(), rule, list] {
                assert_eq!(roundtrip(&s).to_u64_vec(8).unwrap(), keys);
                s.invert();
                if len != 0 {
                    s.toggle(&[0]).unwrap();
                }
                let expected: Vec<_> = (0..len).filter(|i| keys.contains(i) == (*i == 0)).collect();
                let mut copy = roundtrip(&s);
                assert_eq!(copy.to_u64_vec(8).unwrap(), expected);
                for t in 0..=len {
                    assert_eq!(
                        copy.rank(t).unwrap().try_usize(),
                        Ok(expected.partition_point(|&x| x < t))
                    );
                }
                if len != 0 {
                    copy.toggle(&[0]).unwrap();
                    assert_ne!(s.contains_bytes(&[0]), copy.contains_bytes(&[0]));
                }
            }
        }
    }
}

#[test]
fn packed_boundaries_at_every_width() {
    for width in 1..=1024 {
        let d = Domain::new(width).unwrap();
        let zero = vec![0u8; d.byte_len()];
        let mut one = zero.clone();
        *one.last_mut().unwrap() = 1;
        let mut max = vec![255u8; d.byte_len()];
        max[0] >>= d.byte_len() * 8 - width;
        let mut keys = vec![zero, one, max];
        keys.dedup();
        let s = Set::packed(d, &keys).unwrap();
        let copy = roundtrip(&s);
        assert_eq!(copy.collect_members(d.all(), 3).unwrap(), keys);
        assert_eq!(
            roundtrip(&s.complement())
                .complement()
                .collect_members(d.all(), 3)
                .unwrap(),
            keys
        );
    }
}

#[test]
fn wide_structures_and_combined_diagrams() {
    for w in [256, 512, 1024] {
        let d = Domain::new(w).unwrap();
        let high = Set::rule(d, Rule::Bit(0)).unwrap();
        for rule in [Rule::Empty, Rule::Full, Rule::OddParity, Rule::EqualHalves] {
            let mut s = Set::rule(d, rule).unwrap();
            assert_eq!(save(&s).len(), 18);
            s.toggle(&vec![255; w / 8]).unwrap();
            s.assign_u64(3, true).unwrap();
            let copy = roundtrip(&s);
            assert_eq!(
                copy.contains_bytes(&vec![255; w / 8]),
                s.contains_bytes(&vec![255; w / 8])
            );
            assert!(
                copy.symmetric_difference(&s)
                    .unwrap()
                    .cardinality()
                    .try_usize()
                    == Ok(0)
            );
        }
        let mut both = high
            .intersection(&Set::rule(d, Rule::EqualHalves).unwrap())
            .unwrap();
        both.assign_u64(1, true).unwrap();
        let copy = roundtrip(&both);
        assert_eq!(copy.select(0), both.select(0));
        assert_eq!(
            copy.symmetric_difference(&both)
                .unwrap()
                .cardinality()
                .try_usize(),
            Ok(0)
        );
        let keys: Vec<_> = (0..512u64)
            .map(|x| {
                let mut k = vec![0x55; w / 8];
                k[w / 8 - 8..].copy_from_slice(&(x << 24).to_be_bytes());
                k
            })
            .collect();
        let list = Set::packed(d, &keys).unwrap();
        assert!(save(&list).len() < keys.len() * 3);
        assert_eq!(
            roundtrip(&list).collect_members(d.all(), 512).unwrap(),
            keys
        );
    }
    for w in [5usize, 6] {
        let d = Domain::with_len(w, 27).unwrap();
        let a = Set::rule(d, Rule::Bit(1)).unwrap();
        let b = Set::rule(d, Rule::OddParity).unwrap();
        let mut s = a.difference(&b).unwrap().complement();
        s.assign_u64(1, false).unwrap();
        let copy = roundtrip(&s);
        let expected: Vec<_> = (0..27u64)
            .filter(|x| *x != 1 && (x & (1 << (w - 2)) == 0 || x.count_ones() % 2 == 1))
            .collect();
        assert_eq!(copy.to_u64_vec(27).unwrap(), expected);
    }
}

// Refresh the checksum after damage to exercise the structural checks.
fn sealed(body: &[u8]) -> Vec<u8> {
    let mut out = body.to_vec();
    out.extend(crc32fast::hash(body).to_be_bytes());
    out
}
fn reject(bytes: &[u8]) {
    assert!(decode(bytes, Limits::default()).is_err());
}

#[test]
fn partial_wide_endpoint_and_frozen_edits() {
    let full = Domain::new(1024).unwrap();
    let end = sultanset::Count::from_be_bytes(full, &[255; 128]).unwrap();
    let d = Domain::with_len(1024, end.clone()).unwrap();
    let mut s = Set::rule(d, Rule::Full).unwrap();
    let bytes = save(&s);
    s.assign_u64(0, false).unwrap();
    let copy = decode(&bytes, Limits::default()).unwrap();
    assert_eq!(copy.cardinality(), &end);
    assert_eq!(copy.select(0), Some(vec![0; 128]));
    assert_ne!(s.cardinality(), copy.cardinality());
    assert!(copy.contains_bytes(&[255; 128]).is_err());
    let mut clipped = Set::from_u64(d, &[1, 2, 3]).unwrap().complement();
    clipped.assign_u64(3, true).unwrap();
    assert_eq!(roundtrip(&clipped).select(1).unwrap()[127], 3);
}

#[test]
fn resealed_mutations_never_publish_inconsistent_counts() {
    let d = Domain::with_len(7, 109).unwrap();
    let a = Set::rule(d, Rule::OddParity).unwrap();
    let b = Set::rule(d, Rule::Bit(0)).unwrap();
    let mut set = a.union(&b).unwrap();
    set.toggle(&[24]).unwrap();
    let frame = save(&set);
    let body = &frame[..frame.len() - 4];
    for i in 0..body.len() {
        for bit in 0..8 {
            let mut corrupt = body.to_vec();
            corrupt[i] ^= 1 << bit;
            if let Ok(changed) = decode(&sealed(&corrupt), Limits::default()) {
                // A new, well-formed set can have a valid checksum too.
                let domain = changed.domain();
                if domain.width() <= 8 {
                    let expected = (0..domain.length().try_u64().unwrap())
                        .filter(|&x| changed.contains_bytes(&[x as u8]).unwrap())
                        .count();
                    assert_eq!(changed.cardinality().try_usize(), Ok(expected));
                    assert_eq!(changed.members(domain.all()).unwrap().count(), expected);
                }
            }
        }
    }
}

#[test]
fn golden_frame_and_malformed_keys() {
    let d = Domain::new(8).unwrap();
    let bytes = save(&Set::from_u64(d, &[255, 1, 0]).unwrap());
    // Independently constructed big-endian frame and Python zlib.crc32.
    assert_eq!(
        bytes,
        b"SSNP\x02\0\0\x08\0\0\0\0\0\x03\0\x01\xff\x64\x57\x06\x2e"
    );
    for i in 0..bytes.len() {
        reject(&bytes[..i]);
        let mut changed = bytes.clone();
        changed[i] ^= 1;
        reject(&changed);
    }
    let body = &bytes[..bytes.len() - 4];
    for (i, v) in [
        (0, 0),
        (4, 1),
        (4, 3),
        (5, 8),
        (5, 16),
        (7, 0),
        (7, 7),
        (8, 99),
        (9, 1),
        (10, 255),
        (15, 0),
        (16, 0),
    ] {
        let mut b = body.to_vec();
        b[i] = v;
        reject(&sealed(&b));
    }
    let mut b = body.to_vec();
    b.push(0);
    reject(&sealed(&b));
    let short = save(&Set::from_u64(Domain::with_len(8, 3).unwrap(), &[1, 2]).unwrap());
    let mut b = short[..short.len() - 4].to_vec();
    b[14] = 2;
    reject(&sealed(&b));
    let mut bit = save(&Set::rule(d, Rule::Bit(0)).unwrap());
    bit[15] = 8;
    reject(&sealed(&bit[..16]));
    let list = save(&Set::from_u64(Domain::new(64).unwrap(), &[1, 2, 3]).unwrap());
    for p in [0, 8, 255] {
        let mut b = list[..list.len() - 4].to_vec();
        b[16] = p;
        reject(&sealed(&b));
    }
}

#[test]
fn invalid_graphs_and_budgets() {
    let mut example = Set::rule(Domain::new(1024).unwrap(), Rule::EqualHalves).unwrap();
    example.assign_u64(1, true).unwrap();
    assert_eq!(save(&example).len(), 20);
    assert_eq!(roundtrip(&example).select(1).unwrap()[127], 1);
    let d = Domain::new(8).unwrap();
    let combined = Set::rule(d, Rule::OddParity)
        .unwrap()
        .intersection(&Set::rule(d, Rule::Bit(3)).unwrap())
        .unwrap();
    let bytes = save(&combined);
    let body = &bytes[..bytes.len() - 4];
    for i in 0..body.len() {
        reject(&sealed(&body[..i]));
    }
    for (i, x) in [(14, 255), (18, 255), (23, 2), (27, 2)] {
        let mut b = body.to_vec();
        b[i] = x;
        reject(&sealed(&b));
    }
    let mut b = body.to_vec();
    b.copy_within(20..24, 24);
    reject(&sealed(&b));
    let mut b = body.to_vec();
    b.copy_within(18..28, 28);
    reject(&sealed(&b));
    let mut b = body.to_vec();
    b[18..20].fill(0);
    reject(&sealed(&b));
    let mut b = body.to_vec();
    b[17] += 1;
    b.extend([0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
    reject(&sealed(&b));
    let defaults = Limits::default();
    for lim in [
        Limits {
            max_nodes: 1,
            ..defaults
        },
        Limits {
            max_bytes: bytes.len() - 1,
            ..defaults
        },
        Limits {
            max_visits: 1,
            ..defaults
        },
    ] {
        assert_eq!(encode(&combined, lim), Err(Limit));
        assert_eq!(decode(&bytes, lim).err(), Some(Limit));
    }
    let w = Domain::new(1024).unwrap();
    let list = Set::from_u64(w, &[0, 1, 2]).unwrap();
    let lim = Limits {
        max_key_bytes: 383,
        ..defaults
    };
    assert_eq!(decode(&save(&list), lim).err(), Some(Limit));
    assert_eq!(encode(&list, lim), Err(Limit));
    assert_eq!(
        encode(&Set::rule(w, Rule::EqualHalves).unwrap(), lim)
            .unwrap()
            .len(),
        18
    );
}

#[test]
fn previous_versions_are_refused() {
    let d = Domain::new(6).unwrap();
    let odd = Set::rule(d, Rule::OddParity).unwrap();
    let combined = odd
        .intersection(&Set::rule(d, Rule::Bit(0)).unwrap())
        .unwrap();
    // Version 1 read these levels in paired order.
    for set in [&odd, &combined] {
        let bytes = save(set);
        let mut body = bytes[..bytes.len() - 4].to_vec();
        body[4] = 1;
        assert_eq!(
            decode(&sealed(&body), Limits::default()).err(),
            Some(Version)
        );
    }
}

#[test]
fn orders_have_one_checked_encoding() {
    let d = Domain::new(6).unwrap();
    let levels = [5, 0, 3, 1, 4, 2];
    let custom = |rule| Set::symbolic(d, rule, Order::Custom(&levels)).unwrap();
    let words =
        |levels: &[u16]| -> Vec<u8> { levels.iter().flat_map(|x| x.to_be_bytes()).collect() };
    let combined = custom(Rule::OddParity)
        .difference(&custom(Rule::Bit(2)))
        .unwrap();
    // Offset 14 follows the fixed header. A bit rule stores its index first.
    for (set, at) in [
        (custom(Rule::Bit(2)), 16),
        (custom(Rule::OddParity), 14),
        (custom(Rule::EqualHalves), 14),
        (combined, 14),
    ] {
        let bytes = save(&set);
        let copy = roundtrip(&set);
        assert_eq!(copy.to_u64_vec(64), set.to_u64_vec(64));
        let body = &bytes[..bytes.len() - 4];
        assert_eq!(body[5], 8);
        assert_eq!(body[at], 2);
        assert_eq!(body[at + 1..at + 13], words(&[5, 0, 3, 1, 4, 2]));
        for i in 0..body.len() {
            reject(&sealed(&body[..i]));
        }
        // Repeated, missing or aliased positions are not new custom orders.
        for bad in [
            [5, 0, 3, 1, 4, 4],
            [5, 0, 3, 1, 4, 6],
            [65535, 0, 3, 1, 4, 2],
            [0, 1, 2, 3, 4, 5],
            [0, 3, 1, 4, 2, 5],
        ] {
            let mut b = body.to_vec();
            b[at + 1..at + 13].copy_from_slice(&words(&bad));
            reject(&sealed(&b));
        }
        let mut b = body.to_vec();
        b[at] = 3;
        reject(&sealed(&b));
        // Without the flag, the order bytes belong to nothing.
        let mut b = body.to_vec();
        b[5] = 0;
        reject(&sealed(&b));
        // A redundant default order must be left out.
        let mut b = body.to_vec();
        b.splice(at..at + 13, [u8::from(body[8] == 5)]);
        reject(&sealed(&b));
    }
    // Both short codes are valid where they differ from the default.
    for (set, code) in [
        (Set::symbolic(d, Rule::OddParity, Order::Paired).unwrap(), 1),
        (
            Set::symbolic(d, Rule::EqualHalves, Order::Natural).unwrap(),
            0,
        ),
    ] {
        let bytes = save(&set);
        assert_eq!(bytes.len(), 19);
        assert_eq!(bytes[14], code);
        roundtrip(&set);
    }
    // Paired order is undefined at odd widths and natural at width two.
    for width in [2, 7] {
        let odd = Set::rule(Domain::new(width).unwrap(), Rule::OddParity).unwrap();
        let mut b = save(&odd)[..14].to_vec();
        b[5] = 8;
        b.push(1);
        reject(&sealed(&b));
    }
    // Lists, constants and odd-width equality cannot carry an order.
    for rule in [Rule::Empty, Rule::Full] {
        assert_eq!(save(&custom(rule)).len(), 18);
        let mut b = save(&custom(rule))[..14].to_vec();
        b[5] = 8;
        b.push(1);
        reject(&sealed(&b));
    }
    let mut b = save(&Set::rule(Domain::new(7).unwrap(), Rule::OddParity).unwrap())[..14].to_vec();
    b[8] = 5;
    reject(&sealed(&b));
}

#[test]
fn interleaved_equality_is_budgeted_before_construction() {
    let limits = Limits::default();
    let d = Domain::new(24).unwrap();
    let equal = Set::symbolic(d, Rule::EqualHalves, Order::Natural).unwrap();
    roundtrip(&equal);
    let bytes = save(&equal);
    // One node per state, 3 * (2^12 - 1) in total.
    for (max_nodes, ok) in [(12_285, true), (12_284, false)] {
        let lim = Limits {
            max_nodes,
            ..limits
        };
        assert_eq!(encode(&equal, lim).is_ok(), ok);
        assert_eq!(decode(&bytes, lim).is_ok(), ok);
    }
    // Declaring a wider equality in natural order must not build it.
    for (width, max_nodes) in [(26u16, 65536), (1024, usize::MAX)] {
        let mut b = bytes[..bytes.len() - 4].to_vec();
        b[6..8].copy_from_slice(&width.to_be_bytes());
        let lim = Limits {
            max_nodes,
            max_visits: usize::MAX,
            ..limits
        };
        assert!(decode(&sealed(&b), lim).is_err());
    }
}
