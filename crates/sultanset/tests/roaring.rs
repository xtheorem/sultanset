//! Portable Roaring payloads built by hand, independently of the codec.
#![cfg(feature = "roaring")]
use sultanset::adaptive::{Layout, Options};
use sultanset::roaring::{Error, decode32, decode64, encode32, encode64};
use sultanset::{AdaptiveSet, Domain};

const ANY: usize = usize::MAX;

#[derive(Clone)]
enum Body {
    Array(Vec<u16>),
    Bitmap(Vec<u16>),
    /// First value and length minus one.
    Runs(Vec<(u16, u16)>),
}
use Body::*;

/// Assemble one 32-bit bitmap from the format specification.
fn bitmap(containers: &[(u16, Body)]) -> Vec<u8> {
    let n = containers.len();
    let any_runs = containers.iter().any(|(_, b)| matches!(b, Runs(_)));
    let mut flags = vec![0u8; n.div_ceil(8)];
    let (mut heads, mut bodies) = (Vec::new(), Vec::new());
    for (i, (key, body)) in containers.iter().enumerate() {
        let mut bytes = Vec::new();
        let members = match body {
            Array(values) => {
                bytes.extend(values.iter().flat_map(|v| v.to_le_bytes()));
                values.len()
            }
            Bitmap(values) => {
                bytes.resize(8192, 0);
                for &v in values {
                    bytes[v as usize / 8] |= 1 << (v % 8);
                }
                values.len()
            }
            Runs(runs) => {
                flags[i / 8] |= 1 << (i % 8);
                bytes.extend((runs.len() as u16).to_le_bytes());
                for (first, more) in runs {
                    bytes.extend(first.to_le_bytes());
                    bytes.extend(more.to_le_bytes());
                }
                runs.iter().map(|r| r.1 as usize + 1).sum()
            }
        };
        heads.extend(key.to_le_bytes());
        heads.extend((members.wrapping_sub(1) as u16).to_le_bytes());
        bodies.push(bytes);
    }
    let mut out = if any_runs {
        let mut out = (12347 | (n as u32 - 1) << 16).to_le_bytes().to_vec();
        out.extend(flags);
        out
    } else {
        [12346, n as u32].map(u32::to_le_bytes).concat()
    };
    out.extend(heads);
    if !any_runs || n >= 4 {
        let mut offset = out.len() + 4 * n;
        for body in &bodies {
            out.extend((offset as u32).to_le_bytes());
            offset += body.len();
        }
    }
    out.extend(bodies.concat());
    out
}

fn wide(buckets: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let mut out = (buckets.len() as u64).to_le_bytes().to_vec();
    for (high, bytes) in buckets {
        out.extend(high.to_le_bytes());
        out.extend(bytes);
    }
    out
}

fn set(width: usize, keys: &[u64]) -> AdaptiveSet {
    AdaptiveSet::from_u64(Domain::new(width).unwrap(), keys.iter().copied()).unwrap()
}

fn members(set: &AdaptiveSet) -> Vec<u64> {
    let bytes = |k: Vec<u8>| k.iter().fold(0, |n, &b| n << 8 | u64::from(b));
    set.iter().map(bytes).collect()
}

fn read32(data: &[u8]) -> Result<Vec<u64>, Error> {
    decode32(data, 1 << 20, ANY).map(|s| members(&s))
}

fn read64(data: &[u8]) -> Result<Vec<u64>, Error> {
    decode64(data, 1 << 20, ANY).map(|s| members(&s))
}

/// Four containers of every kind, with both array and bitmap limits.
fn mixed() -> (Vec<(u16, Body)>, Vec<u64>) {
    let array: Vec<u16> = (0..8192).step_by(2).collect();
    let dense: Vec<u16> = (0..8194).step_by(2).collect();
    let runs = vec![(0, 0), (2, 9), (100, 65435)];
    let mut keys: Vec<u64> = array.iter().map(|&v| v.into()).collect();
    keys.extend(dense.iter().map(|&v| 0x1_0000 + u64::from(v)));
    keys.push(0x8000_0000);
    keys.extend((2..12).chain(100..65536).map(|v| 0x8000_0000 + v));
    keys.push(0xffff_ffff);
    let containers = vec![
        (0, Array(array)),
        (1, Bitmap(dense)),
        (0x8000, Runs(runs)),
        (0xffff, Array(vec![0xffff])),
    ];
    (containers, keys)
}

