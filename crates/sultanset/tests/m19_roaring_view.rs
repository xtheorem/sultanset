//! Borrowed Roaring views against hand-built payloads and a plain bit model.
#![cfg(feature = "roaring")]
use std::collections::BTreeSet;
use sultanset::roaring::{Error, View32, View64, decode32, decode64, encode32, encode64};
use sultanset::{AdaptiveSet, Domain};

const ANY: usize = usize::MAX;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Array,
    Bitmap,
    Runs,
}
use Kind::*;

type Container = (u16, Kind, Vec<u16>);

fn intervals(values: &[u16]) -> Vec<(u16, u16)> {
    let mut out: Vec<(u16, u16)> = Vec::new();
    for &v in values {
        match out.last_mut() {
            Some(run) if u32::from(run.0) + u32::from(run.1) + 1 == u32::from(v) => run.1 += 1,
            _ => out.push((v, 0)),
        }
    }
    out
}

/// Assemble the format directly, so run containers need not save space.
fn bitmap(containers: &[Container]) -> Vec<u8> {
    let n = containers.len();
    let any_runs = containers.iter().any(|c| c.1 == Runs);
    let mut flags = vec![0u8; n.div_ceil(8)];
    let (mut heads, mut bodies) = (Vec::new(), Vec::new());
    for (i, (high, kind, values)) in containers.iter().enumerate() {
        let mut body = Vec::new();
        match kind {
            Array => {
                assert!(values.len() <= 4096);
                body.extend(values.iter().flat_map(|v| v.to_le_bytes()));
            }
            Bitmap => {
                assert!(values.len() > 4096);
                body.resize(8192, 0);
                for v in values {
                    body[usize::from(v / 8)] |= 1 << (v % 8);
                }
            }
            Runs => {
                flags[i / 8] |= 1 << (i % 8);
                let runs = intervals(values);
                body.extend((runs.len() as u16).to_le_bytes());
                for (first, more) in runs {
                    body.extend(first.to_le_bytes());
                    body.extend(more.to_le_bytes());
                }
            }
        }
        heads.extend(high.to_le_bytes());
        heads.extend(((values.len() - 1) as u16).to_le_bytes());
        bodies.push(body);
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

fn view32(data: &[u8]) -> View32<'_> {
    View32::new(data, u64::MAX, ANY).unwrap()
}

fn view64(data: &[u8]) -> View64<'_> {
    View64::new(data, u64::MAX, ANY).unwrap()
}

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn draw(&mut self, n: usize) -> Vec<u16> {
        let mut out = BTreeSet::new();
        while out.len() < n {
            out.insert(self.next() as u16);
        }
        out.into_iter().collect()
    }
}

/// Bodies on both sides of every kernel choice, with both end values.
fn bodies() -> Vec<(Kind, Vec<u16>)> {
    let mut rng = Random(19);
    let mut out = Vec::new();
    for n in [1, 2, 15, 17, 300, 4096] {
        let values = rng.draw(n);
        out.push((Runs, values.clone()));
        out.push((Array, values));
    }
    for n in [4097, 9000, 40_000, 65_535] {
        let values = rng.draw(n);
        out.push((Runs, values.clone()));
        out.push((Bitmap, values));
    }
    let ends = vec![0, 63, 64, 127, 128, 65_472, 65_535];
    out.push((Runs, ends.clone()));
    out.push((Array, ends));
    out.push((Array, vec![0]));
    out.push((Array, vec![65_535]));
    let long: Vec<u16> = (100..5000)
        .chain(5002..5003)
        .chain(60_000..=65_535)
        .collect();
    out.push((Runs, long.clone()));
    out.push((Bitmap, long));
    let every: Vec<u16> = (0..=65_535).collect();
    out.push((Runs, every.clone()));
    out.push((Bitmap, every.clone()));
    // The most runs a container can hold.
    let even: Vec<u16> = every.into_iter().step_by(2).collect();
    out.push((Runs, even.clone()));
    out.push((Bitmap, even));
    out
}

fn bits(values: &[u16]) -> Vec<bool> {
    let mut out = vec![false; 65_536];
    for &v in values {
        out[usize::from(v)] = true;
    }
    out
}

