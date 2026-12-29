use super::{Error::Corrupt, Result};
use sultanset::{Count, Domain};

pub fn encode(domain: Domain, count: u64, generation: u64) -> Vec<u8> {
    let mut bytes = b"SDS1".to_vec();
    bytes.extend((domain.width() as u16).to_be_bytes());
    bytes.extend(count.to_be_bytes());
    bytes.extend(generation.to_be_bytes());
    bytes.extend(domain.length().to_be_bytes());
    bytes.extend(crc32fast::hash(&bytes).to_be_bytes());
    bytes
}

pub fn decode(bytes: &[u8]) -> Result<(Domain, u64, u64)> {
    if !(27..=155).contains(&bytes.len()) || &bytes[..4] != b"SDS1" {
        return Err(Corrupt);
    }
    let w = u16::from_be_bytes(bytes[4..6].try_into().unwrap()) as usize;
    let n = u64::from_be_bytes(bytes[6..14].try_into().unwrap());
    let g = u64::from_be_bytes(bytes[14..22].try_into().unwrap());
    let full = Domain::new(w).map_err(|_| Corrupt)?;
    let len = Count::from_be_bytes(full, &bytes[22..bytes.len() - 4]).map_err(|_| Corrupt)?;
    if Count::from(n) > len {
        return Err(Corrupt);
    }
    let d = Domain::with_len(w, len).map_err(|_| Corrupt)?;
    if encode(d, n, g) != bytes {
        return Err(Corrupt);
    }
    Ok((d, n, g))
}
