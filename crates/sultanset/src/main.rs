use sultanset::{Domain, Error, Order, Rule, Set};

fn main() -> Result<(), Error> {
    let domain = Domain::new(1024)?;
    let zero = [0u8; 128];
    let max = [255u8; 128];
    let keys = [max, zero, max];
    let packed = Set::packed(domain, &keys)?;
    let diagram = Set::diagram(domain, &keys, Order::Natural)?;
    let equal = Set::symbolic(domain, Rule::EqualHalves, Order::Paired)?;
    let mut probe = zero;
    probe[0] = 1;
    probe[64] = 1;
    let address = domain.address(&probe)?;
    for (name, set) in [
        ("packed list", packed),
        ("diagram list", diagram),
        ("equal halves", equal),
    ] {
        println!(
            "{name}: {} members, contains repeated 512-bit probe = {}",
            set.cardinality(),
            set.contains(address)?
        );
    }
    Ok(())
}
