//! Refused imports must allocate nothing large, say why and return the input.
use sultanset::{
    Domain, Error,
    adaptive::{AdaptiveSet, Decision, ImportError, Layout, Options, Selection},
};

const LAYOUTS: [Layout; 6] = [
    Layout::Packed,
    Layout::Projected,
    Layout::MaskedList,
    Layout::Dense,
    Layout::MaskedExceptions,
    Layout::DenseExceptions,
];

fn options(force: Option<Layout>, max_bytes: usize) -> Options {
    Options {
        force,
        max_bytes,
        ..Options::default()
    }
}

fn raw(keys: impl IntoIterator<Item = u64>) -> Vec<u8> {
    let mut keys: Vec<_> = keys.into_iter().collect();
    keys.sort_unstable();
    keys.dedup();
    keys.into_iter().flat_map(u64::to_be_bytes).collect()
}

/// Import, checking that a refusal hands back the very same allocation.
fn import(d: Domain, input: &[u8], capacity: usize, o: Options) -> Result<Selection, ImportError> {
    let mut bytes = Vec::with_capacity(capacity);
    bytes.extend_from_slice(input);
    let (ptr, capacity) = (bytes.as_ptr(), bytes.capacity());
    match AdaptiveSet::try_import(d, bytes, o) {
        Ok((set, report)) => {
            assert!(set.iter().flatten().eq(input.iter().copied()));
            Ok(report)
        }
        Err(e) => {
            assert_eq!(e.input.as_ptr(), ptr);
            assert_eq!(e.input.capacity(), capacity);
            assert_eq!(e.input, input);
            Err(e)
        }
    }
}

fn refusal(d: Domain, input: &[u8], capacity: usize, o: Options) -> (Error, Option<Decision>) {
    let e = import(d, input, capacity, o).unwrap_err();
    (e.error, e.decision)
}

#[test]
fn enormous_forced_bitmap_needs_a_limit() {
    let d = Domain::new(64).unwrap();
    // Two keys. A 128 GiB bitmap on 64-bit, 128 MiB on 32-bit.
    let bits = 40.min(usize::BITS - 2);
    let input = raw([0, (1 << bits) - 1]);
    let e = import(d, &input, 16, options(Some(Layout::Dense), usize::MAX)).unwrap_err();
    assert_eq!(e.error, Error::Capacity);
    assert_eq!(e.decision, Some(Decision::LimitRequired));
    let text = e.to_string();
    assert!(text.contains("max_bytes") && text.contains("LimitRequired"));
    assert!(format!("{e:?}").contains("LimitRequired"));
    // A finite limit replaces the default rule with the ordinary budget.
    assert_eq!(
        refusal(d, &input, 16, options(Some(Layout::Dense), 1 << 20)),
        (Error::Capacity, Some(Decision::PeakLimit))
    );
    // Beyond the address space no limit could help.
    assert_eq!(
        refusal(
            d,
            &raw([0, u64::MAX]),
            16,
            options(Some(Layout::Dense), usize::MAX)
        ),
        (Error::Capacity, Some(Decision::TooLarge))
    );
    // The convenience constructor refuses too, and the input is reusable.
    assert_eq!(
        AdaptiveSet::from_sorted_bytes(d, input, options(Some(Layout::Dense), usize::MAX)).err(),
        Some(Error::Capacity)
    );
    let (set, report) = AdaptiveSet::try_import(d, e.input, Options::default()).unwrap();
    assert_eq!(set.layout(), Layout::Packed);
    // Automatic import still prices the bitmap, so a caller can find its size.
    assert_eq!(report.offers()[3].decision, Decision::Larger);
    assert!(report.offers()[3].bytes.unwrap() > 1 << (bits - 3));
}

#[test]
fn unlimited_bitmap_may_match_the_input_but_not_exceed_it() {
    let d = Domain::new(64).unwrap();
    let force = options(Some(Layout::Dense), usize::MAX);
    // Twenty varying bits whatever the count, so the price stays the same.
    let keys = |n: u64| raw((0..n - 1).chain([(1 << 20) - 1]));
    let price = import(d, &keys(2), 0, Options::default()).unwrap().offers()[3]
        .bytes
        .unwrap();
    assert!(price > 64 << 10 && price.is_multiple_of(8));
    let enough = keys(price as u64 / 8);
    assert_eq!(enough.len(), price);
    assert_eq!(
        import(d, &enough, price, force).unwrap().retained_bytes,
        price
    );
    let short = keys(price as u64 / 8 - 1);
    // Spare capacity is not input and does not raise the allowance.
    for capacity in [short.len(), 4 * price] {
        assert_eq!(
            refusal(d, &short, capacity, force),
            (Error::Capacity, Some(Decision::LimitRequired))
        );
    }
    // An explicit limit permits the same bitmap, to the byte.
    let peak = short.len() + price;
    let fits = options(Some(Layout::Dense), peak);
    assert_eq!(
        import(d, &short, short.len(), fits).unwrap().peak_bytes,
        peak
    );
    let over = options(Some(Layout::Dense), peak - 1);
    assert_eq!(
        refusal(d, &short, short.len(), over),
        (Error::Capacity, Some(Decision::PeakLimit))
    );
}

