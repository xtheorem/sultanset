#![cfg(feature = "snapshots")]
//! Exercise the parser beyond the checksum and query every accepted frame.
//! Set SULTANSET_SNAPSHOT_SEED and SULTANSET_SNAPSHOT_CASES to replay a longer run.
use sultanset::{
    Domain, Order, Rule, Set,
    snapshot::{Limits, decode, encode},
};

fn corpus() -> Vec<Vec<u8>> {
    let d = Domain::with_len(8, 211).unwrap();
    let order = Order::Custom(&[7, 5, 3, 1, 6, 4, 2, 0]);
    let parity = Set::symbolic(d, Rule::OddParity, order).unwrap();
    let low = Set::symbolic(d, Rule::Bit(7), order).unwrap();
    let mut edited = parity.union(&low).unwrap();
    edited.toggle(&[43]).unwrap();
    let wide = Domain::new(1024).unwrap();
    let keys: Vec<_> = (0..25)
        .map(|i| {
            let mut k = [0xa5; 128];
            k[127] = i * 10;
            k
        })
        .collect();
    [
        parity,
        edited.complement(),
        Set::from_u64(d, &[0, 23, 100, 209]).unwrap(),
        Set::packed(wide, &keys).unwrap(),
        Set::rule(wide, Rule::EqualHalves).unwrap(),
    ]
    .iter()
    .map(|s| {
        let mut data = encode(s, Limits::default()).unwrap();
        data.truncate(data.len() - 4);
        data
    })
    .collect()
}

fn check(s: Set) {
    let d = s.domain();
    let copy = decode(&encode(&s, Limits::default()).unwrap(), Limits::default()).unwrap();
    assert_eq!(copy.domain(), d);
    assert_eq!(copy.cardinality(), s.cardinality());
    assert!(s.cardinality() <= &d.length());
    assert_eq!(&copy.rank(d.length()).unwrap(), s.cardinality());
    if d.width() <= 8 {
        let keys: Vec<_> = (0..d.length().try_usize().unwrap())
            .map(|v| vec![v as u8])
            .filter(|k| s.contains_bytes(k).unwrap())
            .collect();
        assert_eq!(s.cardinality().try_usize(), Ok(keys.len()));
        assert!(copy.members(d.all()).unwrap().eq(keys));
    } else if s.cardinality().try_usize().is_ok_and(|n| n <= 64) {
        for (i, key) in s.members(d.all()).unwrap().take(65).enumerate() {
            assert!(i < 64 && copy.contains_bytes(&key).unwrap());
            assert_eq!(copy.select(i as u64), Some(key));
        }
    }
}

#[test]
fn resealed_frames() {
    let mut state: u64 =
        std::env::var("SULTANSET_SNAPSHOT_SEED").map_or(0x97a4ab51, |x| x.parse().unwrap());
    let cases: usize =
        std::env::var("SULTANSET_SNAPSHOT_CASES").map_or(512, |x| x.parse().unwrap());
    assert_ne!(state, 0);
    eprintln!("snapshot seed={state} cases={cases}");
    let mut draw = |n: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % n as u64) as usize
    };
    let limits = Limits {
        max_bytes: 4096,
        max_key_bytes: 8192,
        max_nodes: 2048,
        max_visits: 65536,
    };
    let bodies = corpus();
    let mut accepted = 0;
    for _ in 0..cases {
        let mut data = bodies[draw(bodies.len())].clone();
        for _ in 0..=draw(4) {
            if data.len() <= 5 {
                break;
            }
            let i = 5 + draw(data.len() - 5);
            match draw(6) {
                0 => data.truncate(i),
                1 => data.insert(i, draw(256) as u8),
                2 => {
                    data.remove(i);
                }
                3 => data[i] = draw(256) as u8,
                _ => data[i] ^= 1 << draw(8),
            }
        }
        data.extend(crc32fast::hash(&data).to_be_bytes());
        if let Ok(s) = decode(&data, limits) {
            check(s);
            accepted += 1;
        }
    }
    eprintln!("accepted={accepted} rejected={}", cases - accepted);
}
