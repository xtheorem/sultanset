//! Compare edits with an independent BTreeSet of whole keys.
use std::collections::BTreeSet;
use sultanset::{Count, Domain, Error, evolving::MutableSet};

/// Bytes in the bitmap of a full 65,536-address window.
const BITMAP: usize = 8192;

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ z >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ z >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ z >> 31
    }
}

fn key(domain: Domain, value: u64) -> Vec<u8> {
    let mut key = vec![0; domain.byte_len()];
    for (out, byte) in key.iter_mut().rev().zip(value.to_le_bytes()) {
        *out = byte;
    }
    key
}

fn check(set: &MutableSet, model: &BTreeSet<Vec<u8>>) {
    assert_eq!(set.len(), model.len());
    assert_eq!(set.is_empty(), model.is_empty());
    let packed = set.to_packed(model.len()).unwrap();
    assert_eq!(packed.cardinality(), &Count::from(model.len() as u64));
    assert!(packed.packed_keys().unwrap().eq(model.iter()));
    let tail = set.domain().byte_len().saturating_sub(2);
    let windows: BTreeSet<_> = model.iter().map(|key| &key[..tail]).collect();
    assert_eq!(set.stats().regions, windows.len());
    assert!(set.stats().dense_regions <= windows.len());
}

/// Keys at both ends, around window boundaries and scattered between.
fn candidates(domain: Domain, random: &mut Random) -> Vec<Vec<u8>> {
    let mut keys = BTreeSet::new();
    let mut add = |key: Vec<u8>| {
        if domain.address(&key).is_ok() {
            keys.insert(key);
        }
    };
    for value in (0..300).chain(65_530..65_545).chain(131_070..131_075) {
        if domain.byte_len() >= 8 || value >> (8 * domain.byte_len()) == 0 {
            add(key(domain, value));
        }
    }
    let end = domain.length().to_be_bytes();
    let mut last = vec![0; domain.byte_len().max(end.len())];
    let start = last.len() - end.len();
    last[start..].copy_from_slice(&end);
    for _ in 0..200 {
        for byte in last.iter_mut().rev() {
            *byte = byte.wrapping_sub(1);
            if *byte != u8::MAX {
                break;
            }
        }
        add(last[last.len() - domain.byte_len()..].to_vec());
    }
    for _ in 0..200 {
        let mut key: Vec<u8> = (0..domain.byte_len())
            .map(|_| random.next() as u8)
            .collect();
        key[0] &= u8::MAX >> (8 * domain.byte_len() - domain.width());
        add(key);
    }
    keys.into_iter().collect()
}

#[test]
fn random_edits_match_a_model_at_every_kind_of_width() -> Result<(), Error> {
    let mut random = Random(21);
    let mut domains = Vec::new();
    for width in [1, 2, 7, 8, 9, 15, 16, 17, 23, 24, 63, 64, 65, 1023, 1024] {
        domains.push(Domain::new(width)?);
    }
    for (width, length) in [
        (1, 1),
        (8, 200),
        (9, 257),
        (16, 65_535),
        (17, 65_537),
        (64, 65_536),
        (64, 65_700),
        (1024, 131_073),
    ] {
        domains.push(Domain::with_len(width, length)?);
    }
    for domain in domains {
        let keys = candidates(domain, &mut random);
        for auto in [None, Some(0), Some(usize::MAX)] {
            let mut set = MutableSet::new(domain);
            if let Some(max_bytes) = auto {
                set = set.with_auto(max_bytes);
            }
            let mut model = BTreeSet::new();
            for step in 0..4000 {
                let key = &keys[random.next() as usize % keys.len()];
                let odds = if step / 1000 % 2 == 0 { 8 } else { 2 };
                let present = random.next() % 10 < odds;
                assert_eq!(set.contains_bytes(key)?, model.contains(key));
                let changed = if present {
                    model.insert(key.clone())
                } else {
                    model.remove(key)
                };
                assert_eq!(set.assign(key, present)?, changed);
                assert_eq!(set.contains_bytes(key)?, present);
                if step % 500 == 499 {
                    check(&set, &model);
                    set.optimize(random.next() as usize % (4 * BITMAP))?;
                    check(&set, &model);
                }
            }
            for key in &keys {
                assert_eq!(set.contains_bytes(key)?, model.contains(key));
            }
        }
    }
    Ok(())
}

