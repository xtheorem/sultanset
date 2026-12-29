use sultanset::{
    AdaptiveSet, Domain, Error, Rule, Set,
    adaptive::{Layout, Options, Search},
};

#[test]
fn ordinary_and_expert_imports_agree() -> Result<(), Error> {
    for width in [9, 32, 64, 256, 1024] {
        let domain = Domain::with_len(width, 511)?;
        let values = [510, 1, 3, 1, 10];
        let input: Vec<_> = values
            .iter()
            .map(|&v| domain.sorted_u64([v]).unwrap())
            .collect();
        let opts = Options::default().with_search(Search::Regions);
        let ordinary = AdaptiveSet::from_bytes(domain, input.concat())?;
        let sorted = domain.sorted_u64(values)?;
        let (strict, report) = AdaptiveSet::try_import(domain, sorted, opts).unwrap();
        for stock in [
            opts.import_bytes(domain, input.concat())?,
            opts.import_keys(domain, &input)?,
            opts.import_u64(domain, values)?,
            Set::from_u64(domain, &values)?.into_adaptive(opts)?,
        ] {
            assert!(stock.iter().eq(ordinary.iter()));
            assert_eq!(stock.layout(), strict.layout());
            let info = stock.explain();
            assert_eq!(info.domain, domain);
            assert_eq!(info.cardinality, 4);
            assert_eq!(info.packed_bytes, 4 * domain.byte_len());
            assert_eq!(info.retained_bytes, report.retained_bytes);
            assert!(!info.layout.description().is_empty());
            assert_eq!(stock.range_count(1..510)?, 3.into());
            assert_eq!(stock.range_count(510..511)?, 1.into());
            assert_eq!(stock.range_count(511..511)?, 0.into());
            assert_eq!(
                stock.range_count(std::ops::Range { start: 10, end: 1 }),
                Err(Error::InvalidWindow)
            );
            assert_eq!(stock.range_count(0..512), Err(Error::InvalidWindow));
        }
    }
    Ok(())
}

#[test]
fn limits_and_rules_are_never_silently_relaxed() -> Result<(), Error> {
    let d = Domain::new(1024)?;
    let opts = Options::default()
        .with_layout(Layout::Packed)
        .with_max_bytes(128);
    let stock = opts.import_u64(d, [0, 0])?;
    assert_eq!(stock.explain().retained_bytes, 128);
    assert_eq!(stock.range_count(0.into()..d.length())?, 1.into());
    assert!(matches!(opts.import_u64(d, [0, 1]), Err(Error::Capacity)));
    for rule in [Rule::OddParity, Rule::EqualHalves, Rule::Full] {
        assert!(matches!(
            Set::rule(d, rule)?.into_adaptive(opts),
            Err(Error::ExpectedPacked)
        ));
    }
    assert!(matches!(
        AdaptiveSet::from_bytes(d, vec![1; 127]),
        Err(Error::WrongLength)
    ));
    Ok(())
}