#[test]
fn every_pair_of_container_bodies_matches_a_bit_model() {
    let bodies = bodies();
    let wires: Vec<_> = bodies
        .iter()
        .map(|(kind, values)| bitmap(&[(7, *kind, values.clone())]))
        .collect();
    let models: Vec<_> = bodies.iter().map(|(_, values)| bits(values)).collect();
    for (i, wire) in wires.iter().enumerate() {
        let a = view32(wire);
        assert_eq!(a.cardinality(), bodies[i].1.len() as u64);
        for (low, &member) in models[i].iter().enumerate() {
            assert_eq!(a.contains(7 << 16 | low as u32), member, "{i} {low}");
        }
        assert!(!a.contains(6 << 16 | 0xffff) && !a.contains(8 << 16));
        for (j, wire) in wires.iter().enumerate() {
            let expected = bodies[j].1.iter().filter(|&&v| models[i][usize::from(v)]);
            assert_eq!(
                a.intersection_count(&view32(wire)),
                expected.count() as u64,
                "{:?} {:?} {i} {j}",
                bodies[i].0,
                bodies[j].0
            );
        }
    }
}

#[test]
fn word_edges_in_bitmaps_and_runs_are_exact() {
    // Every other bit plus one solid stretch, crossed by runs ending near words.
    let values: Vec<u16> = (0..=u16::MAX)
        .filter(|v| v % 2 == 0 || (1000..3000).contains(v))
        .collect();
    let model = bits(&values);
    let wire = bitmap(&[(0, Bitmap, values)]);
    let dense = view32(&wire);
    let edges = [
        0, 1, 62, 63, 64, 65, 127, 128, 511, 512, 4095, 4096, 65_471, 65_534, 65_535,
    ];
    for first in edges {
        for last in edges.into_iter().filter(|&last| last >= first) {
            let run: Vec<u16> = (first..=last).collect();
            let expected = run.iter().filter(|&&v| model[usize::from(v)]).count() as u64;
            let wire = bitmap(&[(0, Runs, run)]);
            assert_eq!(view32(&wire).intersection_count(&dense), expected);
            assert_eq!(dense.intersection_count(&view32(&wire)), expected);
        }
    }
}

/// A random bitmap, sometimes with runs and thus sometimes without offsets.
fn random(rng: &mut Random, highs: usize, share: usize) -> (Vec<u8>, BTreeSet<u32>) {
    let mut containers = Vec::new();
    let mut keys = BTreeSet::new();
    for high in (0..highs)
        .filter(|_| rng.below(100) < share)
        .collect::<Vec<_>>()
    {
        let mut values = match rng.below(4) {
            0 => {
                let first = rng.below(60_000) as u16;
                (first..first + 1 + rng.below(5000) as u16).collect()
            }
            1 => {
                let n = 4097 + rng.below(3000);
                rng.draw(n)
            }
            _ => {
                let n = 1 + rng.below(200);
                rng.draw(n)
            }
        };
        values.dedup();
        let kind = match (rng.below(3), values.len()) {
            (0, _) => Runs,
            (_, 0..=4096) => Array,
            _ => Bitmap,
        };
        keys.extend(values.iter().map(|&v| (high as u32) << 16 | u32::from(v)));
        containers.push((high as u16, kind, values));
    }
    if containers.is_empty() {
        return ([12346u32, 0].map(u32::to_le_bytes).concat(), keys);
    }
    (bitmap(&containers), keys)
}

#[test]
fn random_payloads_agree_with_sets_and_the_decoder() {
    let mut rng = Random(0x6d19);
    // Few containers cover omitted offsets, uneven counts cover table search.
    for (left, right) in [(3, 3), (5, 3), (9, 9), (70, 70), (70, 2)] {
        for _ in 0..6 {
            let (a, x) = random(&mut rng, left, 70);
            let (b, y) = random(&mut rng, right, 70);
            let (a, b) = (view32(&a), view32(&b));
            assert_eq!(
                (a.cardinality(), a.is_empty()),
                (x.len() as u64, x.is_empty())
            );
            let expected = x.intersection(&y).count() as u64;
            assert_eq!(a.intersection_count(&b), expected);
            assert_eq!(b.intersection_count(&a), expected);
            let set = decode32(a.as_bytes(), ANY, ANY).unwrap();
            assert!(set.iter().eq(x.iter().map(|k| k.to_be_bytes())));
            for _ in 0..200 {
                let key = rng.next() as u32 % ((left as u32 + 1) << 16);
                assert_eq!(a.contains(key), x.contains(&key));
            }
            assert!(y.iter().take(500).all(|&k| b.contains(k)));
        }
    }
}