#[test]
fn batches_match_a_model_and_count_each_change_once() -> Result<(), Error> {
    let mut random = Random(22);
    for width in [9, 17, 64, 1024] {
        let domain = Domain::new(width)?;
        let keys = candidates(domain, &mut random);
        let mut set = MutableSet::new(domain).with_auto(BITMAP);
        let mut model = BTreeSet::new();
        for round in 0..60 {
            let present = round % 3 != 2;
            let batch: Vec<_> = (0..random.next() % 400)
                .map(|_| keys[random.next() as usize % keys.len()].clone())
                .collect();
            let mut changed = 0;
            for key in &batch {
                changed += usize::from(if present {
                    model.insert(key.clone())
                } else {
                    model.remove(key)
                });
            }
            assert_eq!(set.assign_batch(&batch.concat(), present)?, changed);
            check(&set, &model);
        }
        assert_eq!(set.assign_batch(&[], true)?, 0);
        set.assign_batch(&keys.concat(), false)?;
        assert!(set.is_empty());
        assert_eq!(set.stats().retained_bytes, 0);
    }
    Ok(())
}

#[test]
fn invalid_keys_change_nothing() -> Result<(), Error> {
    let domain = Domain::with_len(9, 300)?;
    let mut set = MutableSet::new(domain);
    set.insert(&[0, 7])?;
    let before = set.stats();
    for (bad, error) in [
        (&[7][..], Error::WrongLength),
        (&[], Error::WrongLength),
        (&[0, 0, 7], Error::WrongLength),
        (&[2, 0], Error::NonzeroPadding),
        (&[1, 44], Error::OutOfDomain),
    ] {
        assert_eq!(set.contains_bytes(bad), Err(error));
        assert_eq!(set.assign(bad, true), Err(error));
        assert_eq!(set.assign(bad, false), Err(error));
    }
    for (bad, error) in [
        (&[0, 1, 0][..], Error::WrongLength),
        (&[0, 1, 2, 0], Error::NonzeroPadding),
        (&[0, 1, 1, 44], Error::OutOfDomain),
    ] {
        assert_eq!(set.assign_batch(bad, true), Err(error));
        assert_eq!(set.assign_batch(bad, false), Err(error));
    }
    assert_eq!((set.len(), set.stats()), (1, before));
    assert!(set.insert(&[1, 43])?);

    let mut empty = MutableSet::new(Domain::with_len(1024, 0)?).with_auto(usize::MAX);
    assert_eq!(empty.insert(&[0; 128]), Err(Error::OutOfDomain));
    assert_eq!(empty.optimize(usize::MAX)?, 0);
    assert_eq!(empty.to_packed(0)?.cardinality(), &0.into());
    Ok(())
}

#[test]
fn the_output_limit_counts_members() -> Result<(), Error> {
    let domain = Domain::new(1024)?;
    let mut set = MutableSet::new(domain);
    set.insert(&[255; 128])?;
    set.insert(&[0; 128])?;
    assert!(matches!(set.to_packed(1), Err(Error::OutputLimit)));
    assert_eq!(set.to_packed(2)?.cardinality(), &2.into());
    Ok(())
}

fn fill(set: &mut MutableSet, window: u64, count: u64) -> Result<(), Error> {
    let domain = set.domain();
    let keys: Vec<_> = (0..count)
        .flat_map(|offset| key(domain, window << 16 | offset))
        .collect();
    set.assign_batch(&keys, true)?;
    Ok(())
}