#[test]
fn literal_payloads_match_the_specification() {
    let empty = [58, 48, 0, 0, 0, 0, 0, 0];
    assert_eq!(encode32(&set(32, &[]), 0, 8).unwrap(), empty);
    assert_eq!(read32(&empty), Ok(vec![]));
    assert_eq!(encode64(&set(64, &[]), 0, 8).unwrap(), [0; 8]);
    assert_eq!(read64(&[0; 8]), Ok(vec![]));

    let one = [
        58, 48, 0, 0, 2, 0, 0, 0, // cookie, two containers
        0, 0, 1, 0, 2, 1, 0, 0, // keys 0 and 0x102, two members and one
        24, 0, 0, 0, 28, 0, 0, 0, // offsets
        5, 0, 0x34, 0x12, 0xff, 0xff,
    ];
    let keys = [5, 0x1234, 0x0102_ffff];
    assert_eq!(encode32(&set(32, &keys), 3, one.len()).unwrap(), one);
    assert_eq!(read32(&one), Ok(keys.to_vec()));

    // A lone run of 0x10..=0x1f in container 7, without offsets.
    let run = [59, 48, 0, 0, 1, 7, 0, 15, 0, 1, 0, 0x10, 0, 15, 0];
    assert_eq!(read32(&run), Ok((0x7_0010..0x7_0020).collect()));

    let two = [&[2u8, 0, 0, 0, 0, 0, 0, 0][..], &[1, 0, 0, 0], &one].concat();
    let two = [&two[..], &[0, 0, 0, 0x80], &one].concat();
    let keys: Vec<_> = [1u64 << 32, 0x8000_0000 << 32]
        .iter()
        .flat_map(|high| keys.map(|k| high | k))
        .collect();
    assert_eq!(encode64(&set(64, &keys), 6, two.len()).unwrap(), two);
    assert_eq!(read64(&two), Ok(keys));
}

#[test]
fn every_container_kind_reads_back_with_and_without_offsets() {
    let (containers, keys) = mixed();
    for from in 0..4 {
        let part = &containers[from..];
        let low = u64::from(part[0].0) << 16;
        let expected: Vec<_> = keys.iter().copied().filter(|&k| k >= low).collect();
        let wire = bitmap(part);
        assert_eq!(
            read32(&wire).unwrap(),
            expected,
            "{} containers",
            part.len()
        );
        let high = 0xffff_ffff_0000_0000;
        let lifted: Vec<_> = expected.iter().map(|k| high | k).collect();
        let both = [&expected[..], &lifted].concat();
        assert_eq!(
            read64(&wide(&[(0, wire.clone()), (u32::MAX, wire)])),
            Ok(both)
        );
    }
    // Nine containers use a second flag byte.
    let nine: Vec<_> = (0..9).map(|k| (k, Runs(vec![(k, 1)]))).collect();
    let expected: Vec<_> = (0..9).flat_map(|k| [k * 65537, k * 65537 + 1]).collect();
    assert_eq!(read32(&bitmap(&nine)), Ok(expected));
}