#[test]
fn unaligned_input_gives_the_same_answers() {
    let (wire, keys) = random(&mut Random(5), 12, 100);
    for shift in 0..8 {
        let mut padded = vec![0xff; shift];
        padded.extend(&wire);
        let view = view32(&padded[shift..]);
        assert_eq!(view.intersection_count(&view), keys.len() as u64);
        assert!(keys.iter().step_by(97).all(|&k| view.contains(k)));
    }
}

#[test]
fn full_domain_and_wide_buckets_are_counted_without_expansion() {
    let every: Vec<u16> = (0..=u16::MAX).collect();
    let run = |high| (high, Runs, vec![1u16]);
    let mut wire = bitmap(&(0..=u16::MAX).map(run).collect::<Vec<_>>());
    // Turn each one-member run into the full container.
    let heads = 4 + 8192;
    for i in 0..65_536 {
        wire[heads + 4 * i + 2..][..2].fill(0xff);
        let body = heads + 8 * 65_536 + 6 * i;
        wire[body + 2..body + 6].copy_from_slice(&[0, 0, 0xff, 0xff]);
    }
    let full = view32(&wire);
    assert_eq!(full.cardinality(), 1 << 32);
    assert_eq!(full.intersection_count(&full), 1 << 32);
    assert!(full.contains(0) && full.contains(u32::MAX));
    let over = View32::new(&wire, u64::from(u32::MAX), ANY);
    assert_eq!(over.unwrap_err(), Error::Limit);
    assert!(View32::new(&wire, 1 << 32, wire.len()).is_ok());
    let bytes = wide(&[(0, wire.clone()), (u32::MAX, wire.clone())]);
    let both = view64(&bytes);
    assert_eq!(both.cardinality(), 1 << 33);
    assert_eq!(both.intersection_count(&both), 1 << 33);
    assert!(both.contains(u64::MAX) && !both.contains(1 << 32));
    let one = bitmap(&[(3, Runs, every)]);
    assert_eq!(full.intersection_count(&view32(&one)), 1 << 16);
}

#[test]
fn wide_views_match_sets_across_buckets() {
    let mut rng = Random(64);
    for (left, right) in [(1, 1), (6, 6), (40, 2), (2, 40)] {
        let mut build = |n: u32| {
            let mut keys = BTreeSet::new();
            let mut buckets = Vec::new();
            for i in 0..n {
                // The last bucket reaches the unsigned maximum, some are empty.
                let high = u32::MAX - 3 * (n - 1 - i);
                let (bytes, low) = random(&mut rng, 4, 50);
                keys.extend(low.iter().map(|&k| u64::from(high) << 32 | u64::from(k)));
                buckets.push((high, bytes));
            }
            (wide(&buckets), keys)
        };
        let ((a, x), (b, y)) = (build(left), build(right));
        let (a, b) = (view64(&a), view64(&b));
        assert_eq!(a.cardinality(), x.len() as u64);
        let expected = x.intersection(&y).count() as u64;
        assert_eq!(a.intersection_count(&b), expected);
        assert_eq!(b.intersection_count(&a), expected);
        assert!(x.iter().step_by(31).all(|&k| a.contains(k)));
        assert!(x.iter().all(|&k| b.contains(k) == y.contains(&k)));
        assert!(a.bucket(0).is_none() && !a.contains(0));
        assert!(a.bucket(u32::MAX).is_some());
    }
}

#[test]
fn views_read_the_encoder_and_empty_sets() {
    for width in [32, 64] {
        let domain = Domain::new(width).unwrap();
        let empty = AdaptiveSet::from_u64(domain, []).unwrap();
        let some = AdaptiveSet::from_u64(domain, (0..90_000).map(|k| 3 * k)).unwrap();
        if width == 32 {
            let (e, s) = (
                encode32(&empty, 0, ANY).unwrap(),
                encode32(&some, ANY, ANY).unwrap(),
            );
            assert!(view32(&e).is_empty() && !view32(&e).contains(0));
            assert_eq!(view32(&e).intersection_count(&view32(&s)), 0);
            assert_eq!(view32(&s).cardinality(), 90_000);
            assert!((0..1000).all(|k| view32(&s).contains(k) == (k % 3 == 0)));
        } else {
            let (e, s) = (
                encode64(&empty, 0, ANY).unwrap(),
                encode64(&some, ANY, ANY).unwrap(),
            );
            assert!(view64(&e).is_empty() && !view64(&e).contains(0));
            assert_eq!(view64(&e).intersection_count(&view64(&s)), 0);
            assert_eq!(view64(&s).cardinality(), 90_000);
        }
    }
}