#[test]
fn optimize_is_explicit_and_switches_exactly_at_the_smaller_form() -> Result<(), Error> {
    let domain = Domain::new(32)?;
    let mut set = MutableSet::new(domain);
    fill(&mut set, 3, 4096)?;
    // 4,096 offsets take as much room as the bitmap, so nothing is gained.
    assert_eq!(set.optimize(usize::MAX)?, 0);
    set.insert(&key(domain, 3 << 16 | 4096))?;
    assert_eq!(set.stats().conversions, 0);
    let before = set.stats().retained_bytes;
    assert_eq!(set.optimize(usize::MAX)?, 1);
    assert_eq!(set.optimize(usize::MAX)?, 0);
    let stats = set.stats();
    assert_eq!((stats.dense_regions, stats.conversions), (1, 1));
    assert_eq!(stats.conversion_bytes, BITMAP);
    assert!(stats.retained_bytes < before);

    set.remove(&key(domain, 3 << 16))?;
    assert_eq!(set.optimize(usize::MAX)?, 0);
    set.remove(&key(domain, 3 << 16 | 1))?;
    assert_eq!(set.optimize(2 * 4095 - 1)?, 0);
    assert_eq!(set.optimize(2 * 4095)?, 1);
    assert_eq!(set.stats().dense_regions, 0);
    assert_eq!(set.len(), 4095);

    // A fully occupied window is the largest a region can be.
    fill(&mut set, 3, 65_536)?;
    assert_eq!(set.optimize(BITMAP)?, 1);
    assert_eq!(set.len(), 65_536);
    let model = (0..65_536).map(|v| key(domain, 3 << 16 | v)).collect();
    check(&set, &model);
    Ok(())
}

#[test]
fn a_budget_covers_one_call_and_repeated_calls_finish() -> Result<(), Error> {
    let mut set = MutableSet::new(Domain::new(64)?);
    for window in 0..5 {
        fill(&mut set, window, 5000)?;
    }
    fill(&mut set, 9, 10)?;
    let copy = set.clone();
    assert_eq!(set.optimize(BITMAP - 1)?, 0);
    let mut converted = Vec::new();
    for _ in 0..4 {
        let before = set.stats().conversion_bytes;
        converted.push(set.optimize(2 * BITMAP + 5)?);
        assert!(set.stats().conversion_bytes - before <= 2 * BITMAP + 5);
    }
    assert_eq!(converted, [2, 2, 1, 0]);
    assert_eq!(copy.stats().dense_regions, 0);
    let expected = copy.to_packed(copy.len())?;
    assert!(
        set.to_packed(set.len())?
            .packed_keys()?
            .eq(expected.packed_keys()?)
    );

    // The automatic budget is per call too, shared by a whole batch.
    let mut set = MutableSet::new(Domain::new(64)?).with_auto(2 * BITMAP);
    let batch: Vec<_> = (0..5u64)
        .flat_map(|w| (0..6000u64).flat_map(move |v| (w << 16 | v).to_be_bytes()))
        .collect();
    set.assign_batch(&batch, true)?;
    assert_eq!(set.stats().conversions, 2);
    // One more edit to a waiting region is enough.
    set.insert(&(4u64 << 16 | 6000).to_be_bytes())?;
    assert_eq!(set.stats().conversions, 3);
    let mut set = MutableSet::new(Domain::new(64)?).with_auto(BITMAP - 1);
    fill(&mut set, 0, 65_536)?;
    assert_eq!(set.stats().conversions, 0);
    Ok(())
}

#[test]
fn auto_waits_for_clear_evidence_in_both_directions() -> Result<(), Error> {
    let domain = Domain::new(32)?;
    let mut set = MutableSet::new(domain).with_auto(usize::MAX);
    let mut converted_at = Vec::new();
    for value in 0..65_536u64 {
        let before = set.stats();
        set.insert(&key(domain, value))?;
        if set.stats().conversions > before.conversions {
            assert!(set.stats().retained_bytes < before.retained_bytes);
            converted_at.push(set.len());
        }
    }
    for value in (1..65_536u64).rev() {
        let before = set.stats().conversions;
        set.remove(&key(domain, value))?;
        if set.stats().conversions > before {
            converted_at.push(set.len());
        }
    }
    assert_eq!(converted_at, [5120, 2048]);
    // Edits that change nothing are not evidence.
    let mut set = MutableSet::new(domain);
    fill(&mut set, 0, 5000)?;
    assert_eq!(set.optimize(BITMAP)?, 1);
    let mut set = set.with_auto(usize::MAX);
    for value in 0..4500u64 {
        set.remove(&key(domain, value))?;
        set.remove(&key(domain, value))?;
    }
    assert_eq!(set.stats().conversions, 2);
    Ok(())
}

