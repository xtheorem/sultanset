//! Several batches may share a single durable generation.
use sultanset::Domain;
use sultanset_store::{Options, Store};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("stock.db");
    let mut stock = Store::create(&path, Domain::with_len(64, 10000u64)?, Options::default())?;
    let edits = [
        (9999u64, true),
        (7, true),
        (9999, false),
        (8, true),
        (7, true),
    ];
    let keys = edits.map(|(k, v)| (k.to_be_bytes(), v));
    let batch: Vec<_> = keys.iter().map(|(k, v)| (k.as_slice(), *v)).collect();
    assert_eq!(stock.assign_batch(&batch)?, 2);
    stock.assign_batch(&[(&9u64.to_be_bytes(), true)])?;
    assert_eq!(stock.generation()?, 0);
    let receipt = stock.sync()?;
    drop(stock);
    let mut reopened = Store::open_checked(path, Options::default(), receipt)?;
    let keys = reopened.to_packed(3)?.to_u64_vec(3)?;
    assert_eq!(keys, [7, 8, 9]);
    println!("Generation {receipt} contains {keys:?}");
    Ok(())
}
