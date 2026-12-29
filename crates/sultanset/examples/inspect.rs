//! Import, explain, tune and query a 1,024-bit inventory.
use sultanset::{AdaptiveSet, Domain, Rule, Set, adaptive::Goal};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let domain = Domain::new(1024)?;
    let values = (0..4096).rev().map(|i| 3 * i).chain([0, 3]);
    let stock = AdaptiveSet::from_u64(domain, values)?;
    let compact = stock.optimize(Goal::Space, 4 << 20)?;
    let lookup = compact.optimize(Goal::Membership, 4 << 20)?;
    for inventory in [&stock, &compact, &lookup] {
        let info = inventory.explain();
        println!(
            "{:?}  {} retained bytes  {} packed bytes",
            info.layout, info.retained_bytes, info.packed_bytes
        );
        assert_eq!(info.cardinality, 4096);
        assert_eq!(inventory.range_count(30..60)?, 10.into());
        assert!(inventory.contains_u64(57)?);
        assert!(!inventory.contains_u64(58)?);
    }
    let odd = Set::rule(domain, Rule::Bit(1023))?;
    assert_eq!(lookup.intersection_count(&odd)?, 2048.into());

    #[cfg(feature = "snapshots")]
    {
        use sultanset::snapshot::{self, InventoryIndex};
        let bytes = snapshot::encode_adaptive(&compact, Default::default())?;
        let view = InventoryIndex::new(&bytes, Default::default())?;
        assert!(view.contains_u64(57)?);
        assert_eq!(view.select(19), compact.select(19));
        println!(
            "{} encoded bytes  {} index bytes",
            view.encoded_bytes(),
            view.index_bytes()
        );
        if let Some(path) = std::env::args_os().nth(1) {
            snapshot::save_adaptive_new(&compact, path, Default::default())?;
        }
    }
    Ok(())
}
