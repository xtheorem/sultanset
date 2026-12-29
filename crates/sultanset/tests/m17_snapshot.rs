#![cfg(feature = "snapshots")]
//! The streamed reader must agree with the slice decoder on every frame,
//! including damaged ones, while asking for bounded pieces of input.

use std::{
    fs,
    io::{self, ErrorKind, Read},
};
use sultanset::{
    Domain, Order, Rule, Set,
    snapshot::{Limits, LoadError, SnapshotError, decode, decode_from, encode, load},
};

const CHUNK: usize = 64 * 1024;

/// Returns short, irregular reads and records what was requested.
struct Drip<'a> {
    data: &'a [u8],
    step: usize,
    largest: usize,
    calls: usize,
}

impl<'a> Drip<'a> {
    fn new(data: &'a [u8], step: usize) -> Self {
        Self {
            data,
            step,
            largest: 0,
            calls: 0,
        }
    }
}

impl Read for Drip<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.calls += 1;
        self.largest = self.largest.max(buf.len());
        if self.calls.is_multiple_of(5) {
            return Err(ErrorKind::Interrupted.into());
        }
        let n = buf.len().min(self.step);
        self.data.read(&mut buf[..n])
    }
}

fn wide(n: u16, front: bool) -> Set {
    let d = Domain::new(1024).unwrap();
    let mut bytes = Vec::new();
    for i in 0..n {
        // Hashed bytes leave no shared prefix or zero suffix to remove.
        let mut key = [0x45; 128];
        if !front {
            let mut x = u32::from(i).wrapping_mul(0x9e37_79b1) | 1;
            for b in &mut key {
                x = x.wrapping_mul(0x0019_660d).wrapping_add(0x3c6e_f35f);
                *b = (x >> 24) as u8;
            }
        }
        let at = if front { 40 } else { 0 };
        key[at..at + 2].copy_from_slice(&i.to_be_bytes());
        key[127] |= 1;
        bytes.extend(key);
    }
    Set::from_sorted_bytes(d, bytes).unwrap()
}

fn corpus() -> Vec<Set> {
    let d = Domain::with_len(8, 211).unwrap();
    let order = Order::Custom(&[7, 5, 3, 1, 6, 4, 2, 0]);
    let parity = Set::symbolic(d, Rule::OddParity, order).unwrap();
    let mut combined = parity
        .union(&Set::symbolic(d, Rule::Bit(7), order).unwrap())
        .unwrap();
    combined.toggle(&[43]).unwrap();
    let full = Domain::new(1024).unwrap();
    vec![
        Set::from_u64(d, &[]).unwrap(),
        Set::from_u64(d, &[0, 23, 100, 209]).unwrap(),
        Set::from_u64(d, &[0, 23, 210]).unwrap().complement(),
        parity,
        combined.complement(),
        wide(25, true),
        wide(25, false).complement(),
        Set::rule(full, Rule::Full).unwrap(),
        Set::rule(full, Rule::EqualHalves).unwrap(),
    ]
}

/// Compare the outcome by error, or by domain and canonical bytes.
fn outcome(set: Result<Set, SnapshotError>) -> Result<(Domain, Vec<u8>), SnapshotError> {
    set.map(|s| (s.domain(), encode(&s, Limits::default()).unwrap()))
}

fn streamed(data: &[u8], step: usize, limits: Limits) -> Result<Set, SnapshotError> {
    decode_from(Drip::new(data, step), data.len(), limits).map_err(|e| match e {
        LoadError::Snapshot(e) => e,
        e => panic!("{e:?}"),
    })
}

fn agree(data: &[u8], step: usize, limits: Limits) -> bool {
    let expected = outcome(decode(data, limits));
    let ok = expected.is_ok();
    assert_eq!(outcome(streamed(data, step, limits)), expected);
    ok
}

fn reseal(data: &mut [u8]) {
    let (body, crc) = data.split_at_mut(data.len() - 4);
    crc.copy_from_slice(&crc32(body).to_be_bytes());
}

// Bitwise CRC-32, independent of the crate under test.
fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |mut c, &b| {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = (c >> 1) ^ (0xedb8_8320 & (c & 1).wrapping_neg());
        }
        c
    })
}

