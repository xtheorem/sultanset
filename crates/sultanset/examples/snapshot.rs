use std::{fs::File, io::Read};
use sultanset::{
    Domain, Rule, Set,
    snapshot::{Limits, decode, encode, save_new},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let limits = Limits::default();
    let mut args = std::env::args_os().skip(1);
    let mut bytes = Vec::new();
    match (args.next().as_deref().and_then(|s| s.to_str()), args.next()) {
        (Some("read"), Some(path)) => {
            File::open(path)?
                .take(limits.max_bytes as u64 + 1)
                .read_to_end(&mut bytes)?;
        }
        (action, path) => {
            let d = Domain::new(1024)?;
            let mut allowed = Set::rule(d, Rule::EqualHalves)?;
            allowed.assign_u64(1, true)?;
            match (action, path) {
                (Some("write"), Some(path)) => {
                    save_new(&allowed, &path, limits)?;
                    File::open(path)?
                        .take(limits.max_bytes as u64 + 1)
                        .read_to_end(&mut bytes)?;
                }
                (None, None) => bytes = encode(&allowed, limits)?,
                _ => return Err("expected no arguments, write PATH or read PATH".into()),
            }
        }
    }
    let restored = decode(&bytes, limits)?;
    println!(
        "{} bytes, {}-bit addresses, {} members",
        bytes.len(),
        restored.domain().width(),
        restored.cardinality()
    );
    Ok(())
}
