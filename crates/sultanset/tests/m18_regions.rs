//! Independent ordered-list oracles for the opt-in regional search.
use sultanset::{
    AdaptiveSet, Count, Domain, Error, Rule, Set,
    adaptive::{Decision, Layout, Options, Search},
};

fn regions() -> Options {
    Options {
        search: Search::Regions,
        ..Options::default()
    }
}

fn forced() -> Options {
    Options {
        force: Some(Layout::Regional),
        ..Options::default()
    }
}

fn check(d: Domain, rows: &[Vec<u8>], probes: &[Vec<u8>]) {
    let raw = rows.concat();
    let stock = AdaptiveSet::from_sorted_bytes(d, raw.clone(), forced()).unwrap();
    let (best, report) = AdaptiveSet::try_import(d, raw.clone(), regions()).unwrap();
    let plain = AdaptiveSet::from_sorted_bytes(d, raw.clone(), Options::default()).unwrap();
    assert_eq!(report.offers().len(), 7);
    assert!(report.is_smallest_offer());
    assert_eq!(report.offers()[6].bytes, Some(stock.retained_bytes()));
    assert!(best.retained_bytes() <= plain.retained_bytes());
    assert_eq!(stock.layout(), Layout::Regional);
    assert_eq!(stock.domain(), d);
    assert_eq!(stock.to_sorted_bytes(rows.len()).unwrap(), raw);
    assert!(stock.iter().eq(rows.iter().cloned()));
    assert_eq!(stock.iter().len(), rows.len());
    assert_eq!(stock.rank(d.length()), Ok((rows.len() as u64).into()));
    assert_eq!(stock.select(rows.len() as u64), None);
    assert_eq!(stock.overlap(&plain).unwrap(), (rows.len() as u64).into());
    assert_eq!(best.overlap(&stock).unwrap(), (rows.len() as u64).into());
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(stock.select(i as u64).as_ref(), Some(row));
        assert_eq!(
            stock.rank(Count::from_be_bytes(d, row).unwrap()),
            Ok((i as u64).into())
        );
        assert_eq!(stock.contains_bytes(row), Ok(true));
    }
    let mut it = stock.iter();
    let mut control = rows.iter();
    for skip in [0, 12, 44, 3, 129, 1025, 17, 0] {
        assert_eq!(it.nth(skip).as_ref(), control.nth(skip));
    }
    for key in probes {
        let at = rows.partition_point(|r| r < key);
        let end = Count::from_be_bytes(d, key).unwrap();
        assert_eq!(stock.rank(end.clone()), Ok((at as u64).into()));
        assert_eq!(stock.contains_bytes(key), Ok(rows.get(at) == Some(key)));
        assert!(
            stock
                .members(end..d.length())
                .unwrap()
                .take(12)
                .eq(rows[at..].iter().take(12).cloned())
        );
    }
}

#[test]
fn clipped_powersets() {
    for length in 0..=8u8 {
        let d = Domain::with_len(3, length as u64).unwrap();
        let keys: Vec<_> = (0..length).map(|i| vec![i]).collect();
        for bits in 0..1u16 << length {
            let rows: Vec<_> = keys
                .iter()
                .filter(|k| bits & (1 << k[0]) != 0)
                .cloned()
                .collect();
            check(d, &rows, &keys);
        }
    }
}

fn key(prefix: u8, tail: u64) -> Vec<u8> {
    let mut k = vec![prefix; 128];
    k[120..].copy_from_slice(&tail.to_be_bytes());
    k
}

