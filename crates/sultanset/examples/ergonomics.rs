//! Import unsorted keys, ask questions, then take control of memory and layout.
use sultanset::{
    AdaptiveSet, Domain, Rule, Set,
    adaptive::{Layout, Options},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Ordinary integers in [0, 10), in any order.
    let small = Domain::with_len(64, 10)?;
    let stock = AdaptiveSet::from_u64(small, [7, 2, 7])?;
    assert!(stock.contains_u64(7)?);
    assert_eq!(stock.count_below(7)?, 1.into());
    assert_eq!(stock.count_below(10)?, 2.into());

    // Wide identifiers use the same calls with fixed-width big-endian keys.
    let domain = Domain::new(1024)?;
    let id = |i: u16| {
        let mut key = [0x31; 128];
        key[126..].copy_from_slice(&i.to_be_bytes());
        key
    };
    let inventory = AdaptiveSet::from_keys(domain, (0..4096).rev().map(id))?;
    assert_eq!(inventory.rank_bytes(&id(57))?, 57.into());
    assert_eq!(inventory.select(57), Some(id(57).to_vec()));

    // Count against a rule over 2^1024 keys or another inventory, either way round.
    let odd = Set::rule(domain, Rule::Bit(1023))?;
    let recent = AdaptiveSet::from_keys(domain, (4000..5000).map(id))?;
    assert_eq!(inventory.intersection_count(&odd)?, 2048.into());
    assert_eq!(odd.intersection_count(&inventory)?, 2048.into());
    assert_eq!(inventory.intersection_count(&recent)?, 96.into());
    println!("default: {inventory:?}");

    // For control, sort as a separate step. The budget covers the import only.
    let sorted = domain.sorted_keys((0..4096).rev().map(id))?;
    let tight = Options::default().with_max_bytes(500_000);
    let refused = AdaptiveSet::try_import(domain, sorted, tight).unwrap_err();
    println!("refused: {refused}");
    // The sorted buffer comes back, so another attempt does not sort again.
    let list = Options::default()
        .with_max_bytes(600_000)
        .with_layout(Layout::MaskedList);
    let (forced, report) = AdaptiveSet::try_import(domain, refused.input, list)?;
    assert!(forced.iter().eq(inventory.iter()));
    println!("forced: {forced:?}, {} peak bytes", report.peak_bytes);
    Ok(())
}