/// Swing one region between `low` and `high` members.
fn swing(set: &mut MutableSet, low: u64, high: u64, cycles: usize) -> Result<(), Error> {
    let domain = set.domain();
    for _ in 0..cycles {
        for value in low..high {
            set.insert(&key(domain, value))?;
        }
        for value in (low..high).rev() {
            set.remove(&key(domain, value))?;
        }
    }
    Ok(())
}

#[test]
fn oscillation_inside_the_band_never_converts() -> Result<(), Error> {
    // Around the point where the two forms are equal in size.
    let mut set = MutableSet::new(Domain::new(32)?).with_auto(usize::MAX);
    fill(&mut set, 0, 4096)?;
    swing(&mut set, 4096, 4106, 5000)?;
    assert_eq!(set.stats().conversions, 0);
    // Single-key flapping across the upper threshold converts once.
    fill(&mut set, 0, 5119)?;
    swing(&mut set, 5119, 5121, 20_000)?;
    assert_eq!(set.stats().conversions, 1);
    Ok(())
}

#[test]
fn repeated_reversals_back_off_and_a_lasting_change_still_converts() -> Result<(), Error> {
    let domain = Domain::new(32)?;
    let mut set = MutableSet::new(domain).with_auto(usize::MAX);
    // The widest band crossing with the fewest edits, 200 times.
    fill(&mut set, 0, 2048)?;
    swing(&mut set, 2048, 5120, 200)?;
    let edits = 2048 + 2 * 200 * 3072;
    let conversions = set.stats().conversions;
    // Without backoff every half cycle would convert, 400 times.
    assert!((3..=30).contains(&conversions), "{conversions}");
    assert!(set.stats().conversion_bytes <= 8 * edits);

    // Now fill for good. The region must become a bitmap and stay one.
    for value in 0..65_536 {
        set.insert(&key(domain, value))?;
    }
    swing(&mut set, 60_000, 65_536, 20)?;
    assert_eq!(set.stats().dense_regions, 1);
    Ok(())
}

#[test]
fn automatic_conversion_costs_at_most_eight_bytes_per_edit() -> Result<(), Error> {
    // Drive every threshold the policy could use, at several window sizes.
    for width in [6, 8, 10, 12, 16, 20] {
        let domain = Domain::new(width)?;
        let window = 1u64 << width.min(16);
        for (low, high) in [(0, window), (window / 32, window / 12), (1, 40)] {
            let mut set = MutableSet::new(domain).with_auto(usize::MAX);
            let mut edits = 0;
            for _ in 0..12 {
                for present in [true, false] {
                    for value in low..high {
                        edits += usize::from(set.assign(&key(domain, value), present)?);
                        assert!(set.stats().conversion_bytes <= 8 * edits);
                    }
                }
            }
        }
    }
    Ok(())
}

/// Edit, probe and heap costs. Prints CSV and checks answers, not times.
/// cargo test --release --test m21_evolving -- --ignored --nocapture
mod cost {
    use super::*;
    use std::{
        alloc::{GlobalAlloc, Layout, System},
        collections::HashSet,
        hint::black_box,
        sync::atomic::{AtomicUsize, Ordering::Relaxed},
        time::Instant,
    };
    use sultanset::Set;

    /// Bytes requested and not yet freed, excluding allocator overhead.
    struct Counted;
    static LIVE: AtomicUsize = AtomicUsize::new(0);