#[test]
fn mixed_regions_and_crossings() {
    let d = Domain::new(1024).unwrap();
    let rows: Vec<_> = (0..1200)
        .map(|i| key(1, i * 17))
        .chain((0..1600).filter(|i| i % 7 != 3).map(|i| key(42, i + 53000)))
        .chain((1..900).map(|i| key(160, i * i * 100_003)))
        .chain([key(250, 0), key(250, u64::MAX)])
        .chain(
            (0..260)
                .filter(|i| i % 9 != 1)
                .map(|i| key(255, u64::MAX - 259 + i)),
        )
        .collect();
    let probes: Vec<_> = [0, 1, 2, 41, 42, 43, 160, 161, 250, 254, 255]
        .into_iter()
        .flat_map(|p| {
            [0, 1, 17, 52999, 53003, 53522, 65536, u64::MAX - 1, u64::MAX].map(|i| key(p, i))
        })
        .collect();
    check(d, &rows, &probes);
    let (stock, report) = AdaptiveSet::try_import(d, rows.concat(), regions()).unwrap();
    assert_eq!(stock.layout(), Layout::Regional);
    assert!(stock.retained_bytes() < 6000, "{report:?}");
    let parity = Set::rule(d, Rule::OddParity).unwrap();
    let expected = rows
        .iter()
        .filter(|k| k.iter().map(|b| b.count_ones()).sum::<u32>() % 2 == 1)
        .count();
    assert_eq!(
        stock.intersection_count(&parity).unwrap(),
        (expected as u64).into()
    );
    let small = Set::from_sorted_bytes(d, probes.concat()).unwrap();
    let hits = probes
        .iter()
        .filter(|k| rows.binary_search(k).is_ok())
        .count();
    assert_eq!(
        stock.intersection_count(&small).unwrap(),
        (hits as u64).into()
    );
    assert_eq!(
        stock.intersection_count(&small.complement()).unwrap(),
        ((rows.len() - hits) as u64).into()
    );
    assert_eq!(
        stock.overlap(&AdaptiveSet::from_u64(Domain::new(64).unwrap(), [1]).unwrap()),
        Err(Error::WrongDomain)
    );
    #[cfg(feature = "snapshots")]
    {
        use sultanset::snapshot::{self, Limits};
        let bytes = snapshot::encode_adaptive(&stock, Limits::default()).unwrap();
        let packed = Set::from_sorted_bytes(d, rows.concat()).unwrap();
        assert_eq!(bytes, snapshot::encode(&packed, Limits::default()).unwrap());
    }
}

#[test]
fn costs_recovery_and_conversion() {
    let d = Domain::new(32).unwrap();
    let keys: Vec<_> = (0..20000u32).map(|i| i * 17).collect();
    let raw: Vec<_> = keys.iter().flat_map(|x| x.to_be_bytes()).collect();
    let (stock, report) = AdaptiveSet::try_import(d, raw.clone(), regions()).unwrap();
    assert_eq!(stock.layout(), Layout::Regional);
    assert!(stock.retained_bytes() <= 40);
    assert_eq!(stock.to_sorted_u32(keys.len()).unwrap(), keys);
    assert!(stock.prepare32().is_ok());
    let exact = report.peak_bytes;
    let under = Options {
        max_bytes: exact - 1,
        ..forced()
    };
    let input = raw.clone();
    let address = input.as_ptr();
    let err = AdaptiveSet::try_import(d, input, under).unwrap_err();
    assert_eq!(err.decision, Some(Decision::PeakLimit));
    assert_eq!(err.input.as_ptr(), address);
    assert_eq!(err.input, raw);
    let (fallback, why) = AdaptiveSet::try_import(
        d,
        err.input,
        Options {
            max_bytes: exact - 1,
            ..regions()
        },
    )
    .unwrap();
    assert_eq!(fallback.layout(), Layout::Packed);
    assert_eq!(why.offers()[6].decision, Decision::PeakLimit);
    assert_eq!(why.gap_bytes(), Some(0));
    let ok = AdaptiveSet::try_import(
        d,
        raw,
        Options {
            max_bytes: exact,
            ..regions()
        },
    )
    .unwrap();
    assert_eq!(ok.0.layout(), Layout::Regional);
    assert_eq!(ok.1.peak_bytes, exact);
    assert_eq!(
        stock.to_sorted_bytes(keys.len() - 1),
        Err(Error::OutputLimit)
    );
    let malformed = AdaptiveSet::try_import(d, vec![1], forced()).unwrap_err();
    assert_eq!(malformed.error, Error::WrongLength);
}
