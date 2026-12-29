//! Owned Roaring views against payloads assembled here and an ordered model.
//!
//! The encoder below shares no code with the crate. Each container kind is
//! chosen by the test, so runs, arrays and bitmaps meet in every pairing.
#![cfg(feature = "roaring")]
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use sultanset::roaring::{Error, OwnedView32, OwnedView64, StableBytes, View32, View64};

const ANY: usize = usize::MAX;

/// A model and its view, kept to compare with the next round.
type Kept<K, V> = (BTreeSet<K>, V);

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// One container body and whether it is a run container.
fn container(values: &[u16], as_runs: bool) -> (Vec<u8>, bool) {
    let mut body = Vec::new();
    if as_runs {
        let mut runs: Vec<(u16, u16)> = Vec::new();
        for &v in values {
            match runs.last_mut() {
                Some(run) if u32::from(run.0) + u32::from(run.1) + 1 == u32::from(v) => run.1 += 1,
                _ => runs.push((v, 0)),
            }
        }
        body.extend((runs.len() as u16).to_le_bytes());
        for (first, more) in runs {
            body.extend(first.to_le_bytes());
            body.extend(more.to_le_bytes());
        }
    } else if values.len() <= 4096 {
        body.extend(values.iter().flat_map(|v| v.to_le_bytes()));
    } else {
        body.resize(8192, 0);
        for v in values {
            body[usize::from(v / 8)] |= 1 << (v % 8);
        }
    }
    (body, as_runs)
}

