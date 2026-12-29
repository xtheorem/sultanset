//! Sequential, bounded-memory packed import. Each batch is a separate set.
use std::time::Instant;
use sultanset::{AdaptiveSet, Domain, Set};

const N: u64 = 100_000_000;

// One random low half per equal-width interval. SplitMix64 finalizer.
fn key(i: u64, seed: u64) -> u64 {
    let x = seed.wrapping_add(i.wrapping_mul(0x9e3779b97f4a7c15));
    let x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    let x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
    (i << 30) | ((x ^ (x >> 31)) & ((1 << 30) - 1))
}

fn main() {
    let seed: u64 = std::env::args()
        .nth(1)
        .expect("supply seed")
        .parse()
        .unwrap();
    let domain = Domain::new(64).unwrap();
    println!("seed,batch,keys,input_capacity,generate_ns,import_ns,check_ns");
    for batch in 0..100 {
        let begin = batch * N;
        let start = Instant::now();
        let mut data = Vec::with_capacity(N as usize * 8);
        for i in begin..begin + N {
            data.extend_from_slice(&key(i, seed).to_be_bytes());
        }
        let generation = start.elapsed().as_nanos();
        let capacity = data.capacity();
        let first = if batch == 0 { Some(data.clone()) } else { None };
        let start = Instant::now();
        let set = Set::from_sorted_bytes(domain, data).unwrap();
        let import = start.elapsed().as_nanos();
        let start = Instant::now();
        assert_eq!(set.cardinality(), &N.into());
        for j in 0..=1024 {
            let index = j * (N - 1) / 1024;
            let k = key(begin + index, seed);
            assert!(set.contains_u64(k).unwrap());
            assert!(!set.contains_u64(k ^ 1).unwrap());
            assert_eq!(set.rank_bytes(&k.to_be_bytes()).unwrap(), index.into());
            assert_eq!(set.select(index).unwrap(), k.to_be_bytes());
        }
        let checks = start.elapsed().as_nanos();
        println!("{seed},{batch},{N},{capacity},{generation},{import},{checks}");
        if let Some(data) = first {
            let start = Instant::now();
            let adaptive = AdaptiveSet::from_sorted(domain, data).unwrap();
            let elapsed = start.elapsed();
            assert_eq!(adaptive.cardinality(), &N.into());
            assert_eq!(adaptive.intersection_count(&set).unwrap(), N.into());
            eprintln!(
                "first batch adaptive {elapsed:?}, {:?}, {} bytes",
                adaptive.layout(),
                adaptive.retained_bytes()
            );
        }
    }
}
