//! A finite inventory, one unusual key, and an eligibility rule over 2^1024 keys.
use sultanset::{
    Domain, Error, Rule, Set,
    adaptive::{AdaptiveSet, Options},
};

fn key(id: u64) -> [u8; 128] {
    let mut bytes = [0x31; 128];
    bytes[120..].copy_from_slice(&id.to_be_bytes());
    bytes
}

fn main() -> Result<(), Error> {
    let domain = Domain::new(1024)?;
    let odd = Set::rule(domain, Rule::Bit(1023))?;
    let mut keys: Vec<_> = (0..4096).map(key).collect();
    for outlier in [false, true] {
        if outlier {
            keys.push([255; 128]);
        }
        let options = Options {
            max_bytes: 600_000,
            ..Default::default()
        };
        let (inventory, report) =
            AdaptiveSet::from_sorted_bytes_explained(domain, keys.concat(), options)?;
        assert!(inventory.contains_bytes(&key(57))?);
        assert_eq!(inventory.contains_bytes(&[255; 128])?, outlier);
        let accepted = inventory.intersection_count(&odd)?;
        assert_eq!(accepted, (2048 + u64::from(outlier)).into());

        let start = sultanset::Count::from_be_bytes(domain, &key(56))?;
        let end = sultanset::Count::from_be_bytes(domain, &key(60))?;
        assert!(inventory.members(start..end)?.eq((56..60).map(key)));

        println!(
            "{accepted} eligible, {:?}, {} retained buffer bytes, {} peak",
            report.layout, report.retained_bytes, report.peak_bytes
        );
        for offer in report.offers() {
            println!(
                "  {:?} {:?}, {:?} bytes, {} exceptions",
                offer.layout, offer.decision, offer.bytes, offer.exceptions
            );
        }
        // Editing or exporting a snapshot is explicit and bounded by member count.
        assert_eq!(inventory.to_packed(4095).err(), Some(Error::OutputLimit));
        let mut stock = inventory.to_packed(4097)?;
        stock.remove(&key(57))?;
        assert!(inventory.contains_bytes(&key(57))?);
    }
    Ok(())
}