/// Portable 32-bit bytes. `runs` decides, per container, whether to use runs.
fn wire32(members: &BTreeSet<u32>, mut runs: impl FnMut() -> bool) -> Vec<u8> {
    let mut groups: BTreeMap<u16, Vec<u16>> = BTreeMap::new();
    for &m in members {
        groups.entry((m >> 16) as u16).or_default().push(m as u16);
    }
    let n = groups.len();
    let (mut heads, mut bodies, mut flags) = (Vec::new(), Vec::new(), vec![0u8; n.div_ceil(8)]);
    for (i, (high, values)) in groups.iter().enumerate() {
        let (body, run) = container(values, runs());
        flags[i / 8] |= u8::from(run) << (i % 8);
        heads.extend(high.to_le_bytes());
        heads.extend(((values.len() - 1) as u16).to_le_bytes());
        bodies.push(body);
    }
    let any_runs = flags.iter().any(|&f| f != 0);
    let mut out = if any_runs {
        let mut out = (12347 | (n as u32 - 1) << 16).to_le_bytes().to_vec();
        out.extend(&flags);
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

fn wire64(members: &BTreeSet<u64>, mut runs: impl FnMut() -> bool) -> Vec<u8> {
    let mut buckets: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
    for &m in members {
        buckets
            .entry((m >> 32) as u32)
            .or_default()
            .insert(m as u32);
    }
    let mut out = (buckets.len() as u64).to_le_bytes().to_vec();
    for (high, low) in &buckets {
        out.extend(high.to_le_bytes());
        out.extend(wire32(low, &mut runs));
    }
    out
}

/// Sparse keys, a dense stretch, a whole container and both ends of the range.
fn sample32(rng: &mut Rng) -> BTreeSet<u32> {
    let mut set = BTreeSet::new();
    let bases = [
        0u32,
        0xffff,
        0x1_0000,
        0x7fff_ffff,
        0xfffe_0000,
        0xffff_0000,
    ];
    for _ in 0..(rng.next() % 6) {
        let base = bases[(rng.next() % 6) as usize];
        match rng.next() % 4 {
            0 => set.extend((0..rng.next() % 40).map(|_| base ^ (rng.next() as u32 & 0xffff))),
            1 => {
                let start = base & !0xffff | (rng.next() as u32 & 0x7fff);
                set.extend(start..=start + (rng.next() % 9000) as u32);
            }
            2 => set.extend(base & !0xffff..=base | 0xffff),
            _ => set.extend((0..5000).map(|_| base & !0xffff | (rng.next() as u32 & 0xffff))),
        }
    }
    if rng.next().is_multiple_of(3) {
        set.extend([0, u32::MAX]);
    }
    set
}

fn probes32(a: &BTreeSet<u32>, rng: &mut Rng) -> Vec<u32> {
    let mut keys = vec![0, 1, 0xffff, 0x1_0000, u32::MAX - 1, u32::MAX];
    for &m in a.iter().step_by(a.len() / 300 + 1) {
        keys.extend([m, m.wrapping_sub(1), m.wrapping_add(1), m ^ 0x1_0000]);
    }
    keys.extend((0..200).map(|_| rng.next() as u32));
    keys
}

#[test]
fn owned32_matches_the_model_and_the_borrowed_view() {
    let mut rng = Rng(0x2026_1228);
    let mut previous: Option<Kept<u32, OwnedView32<Arc<[u8]>>>> = None;
    for round in 0..120 {
        let set = sample32(&mut rng);
        let mode = round % 3;
        let wire = wire32(&set, || match mode {
            0 => false,
            1 => true,
            _ => rng.next().is_multiple_of(2),
        });
        let borrowed = View32::new(&wire, u64::MAX, ANY).unwrap();
        let shared: Arc<[u8]> = wire.clone().into();
        let owned = OwnedView32::new(shared.clone(), u64::MAX, ANY).unwrap();
        let boxed = OwnedView32::new(wire.clone().into_boxed_slice(), u64::MAX, ANY).unwrap();
        drop(shared);
        assert_eq!(owned.cardinality(), set.len() as u64);
        assert_eq!(owned.is_empty(), set.is_empty());
        assert_eq!(owned.as_bytes(), &wire[..]);
        assert_eq!(owned.view().as_bytes(), borrowed.as_bytes());
        for key in probes32(&set, &mut rng) {
            let want = set.contains(&key);
            assert_eq!(owned.contains(key), want, "round {round} key {key}");
            assert_eq!(boxed.contains(key), want);
            assert_eq!(borrowed.contains(key), want);
        }
        assert_eq!(owned.intersection_count(&boxed), set.len() as u64);
        if let Some((other, view)) = &previous {
            let want = set.intersection(other).count() as u64;
            assert_eq!(owned.intersection_count(view), want, "round {round}");
            assert_eq!(view.intersection_count(&boxed), want);
            assert_eq!(owned.view().intersection_count(&view.view()), want);
        }
        assert_eq!(boxed.into_inner().into_vec(), wire);
        previous = Some((set, owned));
    }
}

fn sample64(rng: &mut Rng) -> BTreeSet<u64> {
    let highs = [0u64, 1, 0x7fff_ffff, 0x8000_0000, 0xffff_fffe, 0xffff_ffff];
    let mut set = BTreeSet::new();
    for _ in 0..(rng.next() % 4) {
        let high = highs[(rng.next() % 6) as usize] << 32;
        set.extend(sample32(rng).into_iter().map(|low| high | u64::from(low)));
    }
    set
}

#[test]
fn owned64_matches_the_model_at_every_bucket_edge() {
    let mut rng = Rng(0x6464_2026);
    let mut previous: Option<Kept<u64, OwnedView64<Vec<u8>>>> = None;
    for round in 0..60 {
        let mut set = sample64(&mut rng);
        if round % 5 == 0 {
            set.extend([
                0,
                u64::from(u32::MAX),
                1 << 32,
                (1 << 63) - 1,
                1 << 63,
                u64::MAX,
            ]);
        }
        let wire = wire64(&set, || rng.next().is_multiple_of(2));
        let borrowed = View64::new(&wire, u64::MAX, ANY).unwrap();
        let owned = OwnedView64::new(wire.clone(), u64::MAX, ANY).unwrap();
        assert_eq!(owned.cardinality(), set.len() as u64);
        assert_eq!(owned.is_empty(), set.is_empty());
        let mut keys = vec![
            0,
            1,
            u64::from(u32::MAX),
            1 << 32,
            (1 << 32) + 1,
            1 << 63,
            u64::MAX,
        ];
        for &m in set.iter().step_by(set.len() / 300 + 1) {
            let (down, up) = (m.wrapping_sub(1), m.wrapping_add(1));
            keys.extend([m, down, up, m ^ 1 << 32, m ^ 1 << 63, m & 0xffff_ffff]);
        }
        keys.extend((0..200).map(|_| rng.next()));
        for key in keys {
            let want = set.contains(&key);
            assert_eq!(owned.contains(key), want, "round {round} key {key}");
            assert_eq!(borrowed.contains(key), want);
            let low = owned.bucket((key >> 32) as u32);
            assert_eq!(low.is_some_and(|b| b.contains(key as u32)), want);
        }
        for high in [0, 1, 0x8000_0000, u32::MAX] {
            let want = set.range(u64::from(high) << 32..=u64::from(high) << 32 | 0xffff_ffff);
            let got = owned.bucket(high).map_or(0, |b| b.cardinality());
            assert_eq!(got, want.count() as u64);
        }
        assert_eq!(owned.intersection_count(&owned), set.len() as u64);
        if let Some((other, view)) = &previous {
            let want = set.intersection(other).count() as u64;
            assert_eq!(owned.intersection_count(view), want, "round {round}");
            assert_eq!(view.intersection_count(&owned), want);
        }
        previous = Some((set, owned));
    }
}

fn is_send_sync_static<T: Send + Sync + 'static>(_: &T) {}

#[test]
fn views_outlive_their_source_and_cross_threads() {
    let set: BTreeSet<u64> = [3, 1 << 32, (1 << 40) + 9, u64::MAX].into();
    let views: Vec<OwnedView64<Arc<[u8]>>> = {
        let wire = wire64(&set, || true);
        let shared: Arc<[u8]> = wire.into();
        (0..4)
            .map(|_| OwnedView64::new(shared.clone(), 4, ANY).unwrap())
            .collect()
    };
    is_send_sync_static(&views[0]);
    // Reuse freed memory before reading through the surviving references.
    let churn: Vec<Vec<u8>> = (0..64).map(|i| vec![i as u8; 4096]).collect();
    let moved = Box::new(views);
    let handles: Vec<_> = (*moved)
        .into_iter()
        .map(|view| {
            let set = set.clone();
            std::thread::spawn(move || {
                let copy = view.clone();
                drop(view);
                set.iter().all(|&m| copy.contains(m))
                    && !copy.contains(4)
                    && copy.intersection_count(&copy) == 4
            })
        })
        .collect();
    assert!(handles.into_iter().all(|h| h.join().unwrap()));
    assert_eq!(churn.len(), 64);

    let narrow: BTreeSet<u32> = (0..70_000).collect();
    let view = {
        let wire = wire32(&narrow, || false);
        OwnedView32::new(wire, 70_000, ANY).unwrap()
    };
    is_send_sync_static(&view);
    let view = std::thread::spawn(move || view).join().unwrap();
    assert!(view.contains(69_999) && !view.contains(70_000));
    assert!(format!("{view:?}").contains("70000"));
}

#[test]
fn limits_and_damage_match_the_borrowed_views() {
    let narrow: BTreeSet<u32> = [1, 2, 3, 70_000, 70_001, u32::MAX].into();
    let wide: BTreeSet<u64> = [1, 2, 1 << 32, u64::MAX - 1, u64::MAX].into();
    for runs in [false, true] {
        let a = wire32(&narrow, || runs);
        let b = wire64(&wide, || runs);
        assert!(OwnedView32::new(&a[..], 6, a.len()).is_ok());
        assert!(OwnedView64::new(&b[..], 5, b.len()).is_ok());
        assert_eq!(OwnedView32::new(&a[..], 5, ANY).unwrap_err(), Error::Limit);
        assert_eq!(OwnedView64::new(&b[..], 4, ANY).unwrap_err(), Error::Limit);
        assert_eq!(
            OwnedView32::new(&a[..], 6, a.len() - 1).unwrap_err(),
            Error::Limit
        );
        assert_eq!(
            OwnedView64::new(&b[..], 5, b.len() - 1).unwrap_err(),
            Error::Limit
        );
        // A payload for one width is not a payload for the other.
        assert!(OwnedView64::new(&a[..], u64::MAX, ANY).is_err());
        assert!(OwnedView32::new(&b[..], u64::MAX, ANY).is_err());
        for cut in 0..a.len() {
            assert!(
                OwnedView32::new(&a[..cut], u64::MAX, ANY).is_err(),
                "cut {cut}"
            );
        }
        for cut in 1..b.len() {
            assert!(
                OwnedView64::new(&b[..cut], u64::MAX, ANY).is_err(),
                "cut {cut}"
            );
        }
        let mut long = a.clone();
        long.push(0);
        assert_eq!(
            OwnedView32::new(long, u64::MAX, ANY).unwrap_err(),
            Error::InvalidData
        );
        // Every single-byte change is refused or yields a self-consistent view,
        // and the owned and borrowed constructors always agree.
        for at in 0..a.len() {
            for flip in [1u8, 0x80, 0xff] {
                let mut bad = a.clone();
                bad[at] ^= flip;
                let borrowed = View32::new(&bad, u64::MAX, ANY).map(|v| v.cardinality());
                let owned = OwnedView32::new(bad.clone(), u64::MAX, ANY);
                assert_eq!(owned.as_ref().map(|v| v.cardinality()).ok(), borrowed.ok());
                if let Ok(view) = owned {
                    assert_eq!(view.intersection_count(&view), view.cardinality());
                    for key in narrow.iter().flat_map(|&m| [m, m ^ 1, m ^ 0x1_0000]) {
                        let _ = view.contains(key);
                    }
                }
            }
        }
        for at in 0..b.len() {
            let mut bad = b.clone();
            bad[at] ^= 0x41;
            let borrowed = View64::new(&bad, u64::MAX, ANY).map(|v| v.cardinality());
            let owned = OwnedView64::new(bad.clone(), u64::MAX, ANY);
            assert_eq!(owned.as_ref().map(|v| v.cardinality()).ok(), borrowed.ok());
            if let Ok(view) = owned {
                assert_eq!(view.intersection_count(&view), view.cardinality());
                for key in wide.iter().flat_map(|&m| [m, m ^ 1, m ^ 1 << 32]) {
                    let _ = view.contains(key);
                }
            }
        }
    }
}

/// Breaks the `StableBytes` promise on purpose: later borrows differ.
struct Shifting {
    stages: [Vec<u8>; 3],
    stage: Arc<AtomicU8>,
}

impl AsRef<[u8]> for Shifting {
    fn as_ref(&self) -> &[u8] {
        &self.stages[usize::from(self.stage.load(Ordering::Relaxed))]
    }
}

impl StableBytes for Shifting {}

#[test]
fn probes_do_not_check_the_payload_again() {
    let good = wire32(&[10, 20, 30].into(), || false);
    // Same table, but the array is no longer increasing. Every full check
    // refuses these bytes, so a probe that still answers did not run one.
    let mut unsorted = good.clone();
    let body = unsorted.len() - 6;
    unsorted[body..].copy_from_slice(&[30, 0, 20, 0, 10, 0]);
    assert!(View32::new(&unsorted, u64::MAX, ANY).is_err());
    assert!(OwnedView32::new(unsorted.clone(), u64::MAX, ANY).is_err());

    let stage = Arc::new(AtomicU8::new(0));
    let owner = Shifting {
        stages: [good, unsorted, Vec::new()],
        stage: stage.clone(),
    };
    let view = OwnedView32::new(owner, 3, ANY).unwrap();
    assert!(view.contains(10) && view.contains(20) && view.contains(30));

    // Limit of the design, kept as a counterexample: an owner that changes
    // its bytes after the check gets an answer about the wrong bytes or a
    // panic. It cannot get undefined behaviour, as the crate has no `unsafe`.
    stage.store(1, Ordering::Relaxed);
    let quiet = std::panic::AssertUnwindSafe(|| {
        (
            view.cardinality(),
            [10, 20, 30, 40].map(|k| view.contains(k)),
        )
    });
    let (members, found) = std::panic::catch_unwind(quiet).expect("no check, so no refusal");
    assert_eq!(members, 3, "the count is cached");
    assert!(!found[3]);
    stage.store(2, Ordering::Relaxed);
    let gone = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| view.contains(20)));
    assert!(gone.is_err(), "missing bytes panic");
    stage.store(0, Ordering::Relaxed);
    assert!(
        view.contains(20),
        "the same view answers again for the checked bytes"
    );
}
