//! One isolated, deterministic trial. The original driver is omitted.
use std::hint::black_box;
use std::io::{self, Write};
use std::time::Instant;
use sultanset::{Count, Domain, Rule, Set};

enum Answer {
    Count(Count),
    List(Vec<Vec<u8>>),
}

fn control(keys: &[u64], list: bool, allowed: impl Fn(u64) -> bool) -> Answer {
    let rejected = keys.iter().copied().filter(|&x| !allowed(x));
    if list {
        Answer::List(rejected.map(|x| x.to_be_bytes().to_vec()).collect())
    } else {
        Answer::Count(Count::from(rejected.count() as u64))
    }
}

fn prepare(input: &[u64], method: &str, list: bool) -> Box<dyn Fn() -> Answer> {
    let domain = Domain::new(64).unwrap();
    let odd = || Set::rule(domain, Rule::Bit(63)).unwrap();
    if method == "filter" {
        let stock = Set::from_u64(domain, input).unwrap();
        let allowed = odd();
        return Box::new(move || {
            let f = stock.filter_by(&allowed).unwrap();
            if list {
                Answer::List(f.rejected().collect())
            } else {
                Answer::Count(f.rejected_count())
            }
        });
    }
    let mut keys = input.to_vec();
    keys.sort_unstable();
    keys.dedup();
    match method {
        "loop" => {
            let allowed = odd();
            Box::new(move || {
                control(&keys, list, |x| {
                    allowed.contains_bytes(&x.to_be_bytes()).unwrap()
                })
            })
        }
        "direct" => Box::new(move || control(&keys, list, |x| x & 1 != 0)),
        _ => panic!("unknown method"),
    }
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [family, method, output] = args.as_slice() else {
        panic!("expected family, method and output");
    };
    let (n, all_pass, repetitions) = match family.as_str() {
        "tiny" => (8u64, false, 4096u32),
        "mixed" => (65536, false, 32),
        "pass" => (65536, true, 32),
        _ => panic!("unknown family"),
    };
    assert!(matches!(output.as_str(), "list" | "count"));
    let list = output == "list";
    // Odd multiplier permutes the residues modulo a power of two.
    let mut input: Vec<_> = (0..n)
        .map(|i| {
            let x = (40503 * i) % n;
            if all_pass { 2 * x + 1 } else { x }
        })
        .collect();
    input.extend_from_within(..input.len() / 4);

    let start = Instant::now();
    let query = prepare(black_box(&input), method, list);
    let ready = Instant::now();
    let first = black_box(query());
    let end = Instant::now();
    let expected = if all_pass { 0 } else { n / 2 };
    match first {
        Answer::Count(k) => assert_eq!(k, expected.into()),
        Answer::List(keys) => assert!(
            keys.into_iter()
                .eq((0..expected).map(|i| (2 * i).to_be_bytes()))
        ),
    }
    let batch = Instant::now();
    for _ in 0..repetitions {
        black_box(black_box(&query)());
    }
    let elapsed = batch.elapsed();
    let timer = Instant::now();
    let overhead = timer.elapsed();
    println!(
        "{},{},{},{},{},{},{},{}",
        input.len(),
        expected,
        (ready - start).as_nanos(),
        (end - start).as_nanos(),
        (end - ready).as_nanos(),
        repetitions,
        elapsed.as_nanos(),
        overhead.as_nanos()
    );
    // Keep the process alive for the runner's working-set sample.
    io::stdout().flush().unwrap();
    if std::env::var_os("SULTANSET_SAMPLE_MEMORY").is_some() {
        io::stdin().read_line(&mut String::new()).unwrap();
    }
}
