//! Cross-read two snapshots with experiments/acceptance/replay.py.
use std::{
    env, fs,
    io::{Read, Write},
    path::Path,
    time::Instant,
};
use sultanset::{
    AdaptiveSet, Domain, Rule, Set,
    snapshot::{self, InventoryView, Limits},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let directory = env::args_os().nth(1).ok_or("expected exchange directory")?;
    let dir = Path::new(&directory);
    let limits = Limits::default();
    let d = Domain::with_len(1024, 4097)?;
    let source = AdaptiveSet::from_u64(d, (0..4096).filter(|k| k % 7 != 3))?;
    let parity = Set::rule(Domain::new(1024)?, Rule::OddParity)?;
    for (name, wire) in [
        ("stock", snapshot::encode_adaptive(&source, limits)?),
        ("rule", snapshot::encode(&parity, limits)?),
    ] {
        let mut file = fs::File::create_new(dir.join(format!("rust-{name}")))?;
        file.write_all(&wire)?;
        file.sync_all()?;
        let mut input = Vec::new();
        fs::File::open(dir.join(format!("python-{name}")))?
            .take(limits.max_bytes as u64 + 1)
            .read_to_end(&mut input)?;
        let restored = snapshot::decode(&input, limits)?;
        assert_eq!(input, wire);
        if name == "stock" {
            let view = InventoryView::new(&input, limits)?;
            assert_eq!(view.domain(), d);
            assert_eq!(view.len(), source.iter().len());
            assert!(restored.packed_keys()?.eq(source.iter()));
            for k in [0, 3, 7, 4095, 4096] {
                let mut key = [0u8; 128];
                key[126..].copy_from_slice(&(k as u16).to_be_bytes());
                assert_eq!(view.contains_bytes(&key)?, k < 4096 && k % 7 != 3);
            }
        } else {
            assert_eq!(restored.cardinality(), parity.cardinality());
            assert!(restored.contains_u64(1)? && !restored.contains_u64(3)?);
        }
    }
    // Optional large test. Include file reading and the full validation scan.
    if let Some(path) = env::args_os().nth(2) {
        let start = Instant::now();
        let limits = Limits {
            max_bytes: 1_280_000_018,
            max_key_bytes: 1_280_000_000,
            ..limits
        };
        let mut data = Vec::new();
        let f = fs::File::open(path)?;
        data.try_reserve_exact(f.metadata()?.len().min(limits.max_bytes as u64) as usize)?;
        f.take(limits.max_bytes as u64 + 1).read_to_end(&mut data)?;
        let view = InventoryView::new(&data, limits)?;
        assert_eq!(view.len(), 10_000_000);
        assert_eq!(view.domain(), Domain::new(1024)?);
        assert!(!view.contains_bytes(&[0; 128])?);
        println!("view first verified absence {:?}", start.elapsed());
        let start = Instant::now();
        assert!(!view.contains_bytes(&[255; 128])?);
        println!("last absence {:?}", start.elapsed());
    }
    Ok(())
}