/// Altered input is accepted exactly when the decoder accepts it, and any
/// accepted view answers like the decoded set. Nothing may panic.
#[test]
fn altered_payloads_agree_with_the_decoder() {
    let (small, _) = random(&mut Random(3), 3, 100);
    let mixed = bitmap(&[
        (0, Array, vec![1, 5, 9]),
        (2, Runs, vec![4, 5, 6, 10]),
        (3, Array, vec![7]),
        (9, Runs, vec![65_535]),
        (11, Array, vec![0, 65_535]),
    ]);
    let few = bitmap(&[(0, Runs, vec![3, 4]), (1, Array, vec![8, 9])]);
    let nested = wide(&[(1, mixed.clone()), (5, few.clone())]);
    let check32 = |bytes: &[u8]| match (
        View32::new(bytes, 1 << 20, ANY),
        decode32(bytes, 1 << 20, ANY),
    ) {
        (Ok(view), Ok(set)) => {
            let n = set.iter().count() as u64;
            assert_eq!((view.cardinality(), view.intersection_count(&view)), (n, n));
            assert!(
                set.iter()
                    .take(100)
                    .all(|k| view.contains(u32::from_be_bytes(k.try_into().unwrap())))
            );
        }
        (Err(a), Err(b)) => assert_eq!(a, b),
        (a, b) => panic!("{a:?} {}", b.is_ok()),
    };
    let check64 = |bytes: &[u8]| match (
        View64::new(bytes, 1 << 20, ANY),
        decode64(bytes, 1 << 20, ANY),
    ) {
        (Ok(view), Ok(set)) => {
            let n = set.iter().count() as u64;
            assert_eq!((view.cardinality(), view.intersection_count(&view)), (n, n));
        }
        (Err(a), Err(b)) => assert_eq!(a, b),
        (a, b) => panic!("{a:?} {}", b.is_ok()),
    };
    for wire in [&mixed, &few, &nested] {
        for end in 0..wire.len() {
            check32(&wire[..end]);
            check64(&wire[..end]);
            assert!(View32::new(&wire[..end], u64::MAX, ANY).is_err());
            for bit in 0..8 {
                let mut bad = wire.clone();
                bad[end] ^= 1 << bit;
                check32(&bad);
                check64(&bad);
            }
        }
        let mut longer = wire.clone();
        longer.push(0);
        assert!(View32::new(&longer, u64::MAX, ANY).is_err());
        assert!(View64::new(&longer, u64::MAX, ANY).is_err());
    }
    let mut rng = Random(77);
    for _ in 0..300 {
        let mut bad = small.clone();
        let at = rng.below(64.min(bad.len()));
        bad[at] = rng.next() as u8;
        check32(&bad);
    }
}

#[test]
fn limits_are_inclusive_and_false_counts_do_not_allocate() {
    let wire = bitmap(&[(0, Array, vec![1, 2]), (1, Array, vec![3])]);
    assert!(View32::new(&wire, 3, wire.len()).is_ok());
    assert_eq!(View32::new(&wire, 2, ANY).unwrap_err(), Error::Limit);
    assert_eq!(
        View32::new(&wire, 3, wire.len() - 1).unwrap_err(),
        Error::Limit
    );
    let wire = wide(&[(0, wire.clone()), (1, wire)]);
    assert!(View64::new(&wire, 6, wire.len()).is_ok());
    assert_eq!(View64::new(&wire, 5, ANY).unwrap_err(), Error::Limit);
    assert_eq!(
        View64::new(&wire, 6, wire.len() - 1).unwrap_err(),
        Error::Limit
    );
    let claim = u64::from(u32::MAX).to_le_bytes();
    assert_eq!(View64::new(&claim, 6, ANY).unwrap_err(), Error::InvalidData);
    let descending = wide(&[
        (1, vec![58, 48, 0, 0, 0, 0, 0, 0]),
        (0, vec![58, 48, 0, 0, 0, 0, 0, 0]),
    ]);
    assert_eq!(
        View64::new(&descending, 6, ANY).unwrap_err(),
        Error::InvalidData
    );
}