#[test]
fn small_forced_bitmaps_need_no_limit() {
    let d = Domain::new(64).unwrap();
    let force = options(Some(Layout::Dense), usize::MAX);
    // The input is 16 bytes. Up to 18 bits the layout stays within 64 KiB.
    for bits in 1..=18 {
        let input = raw([0, (1 << bits) - 1]);
        let report = import(d, &input, 16, force).unwrap();
        assert_eq!(report.layout, Layout::Dense);
        assert!(report.retained_bytes <= 64 << 10);
    }
    assert_eq!(
        refusal(d, &raw([0, (1 << 19) - 1]), 16, force),
        (Error::Capacity, Some(Decision::LimitRequired))
    );
}

/// 4,096 keys over 24 bits, and two exceptions that set a lower bit.
/// Leaving them out saves a byte per key, so the masks are always proposed.
fn exceptional() -> Vec<u8> {
    let core = (0..4096u64).map(|i| (i * 0x9e_3779 % (1 << 24)) << 32);
    raw(core.chain([(5 << 32) | 1, (77 << 32) | 1]))
}

#[test]
fn forced_exceptions_follow_the_same_rule() {
    let d = Domain::new(64).unwrap();
    let input = exceptional();
    for layout in [Layout::Dense, Layout::DenseExceptions] {
        assert_eq!(
            refusal(d, &input, 0, options(Some(layout), usize::MAX)),
            (Error::Capacity, Some(Decision::LimitRequired))
        );
        // Only the default value is refused. These bitmaps are 2 to 4 MiB.
        let report = import(d, &input, 0, options(Some(layout), usize::MAX - 1)).unwrap();
        assert_eq!(report.layout, layout);
        assert!(!report.is_smallest_offer());
    }
    // Lists grow with the input, so they need no such guard.
    for layout in [
        Layout::Packed,
        Layout::Projected,
        Layout::MaskedList,
        Layout::MaskedExceptions,
    ] {
        let report = import(d, &input, 0, options(Some(layout), usize::MAX)).unwrap();
        assert_eq!(report.layout, layout);
    }
    // The rule leaves automatic prices and their minimum alone.
    let auto = import(d, &input, 0, Options::default()).unwrap();
    assert!(auto.is_smallest_offer());
    assert_eq!(auto.layout, Layout::MaskedExceptions);
    let least = auto.offers().iter().filter_map(|c| c.bytes).min();
    assert_eq!(least, Some(auto.retained_bytes));
    for c in auto.offers() {
        assert!(matches!(c.decision, Decision::Selected | Decision::Larger));
    }
}

#[test]
fn caps_and_errors_keep_their_precedence() {
    let d = Domain::with_len(64, 1 << 60).unwrap();
    let good = exceptional();
    let room = good.len() + 100;
    let bad = |tail: &[u8]| [&good, tail].concat();
    let malformed = [
        (bad(&[1]), Error::WrongLength),
        (bad(&[0; 8]), Error::UnsortedKeys),
        (bad(&u64::MAX.to_be_bytes()), Error::OutOfDomain),
    ];
    for force in LAYOUTS.map(Some).into_iter().chain([None]) {
        // Bad input comes first, whatever the limit or layout.
        for (input, error) in &malformed {
            for max in [0, input.len(), usize::MAX] {
                assert_eq!(
                    refusal(d, input, room, options(force, max)),
                    (*error, None),
                    "{force:?} {max}"
                );
            }
        }
        // Next, an input that alone exceeds the limit. No layout is considered.
        for max in [0, good.len(), room - 1] {
            let e = import(d, &good, room, options(force, max)).unwrap_err();
            assert_eq!((e.error, e.decision), (Error::Capacity, None));
            assert!(e.to_string().contains(&room.to_string()));
        }
        // Then a budget with no space for a conversion.
        let full = import(d, &good, room, options(force, room));
        if matches!(force, None | Some(Layout::Packed)) {
            assert_eq!(full.unwrap().layout, Layout::Packed);
        } else {
            assert_eq!(full.unwrap_err().decision, Some(Decision::PeakLimit));
        }
    }
}
