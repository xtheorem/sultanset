mod engines;
use engines::{Engine, Op::*};
use std::{
    hint::black_box,
    io::{self, Read, Write},
    time::Instant,
};
use sultanset::{Domain, Set};

fn measure<T>(f: impl FnOnce() -> T) -> (T, u128) {
    let start = Instant::now();
    let answer = black_box(f());
    (answer, start.elapsed().as_nanos())
}

fn checkpoint(label: &str) {
    println!("{label}");
    io::stdout().flush().unwrap();
    assert!(io::stdin().read_line(&mut String::new()).unwrap() > 0);
}

// Each buffer contains a little-endian u64 count followed by u64 keys.
fn read_keys(r: &mut impl Read) -> Vec<u64> {
    let mut word = || {
        let mut bytes = [0; 8];
        r.read_exact(&mut bytes).unwrap();
        u64::from_le_bytes(bytes)
    };
    let n = word();
    assert!(n <= 65536);
    (0..n).map(|_| word()).collect()
}

fn probes(a: &Engine, keys: &[u64], expected: bool) -> [u128; 3] {
    let mut times = Vec::with_capacity(keys.len());
    for &x in keys {
        let (ok, time) = measure(|| a.contains(black_box(x)));
        assert_eq!(ok, expected);
        times.push(time);
    }
    times.sort_unstable();
    let (hits, ns) = measure(|| keys.iter().filter(|&&x| a.contains(black_box(x))).count());
    assert_eq!(hits, if expected { keys.len() } else { 0 });
    [
        times[times.len() / 2],
        times[(95 * times.len()).div_ceil(100) - 1],
        ns,
    ]
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [method, family, path] = args.as_slice() else {
        panic!("method, family and trace path required")
    };
    let mut input = io::BufReader::new(std::fs::File::open(path).unwrap());
    let [a0, b0, adds, removes, hits, misses] = std::array::from_fn(|_| read_keys(&mut input));
    let d = if family == "odd" {
        // All odd keys below 2n. Other methods receive that exact list.
        Domain::with_len(64, 2 * a0.len() as u64).unwrap()
    } else {
        Domain::new(64).unwrap()
    };
    let competitor_batch = method.strip_suffix("-batch");
    let method = competitor_batch.unwrap_or(method);
    let edit = |a: &mut Engine, keys: &[u64], add: bool| {
        if competitor_batch.is_some() && !keys.is_empty() {
            let delta = Engine::build(method, d, keys, false);
            *a = a.combine(&delta, if add { Union } else { Difference });
        } else {
            a.edit(keys, add, method == "batch");
        }
    };
    checkpoint("input");
    let start = Instant::now();
    let mut a = Engine::build(method, d, &a0, true);
    let b = Engine::build(method, d, &b0, false);
    let built = Instant::now();
    edit(&mut a, &adds, true);
    let inserted = Instant::now();
    edit(&mut a, &removes, false);
    let edited = Instant::now();
    let count = black_box(a.overlap(&b));
    let first = Instant::now();
    checkpoint("live");
    let mut times = vec![
        (built - start).as_nanos(),
        (inserted - built).as_nanos(),
        (edited - inserted).as_nanos(),
        (first - edited).as_nanos(),
        (first - start).as_nanos(),
    ];
    for _ in 0..9 {
        let (n, t) = measure(|| black_box(&a).overlap(black_box(&b)));
        assert_eq!(count, n);
        times.push(t);
    }
    times.extend(probes(&a, &hits, true));
    times.extend(probes(&a, &misses, false));
    let (keys, ns) = measure(|| a.ordered());
    times.push(ns);
    let mut outputs = vec![keys];
    for op in [Union, Intersection, Difference, Xor] {
        let (result, t) = measure(|| a.combine(&b, op));
        let (keys, export) = measure(|| result.ordered());
        outputs.push(keys);
        times.extend([t, export]);
    }
    let (_, timer) = measure(|| black_box(0));
    times.push(timer);
    checkpoint("done");
    // The independent oracle and extra API controls stay outside the primary
    // timings and peak working-set sample.
    assert_eq!(count, outputs[2].len() as u64);
    for output in &outputs {
        assert!(output == &read_keys(&mut input), "wrong ordered answer");
    }
    assert!(b.ordered() == read_keys(&mut input));
    assert_eq!(input.read(&mut [0; 1]).unwrap(), 0);
    let mut extra = String::from(",,,");
    if let Engine::Sultan(s) = &a {
        let (generic, t) = measure(|| {
            s.members(d.all())
                .unwrap()
                .map(|k| u64::from_be_bytes(k.try_into().unwrap()))
                .collect::<Vec<_>>()
        });
        assert!(generic == outputs[0]);
        let (normal, t1) = measure(|| Set::from_u64(d, &generic).unwrap());
        let (checked, t2) = measure(|| Set::from_sorted_u64(d, &generic).unwrap());
        assert!(normal.to_u64_vec(generic.len()).unwrap() == generic);
        assert!(checked.to_u64_vec(generic.len()).unwrap() == generic);
        let (old, t3) = measure(|| {
            let Engine::Sultan(stock) = &b else {
                unreachable!()
            };
            stock.filter_by(s).unwrap().counts().overlap
        });
        assert_eq!(old.try_u64().unwrap(), count);
        extra = format!("{t},{t1},{t2},{t3}");
    }
    let bytes = a.encoded_bytes().map(|n| n.to_string()).unwrap_or_default();
    let fields = times
        .iter()
        .map(u128::to_string)
        .collect::<Vec<_>>()
        .join(",");
    println!("{count},{bytes},{fields},{extra}");
}