#[test]
fn written_bytes_are_canonical_for_every_layout() {
    let shapes: [Vec<u64>; 7] = [
        vec![0],
        vec![u32::MAX.into()],
        (0..4096).collect(),
        (0..4097).collect(),
        (65_530..200_000).collect(),
        (0..70_000).map(|k| k * 61_357 % (1 << 32)).collect(),
        mixed().1,
    ];
    for mut keys in shapes {
        keys.sort_unstable();
        let mut containers: Vec<(u16, Body)> = Vec::new();
        for group in keys.chunk_by(|a, b| a >> 16 == b >> 16) {
            let low: Vec<_> = group.iter().map(|&k| k as u16).collect();
            let mut ranges: Vec<(u16, u16)> = Vec::new();
            for &v in &low {
                match ranges.last_mut() {
                    Some((start, more)) if v - *start - 1 == *more => *more += 1,
                    _ => ranges.push((v, 0)),
                }
            }
            let body = if 2 + 4 * ranges.len() < 2 * low.len().min(4096) {
                Runs(ranges)
            } else if low.len() > 4096 {
                Bitmap(low)
            } else {
                Array(low)
            };
            containers.push(((group[0] >> 16) as u16, body));
        }
        let expected = bitmap(&containers);
        let narrow: Vec<u8> = keys
            .iter()
            .flat_map(|&k| (k as u32).to_be_bytes())
            .collect();
        for force in [None, Some(Layout::Packed), Some(Layout::Projected)] {
            let options = Options {
                force,
                ..Options::default()
            };
            let domain = Domain::new(32).unwrap();
            let stock = AdaptiveSet::from_sorted_bytes(domain, narrow.clone(), options).unwrap();
            assert!(encode32(&stock, keys.len(), expected.len()).unwrap() == expected);
        }
        assert!(read32(&expected).unwrap() == keys);

        let lifted: Vec<_> = [0u64, 1 << 32, u64::from(u32::MAX) << 32]
            .iter()
            .flat_map(|high| keys.iter().map(move |k| high | k))
            .collect();
        let expected = wide(&[0, 1, u32::MAX].map(|high| (high, expected.clone())));
        assert!(encode64(&set(64, &lifted), lifted.len(), ANY).unwrap() == expected);
        assert!(read64(&expected).unwrap() == lifted);
    }
}

#[test]
fn limits_are_inclusive_and_domains_are_never_clipped() {
    let keys: Vec<u64> = (0..5000).map(|k| k * 3).collect();
    for width in [32, 64] {
        type Encode = fn(&AdaptiveSet, usize, usize) -> Result<Vec<u8>, Error>;
        type Decode = fn(&[u8], usize, usize) -> Result<AdaptiveSet, Error>;
        let (encode, decode, other): (Encode, Decode, Encode) = if width == 32 {
            (encode32, decode32, encode64)
        } else {
            (encode64, decode64, encode32)
        };
        let stock = set(width, &keys);
        let wire = encode(&stock, 5000, ANY).unwrap();
        assert!(encode(&stock, 5000, wire.len()).is_ok());
        assert_eq!(encode(&stock, 4999, ANY), Err(Error::Limit));
        assert_eq!(encode(&stock, 5000, wire.len() - 1), Err(Error::Limit));
        let back = decode(&wire, 5000, wire.len()).unwrap();
        assert_eq!(back.domain(), Domain::new(width).unwrap());
        assert_eq!(decode(&wire, 4999, ANY).unwrap_err(), Error::Limit);
        assert_eq!(
            decode(&wire, 5000, wire.len() - 1).unwrap_err(),
            Error::Limit
        );
        assert_eq!(other(&stock, ANY, ANY), Err(Error::WrongDomain));
        let short = Domain::with_len(width, 20_000).unwrap();
        for domain in [
            short,
            Domain::new(width - 1).unwrap(),
            Domain::new(width + 1).unwrap(),
        ] {
            let stock = AdaptiveSet::from_u64(domain, [1]).unwrap();
            assert_eq!(encode(&stock, ANY, ANY), Err(Error::WrongDomain));
        }
    }
}

#[test]
fn size_bounds_allow_tiny_tails_and_offset_transitions() {
    use sultanset::roaring::check_export;
    for width in [32, 64] {
        let d = Domain::new(width).unwrap();
        for n in [
            0u64, 1, 2, 3, 4, 65536, 65537, 65538, 196608, 196609, 262144,
        ] {
            let ids = AdaptiveSet::from_u64(d, 0..n).unwrap();
            let encode = if width == 32 { encode32 } else { encode64 };
            let wire = encode(&ids, ANY, ANY).unwrap();
            assert_eq!(encode(&ids, n as usize, wire.len()).unwrap(), wire);
            assert_eq!(encode(&ids, ANY, wire.len() - 1), Err(Error::Limit));
        }
        assert_eq!(check_export(d, &0.into(), ANY, 7), Err(Error::Limit));
    }
    let d = Domain::new(32).unwrap();
    assert_eq!(
        check_export(d, &2_000_000.into(), ANY, 441),
        Err(Error::Limit)
    );
    assert_eq!(check_export(d, &2_000_000.into(), ANY, 442), Ok(()));
}

