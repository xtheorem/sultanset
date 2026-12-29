//! Edit locally, freeze, reopen and widen the domain without adding members.
use sultanset::{Domain, MutableSet, adaptive::Goal};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let d = Domain::new(32)?;
    let mut edits = MutableSet::new(d);
    for key in 0..6000u32 {
        edits.insert(&key.to_be_bytes())?;
    }
    edits.insert(&u32::MAX.to_be_bytes())?;
    assert_eq!(edits.stats().conversions, 0);
    assert_eq!(edits.optimize(8192)?, 1);
    println!("After local maintenance: {:?}", edits.stats());

    let packed = edits.to_packed(6001)?;
    edits.remove(&0u32.to_be_bytes())?;
    assert!(packed.contains_u64(0)?);

    #[cfg(feature = "snapshots")]
    let packed = {
        use sultanset::snapshot::{self, InventoryIndex};
        let bytes = snapshot::encode(&packed, Default::default())?;
        let view = InventoryIndex::new(&bytes, Default::default())?;
        assert!(view.contains_u64(0)?);
        snapshot::decode(&bytes, Default::default())?
    };

    let budget = 4 << 20;
    let wide = packed.widen(Domain::new(128)?, budget)?;
    assert!(wide.contains_u64(u32::MAX.into())?);
    assert!(!wide.contains_u64(1u64 << 32)?);
    let tuned = wide.optimize(Goal::Space, budget)?;
    println!(
        "After widening and global optimization: {:?}",
        tuned.explain()
    );

    // A separate editable copy opts into experimental local conversions.
    let mut live = MutableSet::new(tuned.domain()).with_auto(8192);
    live.assign_batch(&tuned.to_sorted_bytes(6001)?, true)?;
    live.insert(&(1u128 << 100).to_be_bytes())?;
    assert_eq!(live.len(), 6002);
    assert!(!tuned.contains_bytes(&(1u128 << 100).to_be_bytes())?);
    Ok(())
}
