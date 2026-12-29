//! Public API regressions from the M9 exactness review.
use sultanset::adaptive::{AdaptiveSet, Decision, Layout, Options};
use sultanset::{Domain, Error, Prepared32};

fn check_pair(left: &[u32], right: &[u32]) {
    let expected = left
        .iter()
        .filter(|k| right.binary_search(k).is_ok())
        .count();
    let a = Prepared32::from_sorted(left).unwrap();
    let b = Prepared32::from_sorted(right).unwrap();
    assert_eq!(a.intersection_count(&b), expected);
    assert_eq!(b.intersection_count(&a), expected);
}

#[test]
fn largest_steps_and_neighboring_phases() {
    let max = i64::from(u32::MAX);
    let steps = [max / 2, max / 2 - 1, 1_134_903_170, 1_836_311_903, max / 3];
    let progression = |first: i64, step: i64| {
        (first..=max)
            .step_by(step as usize)
            .map(|v| v as u32)
            .collect::<Vec<_>>()
    };
    for step in steps {
        for start in [0, max % step] {
            let left = progression(start, step);
            for &key in &left {
                for other in steps {
                    for index in 0..=max / other {
                        for delta in -1..=1 {
                            let first = i64::from(key) - index * other + delta;
                            if first >= 0 && first + 2 * other <= max {
                                check_pair(&left, &progression(first, other));
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn last_prefix_bitmap_window() {
    let base = 0xffff_0000;
    let window: Vec<u32> = (base + 18_001..=u32::MAX)
        .filter(|x| x % 3 == 1 || x % 7 == 0)
        .collect();
    for step in (60..=70).chain(127..=129) {
        for start in [base, base + 18_033] {
            let keys: Vec<_> = (start..=u32::MAX).step_by(step).collect();
            assert!(keys.len() > window.len() / 64);
            check_pair(&keys, &window);
        }
    }
}

#[test]
fn zero_in_sparse_low_words() {
    // Stay above public dispatch thresholds. After removing zero there
    // are four full vectors, with or without a one-element remainder.
    let keys = |zero: bool, n: u32, gap: u32| {
        zero.then_some(0)
            .into_iter()
            .chain((1..n).map(|i| i * gap))
            .chain([65_535])
            .collect::<Vec<_>>()
    };
    for n in [32, 33] {
        for m in [32, 33] {
            for (a, b) in [(true, true), (true, false), (false, true)] {
                check_pair(&keys(a, n, 1500), &keys(b, m, 1000));
            }
        }
    }
}

fn inventory(private: u64, other: u64) -> Vec<u64> {
    let mut keys = Vec::new();
    for high in [0, private] {
        keys.extend((0..1024).map(|i| high | (i << 1) | 1));
    }
    // One hit in the other core and one shared exception.
    keys.extend([other | 17, 2]);
    keys.sort_unstable();
    keys
}

#[test]
fn mismatched_masks_and_crossing_exceptions() {
    let domain = Domain::new(64).unwrap();
    let build = |a, b| {
        let bytes = domain.sorted_u64(inventory(a, b)).unwrap();
        let options = Options::default().with_layout(Layout::DenseExceptions);
        let (set, report) = AdaptiveSet::try_import(domain, bytes, options).unwrap();
        assert!(
            report
                .offers()
                .iter()
                .any(|c| c.layout == set.layout() && c.exceptions == 2)
        );
        set
    };
    let a = build(1 << 14, 1 << 16);
    let b = build(1 << 16, 1 << 14);
    assert_eq!(a.overlap(&b).unwrap(), 1027.into());
    assert_eq!(b.overlap(&a).unwrap(), 1027.into());
}

#[test]
fn exact_peak_and_one_byte_short() {
    let domain = Domain::new(64).unwrap();
    let keys = domain.sorted_u64(inventory(1 << 14, 1 << 16)).unwrap();
    for layout in [
        Layout::Packed,
        Layout::Projected,
        Layout::MaskedList,
        Layout::Dense,
        Layout::MaskedExceptions,
        Layout::DenseExceptions,
    ] {
        let options = Options::default()
            .with_layout(layout)
            .with_max_bytes(1 << 20);
        let mut input = Vec::with_capacity(keys.len() + 100);
        input.extend_from_slice(&keys);
        let (ptr, capacity) = (input.as_ptr(), input.capacity());
        let refused = |input, max| {
            let e =
                AdaptiveSet::try_import(domain, input, options.with_max_bytes(max)).unwrap_err();
            assert_eq!(e.error, Error::Capacity);
            assert_eq!((e.input.as_ptr(), e.input.capacity()), (ptr, capacity));
            assert_eq!(e.input, keys);
            e
        };
        let mut e = refused(input, capacity - 1);
        assert_eq!(e.decision, None);
        let (_, quote) = AdaptiveSet::try_import(domain, keys.clone(), options).unwrap();
        let price = quote
            .offers()
            .iter()
            .find(|c| c.layout == layout)
            .unwrap()
            .bytes
            .unwrap();
        let packed = layout == Layout::Packed;
        let peak = capacity + if packed { 0 } else { price };
        if !packed {
            e = refused(e.input, peak - 1);
            assert_eq!(e.decision, Some(Decision::PeakLimit));
        }
        let (set, report) =
            AdaptiveSet::try_import(domain, e.input, options.with_max_bytes(peak)).unwrap();
        assert_eq!(set.layout(), layout);
        assert_eq!(report.peak_bytes, peak);
        assert_eq!(report.retained_bytes, set.retained_bytes());
        assert_eq!(set.retained_bytes(), if packed { capacity } else { price });
        assert!(set.iter().flatten().eq(keys.iter().copied()));
    }
}

#[test]
fn bitmap_guard_counts_the_whole_layout() {
    let domain = Domain::new(64).unwrap();
    let options = Options::default().with_layout(Layout::Dense);
    let keys = |bits: u32| domain.sorted_u64([0, (1u64 << bits) - 1]).unwrap();
    let small = AdaptiveSet::try_import(domain, keys(18), options)
        .unwrap()
        .0;
    assert!(small.retained_bytes() < 65536);
    let e = AdaptiveSet::try_import(domain, keys(19), options).unwrap_err();
    assert_eq!(e.decision, Some(Decision::LimitRequired));
    let (_, report) =
        AdaptiveSet::try_import(domain, e.input, options.with_max_bytes(128 << 10)).unwrap();
    assert!(report.retained_bytes > 65536);
}