#[test]
fn tiny_payloads_cannot_request_huge_expansions() {
    let full: Vec<_> = (0..=u16::MAX)
        .map(|k| (k, Runs(vec![(0, u16::MAX)])))
        .collect();
    let wire = bitmap(&full);
    assert_eq!(
        decode32(&wire, u32::MAX as usize, ANY).unwrap_err(),
        Error::Limit
    );
    assert_eq!(decode32(&wire, 1 << 20, ANY).unwrap_err(), Error::Limit);
    let wire = wide(&[(0, bitmap(&full[..1])), (1, bitmap(&full[..1]))]);
    assert!(decode64(&wire, 1 << 17, ANY).is_ok());
    assert_eq!(
        decode64(&wire, (1 << 17) - 1, ANY).unwrap_err(),
        Error::Limit
    );
    // Claimed counts with no bytes behind them.
    assert_eq!(
        decode64(&[0xff; 8], ANY, ANY).unwrap_err(),
        Error::InvalidData
    );
    let claims = [12346, u32::MAX].map(u32::to_le_bytes).concat();
    assert_eq!(decode32(&claims, ANY, ANY).unwrap_err(), Error::InvalidData);
    let claims = 0xffff_303bu32.to_le_bytes();
    assert_eq!(decode32(&claims, ANY, ANY).unwrap_err(), Error::InvalidData);
}

#[test]
fn malformed_containers_are_rejected() {
    let bad = |containers: &[(u16, Body)], what: &str| {
        let wire = bitmap(containers);
        assert_eq!(read32(&wire), Err(Error::InvalidData), "{what}");
        assert_eq!(
            read64(&wide(&[(9, wire)])),
            Err(Error::InvalidData),
            "{what}"
        );
    };
    let one = || Array(vec![1]);
    bad(&[(1, one()), (1, one())], "duplicate container");
    bad(&[(2, one()), (1, one())], "descending container");
    bad(&[(0, Array(vec![4, 4]))], "duplicate value");
    bad(&[(0, Array(vec![5, 4]))], "descending value");
    bad(
        &[(0, Bitmap((0..4096).collect()))],
        "bitmap that must be an array",
    );
    bad(
        &[(0, Array((0..4097).collect()))],
        "array that must be a bitmap",
    );
    bad(&[(0, Runs(vec![]))], "no runs");
    bad(&[(0, Runs(vec![(5, 5), (10, 0)]))], "overlapping runs");
    bad(&[(0, Runs(vec![(5, 5), (11, 0)]))], "adjacent runs");
    bad(&[(0, Runs(vec![(9, 0), (5, 0)]))], "descending runs");
    bad(&[(0, Runs(vec![(65535, 1)]))], "run past the container");
    bad(
        &[(0, Runs(vec![(0, 65535), (0, 0)]))],
        "run after a full container",
    );
    assert!(read32(&bitmap(&[(0, Runs(vec![(5, 5), (12, 0)]))])).is_ok());
    assert!(read32(&bitmap(&[(0, Runs(vec![(65534, 1)]))])).is_ok());

    let patch = |wire: &[u8], at: usize, value: u8| {
        let mut wire = wire.to_vec();
        assert_ne!(wire[at], value);
        wire[at] = value;
        assert_eq!(read32(&wire), Err(Error::InvalidData), "byte {at}");
    };
    let run = bitmap(&[(0, Runs(vec![(0, 9)]))]);
    patch(&run, 0, 57); // unknown cookie
    patch(&run, 4, 3); // a flag beyond the last container
    patch(&run, 7, 8); // cardinality differs from the runs
    let plain = bitmap(&[(0, one()), (1, one())]);
    patch(&plain, 2, 1); // the plain cookie has no count in its high half
    patch(&plain, 16, 25); // offset
    patch(&plain, 20, 24); // both containers at one offset
    let dense = bitmap(&[(0, Bitmap((0..5000).collect()))]);
    patch(&dense, 16 + 8191, 1); // one more bit than declared
    patch(&dense, 16, 0xfe); // one fewer
    let (containers, _) = mixed();
    patch(&bitmap(&containers), 5 + 16, 38); // offset stored beside runs
}