#[test]
fn large_inventories_use_bounded_reads() {
    for front in [true, false] {
        let set = wide(4000, front);
        let data = encode(&set, Limits::default()).unwrap();
        assert!(data.len() > 2 * CHUNK);
        assert_eq!(data[5] & 4 != 0, front, "front coding flag");
        let exact = Limits {
            max_bytes: data.len(),
            max_key_bytes: 4000 * 128,
            ..Limits::default()
        };
        // The byte after the frame belongs to the caller.
        let mut input = data.clone();
        input.push(0x5a);
        for step in [977, CHUNK - 1, usize::MAX] {
            let mut reader = Drip::new(&input, step);
            let copy = decode_from(&mut reader, data.len(), exact).unwrap();
            assert!(copy.packed_keys().unwrap().eq(set.packed_keys().unwrap()));
            assert_eq!(copy.cardinality(), set.cardinality());
            assert_eq!(reader.data, [0x5a]);
            assert!(reader.largest <= CHUNK);
        }
        for tight in [
            Limits {
                max_bytes: data.len() - 1,
                ..exact
            },
            Limits {
                max_key_bytes: 4000 * 128 - 1,
                ..exact
            },
        ] {
            assert!(!agree(&data, usize::MAX, tight));
        }
    }
}

#[test]
fn every_kind_survives_one_byte_reads() {
    for set in corpus() {
        let data = encode(&set, Limits::default()).unwrap();
        for step in [1, 3, 131, usize::MAX] {
            assert!(agree(&data, step, Limits::default()));
        }
    }
}

#[test]
fn damage_is_reported_like_the_slice_decoder() {
    let limits = Limits {
        max_bytes: 4096,
        max_key_bytes: 8192,
        max_nodes: 2048,
        max_visits: 65536,
    };
    let mut state = 0x5eed_u64;
    let mut draw = |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n as u64) as usize
    };
    let (mut accepted, mut rejected) = (0, 0);
    for set in corpus() {
        let clean = encode(&set, Limits::default()).unwrap();
        for case in 0..400 {
            let mut data = clean.clone();
            // Favour the header, where a change reaches more branches.
            let span = if case % 2 == 0 { 18 } else { data.len() };
            let i = draw(span.min(data.len()));
            data[i] ^= 1 << draw(8);
            assert!(!agree(&data, 61, limits));
            reseal(&mut data);
            if agree(&data, 61, limits) {
                accepted += 1;
            } else {
                rejected += 1;
            }
            // A consistent but shortened frame.
            data.truncate(draw(data.len()));
            agree(&data, 61, limits);
            if data.len() >= 4 {
                reseal(&mut data);
                agree(&data, 61, limits);
            }
        }
    }
    assert!(accepted > 0 && rejected > 0, "{accepted} {rejected}");
}

#[test]
fn input_failures() {
    let data = encode(&wide(1000, false), Limits::default()).unwrap();
    for cut in [0, 10, CHUNK, data.len() - 4, data.len() - 1] {
        assert!(matches!(
            decode_from(&data[..cut], data.len(), Limits::default()),
            Err(LoadError::Io(e)) if e.kind() == ErrorKind::UnexpectedEof
        ));
    }
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(ErrorKind::PermissionDenied.into())
        }
    }
    assert!(matches!(
        decode_from((&data[..100]).chain(Broken), data.len(), Limits::default()),
        Err(LoadError::Io(e)) if e.kind() == ErrorKind::PermissionDenied
    ));
    // Length checks come before any read.
    for (len, expected) in [
        (17, SnapshotError::Invalid),
        (usize::MAX, SnapshotError::Limit),
    ] {
        assert!(matches!(
            decode_from(Broken, len, Limits::default()),
            Err(LoadError::Snapshot(e)) if e == expected
        ));
    }
}

#[test]
fn files() {
    let dir = std::env::temp_dir().join(format!("ssnp-{}-m17", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("keys");
    let limits = Limits::default();
    assert!(matches!(load(&dir, limits), Err(LoadError::NotFile)));
    assert!(matches!(
        load(&path, limits),
        Err(LoadError::Io(e)) if e.kind() == ErrorKind::NotFound
    ));
    for set in corpus().into_iter().chain([wide(4000, true)]) {
        let mut data = encode(&set, limits).unwrap();
        fs::write(&path, &data).unwrap();
        assert_eq!(outcome(Ok(load(&path, limits).unwrap())), outcome(Ok(set)));
        // Trailing data is part of the file and breaks its checksum.
        data.push(0);
        fs::write(&path, &data).unwrap();
        assert!(matches!(
            load(&path, limits),
            Err(LoadError::Snapshot(SnapshotError::Checksum))
        ));
    }
    fs::remove_dir_all(&dir).unwrap();
}
