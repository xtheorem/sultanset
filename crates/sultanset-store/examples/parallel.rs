//! Single-trace worker for trusted parallel fixtures. The original driver is omitted.
#![forbid(unsafe_code)]
use std::{env, fs, io, path::Path, time::Instant};
use sultanset::Domain;
use sultanset_store::{
    Options, Store,
    parallel::{PrefixTeam, with_prefix_workers},
};

const N: usize = 65536;
const OPTIONS: Options = Options {
    cache_kib: 32,
    max_changes: 4096,
};

fn submit(db: &mut Store, team: Option<&PrefixTeam<'_>>, keys: &[u8], remove: usize) {
    let edits: Vec<_> = keys
        .chunks_exact(db.domain().byte_len())
        .enumerate()
        .map(|(i, k)| (k, i >= remove))
        .collect();
    let changed = match team {
        None => db.assign_batch(&edits),
        Some(t) => db.assign_partitioned(t, &edits),
    }
    .unwrap();
    assert_eq!(changed, edits.len());
}

struct Trial<'a> {
    domain: Domain,
    data: &'a [u8],
    path: &'a Path,
    group: usize,
    calls: Vec<u128>,
    out: Vec<u8>,
}

impl Trial<'_> {
    fn execute(&mut self, team: Option<&PrefixTeam<'_>>, start: Instant) -> [u128; 6] {
        let setup = start.elapsed().as_nanos();
        let w = self.domain.byte_len();
        let mut db = Store::create(self.path, self.domain, OPTIONS).unwrap();
        let mut data = self.data;
        let input = data.split_off(..N * w).unwrap();
        for (i, commit) in input.chunks_exact(4096 * w).enumerate() {
            for chunk in commit.chunks_exact(self.group * w) {
                let call = Instant::now();
                submit(&mut db, team, chunk, 0);
                self.calls.push(call.elapsed().as_nanos());
            }
            assert_eq!(db.sync().unwrap(), i as u64 + 1);
        }
        let build = start.elapsed().as_nanos();
        let preparation = db.preparation_time().as_nanos();
        let flushes = db.block_flushes();
        for round in 0..4 {
            let edits = data.split_off(..512 * w).unwrap();
            for (i, chunk) in edits.chunks(self.group * w).enumerate() {
                submit(
                    &mut db,
                    team,
                    chunk,
                    256usize.saturating_sub(i * self.group),
                );
            }
            assert_eq!(db.sync().unwrap(), 17 + round);
            let probes = data.split_off(..1024 * w).unwrap();
            let expected = data.split_off(..1024).unwrap();
            for (k, &answer) in probes.chunks_exact(w).zip(expected) {
                assert_eq!(db.contains_bytes(k).unwrap() as u8, answer);
            }
            self.out.clear();
            db.scan(|k| self.out.extend_from_slice(k)).unwrap();
            assert!(self.out == data.split_off(..N * w).unwrap());
            assert_eq!(db.cardinality().unwrap(), (N as u64).into());
        }
        assert!(data.is_empty());
        let all_prep = db.preparation_time().as_nanos();
        drop(db);
        // The driver creates a private directory per database. Count any
        // SQLite sidecars that survived close, as in the layout benchmark.
        let closed: u64 = fs::read_dir(self.path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().metadata().unwrap().len())
            .sum();
        let mut db = Store::open(self.path, OPTIONS).unwrap();
        assert!(db.contains_bytes(&self.out[..w]).unwrap());
        assert_eq!(db.generation().unwrap(), 20);
        [
            setup,
            build,
            preparation,
            all_prep,
            flushes.into(),
            closed.into(),
        ]
    }
}

fn handshake(message: &str) {
    println!("{message}");
    let mut line = String::new();
    assert_ne!(io::stdin().read_line(&mut line).unwrap(), 0);
}

fn main() {
    let args: Vec<_> = env::args_os().collect();
    let workers: usize = args[1].to_str().unwrap().parse().unwrap();
    let group: usize = args[2].to_str().unwrap().parse().unwrap();
    assert!(matches!(group, 64 | 4096));
    let fixture = fs::read(&args[3]).unwrap();
    let domain =
        Domain::new(u16::from_be_bytes(fixture[..2].try_into().unwrap()) as usize).unwrap();
    let cap = rusqlite::Connection::open_in_memory().unwrap();
    let limit: i64 = cap
        .query_row("PRAGMA hard_heap_limit=8388608", [], |r| r.get(0))
        .unwrap();
    assert_eq!(limit, 8388608);
    let mut trial = Trial {
        domain,
        data: &fixture[2..],
        path: Path::new(&args[4]),
        group,
        calls: Vec::with_capacity(N / group),
        out: Vec::with_capacity(N * domain.byte_len()),
    };
    handshake("ready");
    let start = Instant::now();
    let [setup, build, prep, all_prep, flushes, closed] = if workers == 0 {
        trial.execute(None, start)
    } else {
        with_prefix_workers(workers, |team| trial.execute(Some(team), start)).unwrap()
    };
    let total = start.elapsed().as_nanos();
    handshake("done");
    // Verify the entire recovered generation outside both timers.
    let mut db = Store::open(trial.path, OPTIONS).unwrap();
    let mut expected = trial.out.as_slice();
    db.scan(|k| assert_eq!(expected.split_off(..k.len()).unwrap(), k))
        .unwrap();
    assert!(expected.is_empty());
    let latency = trial
        .calls
        .iter()
        .map(u128::to_string)
        .collect::<Vec<_>>()
        .join("|");
    println!(
        "{setup},{build},{prep},{all_prep},{flushes},{closed},{total},{},{latency}",
        rusqlite::version()
    );
}