#[test]
fn buckets_must_increase_as_unsigned_integers() {
    assert_eq!(read64(&(1u64 << 32).to_le_bytes()), Err(Error::InvalidData));
    let one = bitmap(&[(0, Array(vec![1]))]);
    let empty = bitmap(&[]);
    let pair = |a, b| read64(&wide(&[(a, one.clone()), (b, one.clone())]));
    assert_eq!(pair(0x7fff_ffff, 0x8000_0000).unwrap().len(), 2);
    for (a, b) in [(3, 3), (4, 3), (0x8000_0000, 0x7fff_ffff)] {
        assert_eq!(pair(a, b), Err(Error::InvalidData));
    }
    // Emptied buckets are harmless but must still be in order.
    let wire = wide(&[(1, empty.clone()), (2, one.clone()), (3, empty.clone())]);
    assert_eq!(read64(&wire), Ok(vec![2 << 32 | 1]));
    let wire = wide(&[(1, empty.clone()), (1, one.clone())]);
    assert_eq!(read64(&wire), Err(Error::InvalidData));
    // The declared count is exact in both directions.
    for claim in [0, 1, 3] {
        let mut wire = wide(&[(1, one.clone()), (2, one.clone())]);
        wire[0] = claim;
        assert_eq!(read64(&wire), Err(Error::InvalidData));
    }
}

#[test]
fn truncated_extended_and_altered_payloads_stay_exact() {
    let kinds = vec![
        (0, Array(vec![1, 7, 300])),
        (3, Runs(vec![(2, 3), (9, 0)])),
        (4, Array(vec![0])),
        (9, Runs(vec![(65530, 5)])),
    ];
    let small = bitmap(&kinds);
    let plain = bitmap(&[(0, Array(vec![1, 7, 300])), (3, Array(vec![5]))]);
    let cases = [
        (false, small.clone()),
        (false, plain.clone()),
        (true, wide(&[(1, small), (7, plain)])),
    ];
    for (is_wide, wire) in cases {
        let read = if is_wide { read64 } else { read32 };
        let write = |keys: &[u64]| {
            if is_wide {
                encode64(&set(64, keys), ANY, ANY).unwrap()
            } else {
                encode32(&set(32, keys), ANY, ANY).unwrap()
            }
        };
        assert!(read(&wire).is_ok());
        for len in 0..wire.len() {
            assert_eq!(read(&wire[..len]), Err(Error::InvalidData), "prefix {len}");
        }
        assert_eq!(read(&[&wire[..], &[0]].concat()), Err(Error::InvalidData));
        assert_eq!(read(&[&wire[..], &wire].concat()), Err(Error::InvalidData));
        let original = read(&wire).unwrap();
        for at in 0..wire.len() {
            for value in 0..=255 {
                let mut altered = wire.clone();
                altered[at] = value;
                if let Ok(keys) = read(&altered) {
                    // An accepted change is a different, well-formed set.
                    assert_eq!(keys == original, value == wire[at], "byte {at} = {value}");
                    assert_eq!(read(&write(&keys)), Ok(keys));
                }
            }
        }
    }
}

#[test]
fn run_selection_includes_header_and_bounds() {
    let full = set(32, &(0..65536).collect::<Vec<_>>());
    assert_eq!(
        encode32(&full, 65536, 15).unwrap(),
        bitmap(&[(0, Runs(vec![(0, 65535)]))])
    );
    assert_eq!(encode32(&full, 65536, 14), Err(Error::Limit));
    // Four adjacent values save two bytes in the body. For 49 containers
    // the flag bytes cost three more than the plain header.
    let mut ids = vec![0, 1, 2, 3];
    ids.extend((1..49).map(|v| v << 16));
    let mut plain = vec![(0, Array(vec![0, 1, 2, 3]))];
    plain.extend((1..49).map(|k| (k, Array(vec![0]))));
    assert_eq!(encode32(&set(32, &ids), ANY, ANY).unwrap(), bitmap(&plain));
    let nine: Vec<_> = (0..9).map(|k| (k, Runs(vec![(k, 7)]))).collect();
    let keys: Vec<_> = (0..9)
        .flat_map(|k| (0..8).map(move |v| k * 65537 + v))
        .collect();
    assert_eq!(encode32(&set(32, &keys), ANY, ANY).unwrap(), bitmap(&nine));
}