    // SAFETY: every call is forwarded unchanged to the system allocator.
    // The provided realloc allocates, copies and frees through these methods.
    unsafe impl GlobalAlloc for Counted {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            LIVE.fetch_add(layout.size(), Relaxed);
            unsafe { System.alloc(layout) }
        }
        unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
            LIVE.fetch_sub(layout.size(), Relaxed);
            unsafe { System.dealloc(at, layout) }
        }
    }

    #[global_allocator]
    static ALLOCATOR: Counted = Counted;

    trait Engine {
        fn assign(&mut self, key: &[u8], present: bool);
        fn contains(&self, key: &[u8]) -> bool;
        /// Called every 65,536 edits.
        fn maintain(&mut self) {}
        fn stats(&self) -> (usize, usize) {
            (0, 0)
        }
    }

    impl Engine for MutableSet {
        fn assign(&mut self, key: &[u8], present: bool) {
            MutableSet::assign(self, key, present).unwrap();
        }
        fn contains(&self, key: &[u8]) -> bool {
            self.contains_bytes(key).unwrap()
        }
        fn stats(&self) -> (usize, usize) {
            (self.stats().retained_bytes, self.stats().conversions)
        }
    }

    struct Periodic(MutableSet);
    impl Engine for Periodic {
        fn assign(&mut self, key: &[u8], present: bool) {
            self.0.assign(key, present).unwrap();
        }
        fn contains(&self, key: &[u8]) -> bool {
            self.0.contains_bytes(key).unwrap()
        }
        fn maintain(&mut self) {
            self.0.optimize(usize::MAX).unwrap();
        }
        fn stats(&self) -> (usize, usize) {
            Engine::stats(&self.0)
        }
    }

    impl Engine for Set {
        fn assign(&mut self, key: &[u8], present: bool) {
            Set::assign(self, key, present).unwrap();
        }
        fn contains(&self, key: &[u8]) -> bool {
            self.contains_bytes(key).unwrap()
        }
    }

    impl<const N: usize> Engine for HashSet<[u8; N]> {
        fn assign(&mut self, key: &[u8], present: bool) {
            let key = key.try_into().unwrap();
            if present {
                self.insert(key);
            } else {
                self.remove(&key);
            }
        }
        fn contains(&self, key: &[u8]) -> bool {
            HashSet::contains(self, <&[u8; N]>::try_from(key).unwrap())
        }
    }

    impl<const N: usize> Engine for BTreeSet<[u8; N]> {
        fn assign(&mut self, key: &[u8], present: bool) {
            let key = key.try_into().unwrap();
            if present {
                self.insert(key);
            } else {
                self.remove(&key);
            }
        }
        fn contains(&self, key: &[u8]) -> bool {
            BTreeSet::contains(self, <&[u8; N]>::try_from(key).unwrap())
        }
    }

    type Make = (&'static str, fn(Domain) -> Box<dyn Engine>);

    fn engines<const N: usize>(with_set: bool) -> Vec<Make> {
        let mut engines: Vec<Make> = vec![
            ("default", |d| Box::new(MutableSet::new(d))),
            ("periodic", |d| Box::new(Periodic(MutableSet::new(d)))),
            ("auto", |d| {
                Box::new(MutableSet::new(d).with_auto(usize::MAX))
            }),
            ("hashset", |_| Box::new(HashSet::<[u8; N]>::new())),
            ("btreeset", |_| Box::new(BTreeSet::<[u8; N]>::new())),
        ];
        if with_set {
            engines.push(("set", |d| Box::new(Set::from_u64(d, &[]).unwrap())));
        }
        engines
    }

    fn shuffle<T>(items: &mut [T], random: &mut Random) {
        for i in (1..items.len()).rev() {
            items.swap(i, random.next() as usize % (i + 1));
        }
    }

    struct Trace {
        name: &'static str,
        domain: Domain,
        edits: Vec<(Vec<u8>, bool)>,
        probes: Vec<Vec<u8>>,
    }

    fn run(trace: &Trace, engines: &[Make]) {
        let mut model = HashSet::new();
        for (key, present) in &trace.edits {
            if *present {
                model.insert(key);
            } else {
                model.remove(key);
            }
        }
        let hits = trace.probes.iter().filter(|k| model.contains(k)).count();
        // Rotate the starting engine so that none always runs first.
        let mut rows = vec![Vec::new(); engines.len()];
        for round in 0..3 {
            for turn in 0..engines.len() {
                let at = (round + turn) % engines.len();
                let start = LIVE.load(Relaxed);
                let mut set = engines[at].1(trace.domain);
                let clock = Instant::now();
                for (index, (key, present)) in trace.edits.iter().enumerate() {
                    set.assign(key, *present);
                    if index % 65_536 == 65_535 {
                        set.maintain();
                    }
                }
                let edit = clock.elapsed().as_nanos() as f64 / trace.edits.len() as f64;
                let heap = LIVE.load(Relaxed) - start;
                let clock = Instant::now();
                let found = trace.probes.iter().filter(|k| set.contains(k)).count();
                let probe = clock.elapsed().as_nanos() as f64 / trace.probes.len() as f64;
                assert_eq!(black_box(found), hits);
                rows[at].push((edit, probe, heap, set.stats()));
            }
        }
        for ((name, _), mut runs) in engines.iter().zip(rows) {
            let (_, _, heap, (retained, conversions)) = runs[0];
            runs.sort_by(|a, b| a.0.total_cmp(&b.0));
            let edit = runs[1].0;
            runs.sort_by(|a, b| a.1.total_cmp(&b.1));
            println!(
                "{},{name},{},{edit:.0},{:.0},{heap},{retained},{conversions}",
                trace.name,
                model.len(),
                runs[1].1
            );
        }
    }

    #[test]
    #[ignore = "measurement"]
    fn edits_probes_and_heap() {
        let mut random = Random(2105);
        let word = Domain::new(64).unwrap();
        println!("trace,engine,members,edit_ns,probe_ns,heap,retained,conversions");

        // 40 windows, 20,000 members in each, inserted in random order.
        let mut offsets: Vec<u64> = (0..65_536).collect();
        let mut values = Vec::new();
        for window in 0..40u64 {
            shuffle(&mut offsets, &mut random);
            values.extend(offsets[..20_000].iter().map(|v| (window * 977) << 16 | v));
        }
        shuffle(&mut values, &mut random);
        let probes = (0..500_000)
            .map(|_| {
                let value = ((random.next() % 40 * 977) << 16) | (random.next() % 65_536);
                value.to_be_bytes().to_vec()
            })
            .collect();
        let clustered = Trace {
            name: "clustered64",
            domain: word,
            edits: values
                .iter()
                .map(|v| (v.to_be_bytes().to_vec(), true))
                .collect(),
            probes,
        };
        run(&clustered, &engines::<8>(false));

        // Eight windows swing between about 1,000 and 8,000 members.
        let mut edits = Vec::new();
        let mut pool: Vec<u64> = (0..8u64)
            .flat_map(|w| (0..8000).map(move |v| (w << 16) | (v * 8)))
            .collect();
        for _ in 0..12 {
            shuffle(&mut pool, &mut random);
            edits.extend(pool.iter().map(|v| (v.to_be_bytes().to_vec(), true)));
            shuffle(&mut pool, &mut random);
            edits.extend(
                pool[..56_000]
                    .iter()
                    .map(|v| (v.to_be_bytes().to_vec(), false)),
            );
        }
        let reversals = Trace {
            name: "reversals64",
            domain: word,
            edits,
            probes: clustered.probes,
        };
        run(&reversals, &engines::<8>(true));

        for (name, width, count) in [
            ("scattered64", 64, 100_000),
            ("scattered1024", 1024, 20_000),
        ] {
            let keys: Vec<Vec<u8>> = (0..2 * count)
                .map(|_| (0..width / 8).map(|_| random.next() as u8).collect())
                .collect();
            let trace = Trace {
                name,
                domain: Domain::new(width).unwrap(),
                edits: keys[..count].iter().map(|k| (k.clone(), true)).collect(),
                probes: keys[count / 2..count * 3 / 2].to_vec(),
            };
            if width == 64 {
                run(&trace, &engines::<8>(true));
            } else {
                run(&trace, &engines::<128>(true));
            }
        }
    }
}
