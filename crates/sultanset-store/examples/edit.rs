use sultanset::{Domain, Set};
use sultanset_store::{Options, Store};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args_os()
        .nth(1)
        .ok_or("pass a new database path")?;
    let options = Options::default();
    let mut db = Store::create(&path, Domain::with_len(64, 10000u64)?, options)?;
    for k in [9u64, 7, 8, 9, 9999] {
        db.assign(&k.to_be_bytes(), true)?;
    }
    let generation = db.sync()?;
    let wanted = Set::from_u64(db.domain(), &[8, 9, 10])?;
    db.assign(&9u64.to_be_bytes(), false)?;
    assert_eq!(db.cardinality()?, 3.into());
    assert_eq!(db.intersection_count(&wanted)?, 1.into());
    assert_eq!(db.intersection_count_by_probe(&wanted)?, 1.into());
    drop(db); // abandon the removal
    let mut db = Store::open_checked(&path, options, generation)?;
    assert_eq!(db.generation()?, generation);
    assert_eq!(db.intersection_count(&wanted)?, 2.into());
    println!("Generation {generation}, {} members", db.cardinality()?);
    db.scan(|k| println!("{}", u64::from_be_bytes(k.try_into().unwrap())))?;
    #[cfg(feature = "snapshots")]
    {
        use sultanset::snapshot::{Limits, decode, encode};
        let bytes = encode(&db.to_packed(4)?, Limits::default())?;
        let restored = decode(&bytes, Limits::default())?;
        assert_eq!(restored.to_u64_vec(4)?, [7, 8, 9, 9999]);
        println!("Portable copy uses {} bytes", bytes.len());
    }
    Ok(())
}
