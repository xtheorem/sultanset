//! Single-use worker for trusted comparison fixtures. The original driver is omitted.
#![forbid(unsafe_code)]
#[path = "../src/batch.rs"]
mod batch;
#[path = "../src/pager.rs"]
mod pager;
#[path = "../src/state.rs"]
mod state;
use rusqlite::{Connection, OptionalExtension};
use std::{env, fs, path::Path, time::Instant};
use sultanset::Domain;
use sultanset_store::{Error, Options, Result, Store};

const OPTIONS: Options = Options {
    cache_kib: 32,
    max_changes: 4096,
};
const N: usize = 65536;

trait Layout: Sized {
    fn connect(path: &Path, d: Domain, new: bool) -> Self;
    fn assign(&mut self, k: &[u8], value: bool);
    fn batch(&mut self, edits: &[(&[u8], bool)]);
    fn flushes(&self) -> Option<u64> {
        None
    }
    fn sync(&mut self) -> u64;
    fn contains(&mut self, k: &[u8]) -> bool;
    fn scan(&mut self, f: impl FnMut(&[u8]));
    fn state(&self) -> (u64, u64);
}

impl Layout for Store {
    fn connect(path: &Path, d: Domain, new: bool) -> Self {
        let db = if new {
            Store::create(path, d, OPTIONS)
        } else {
            Store::open(path, OPTIONS)
        }
        .unwrap();
        assert_eq!(db.domain(), d);
        db
    }
    fn assign(&mut self, k: &[u8], value: bool) {
        assert!(Store::assign(self, k, value).unwrap());
    }
    fn batch(&mut self, edits: &[(&[u8], bool)]) {
        assert_eq!(self.assign_batch(edits).unwrap(), edits.len());
    }
    #[cfg(feature = "metrics")]
    fn flushes(&self) -> Option<u64> {
        Some(self.block_flushes())
    }
    fn sync(&mut self) -> u64 {
        Store::sync(self).unwrap()
    }
    fn contains(&mut self, k: &[u8]) -> bool {
        self.contains_bytes(k).unwrap()
    }
    fn scan(&mut self, f: impl FnMut(&[u8])) {
        Store::scan(self, f).unwrap()
    }
    fn state(&self) -> (u64, u64) {
        (
            self.generation().unwrap(),
            self.cardinality().unwrap().try_u64().unwrap(),
        )
    }
}

// Plain SQLite B-tree with the same transaction, metadata and domain checks.
struct Rows {
    db: Connection,
    domain: Domain,
    count: u64,
    generation: u64,
    changes: u32,
}
impl Rows {
    fn apply(&mut self, k: &[u8], value: bool) {
        if self.changes == 0 {
            self.db.execute_batch("BEGIN IMMEDIATE").unwrap();
        }
        assert!(self.changes < OPTIONS.max_changes);
        let sql = if value {
            "INSERT OR IGNORE INTO keys VALUES(?1)"
        } else {
            "DELETE FROM keys WHERE k=?1"
        };
        assert_eq!(
            self.db.prepare_cached(sql).unwrap().execute([k]).unwrap(),
            1
        );
        self.changes += 1;
        if value {
            self.count += 1;
        } else {
            self.count -= 1;
        }
    }
}

impl Layout for Rows {
    fn connect(path: &Path, d: Domain, new: bool) -> Self {
        let db = pager::connect(path, new, OPTIONS.cache_kib).unwrap();
        if new {
            db.execute_batch(
                "BEGIN IMMEDIATE;
                CREATE TABLE state(id INTEGER PRIMARY KEY CHECK(id=1), data BLOB NOT NULL) STRICT;
                CREATE TABLE keys(k BLOB PRIMARY KEY) STRICT, WITHOUT ROWID;",
            )
            .unwrap();
            db.execute("INSERT INTO state VALUES(1,?1)", [state::encode(d, 0, 0)])
                .unwrap();
            db.execute_batch("COMMIT").unwrap();
        }
        let data: Vec<u8> = db
            .query_row("SELECT data FROM state WHERE id=1", [], |r| r.get(0))
            .unwrap();
        let (domain, count, generation) = state::decode(&data).unwrap();
        assert_eq!(domain, d);
        Self {
            db,
            domain,
            count,
            generation,
            changes: 0,
        }
    }
    fn assign(&mut self, k: &[u8], value: bool) {
        self.domain.address(k).unwrap();
        self.apply(k, value);
    }
    fn batch(&mut self, edits: &[(&[u8], bool)]) {
        let plan = batch::Batch::new(self.domain, OPTIONS.max_changes, edits).unwrap();
        for (key, value) in plan.winners() {
            self.apply(key, value);
        }
    }
    fn sync(&mut self) -> u64 {
        self.generation += 1;
        self.db
            .execute(
                "UPDATE state SET data=?1 WHERE id=1",
                [state::encode(self.domain, self.count, self.generation)],
            )
            .unwrap();
        self.db.execute_batch("COMMIT").unwrap();
        self.changes = 0;
        self.generation
    }
    fn contains(&mut self, k: &[u8]) -> bool {
        self.domain.address(k).unwrap();
        self.db
            .prepare_cached("SELECT 1 FROM keys WHERE k=?1")
            .unwrap()
            .query_row([k], |_| Ok(()))
            .optional()
            .unwrap()
            .is_some()
    }
    fn scan(&mut self, mut f: impl FnMut(&[u8])) {
        let mut q = self.db.prepare("SELECT k FROM keys ORDER BY k").unwrap();
        let mut rows = q.query([]).unwrap();
        while let Some(r) = rows.next().unwrap() {
            f(r.get_ref(0).unwrap().as_blob().unwrap());
        }
    }
    fn state(&self) -> (u64, u64) {
        (self.generation, self.count)
    }
}

fn bytes(dir: &Path) -> u64 {
    fs::read_dir(dir)
        .unwrap()
        .map(|p| p.unwrap().metadata().unwrap().len())
        .sum()
}

// The fixture's first 'remove' keys are removals. Each group stays
// entirely inside the original commit. Include descriptor construction.
fn submit(db: &mut impl Layout, data: &[u8], w: usize, remove: usize, group: usize) {
    if group == 0 {
        for (i, k) in data.chunks_exact(w).enumerate() {
            db.assign(k, i >= remove);
        }
    } else {
        for (part, keys) in data.chunks(group * w).enumerate() {
            let edits: Vec<_> = keys
                .chunks_exact(w)
                .enumerate()
                .map(|(i, k)| (k, part * group + i >= remove))
                .collect();
            db.batch(&edits);
        }
    }
}

fn trial<L: Layout>(d: Domain, mut data: &[u8], dir: &Path, grouping: Option<usize>) {
    let group = grouping.unwrap_or(0);
    assert!(group <= OPTIONS.max_changes as usize);
    let w = d.byte_len();
    let path = dir.join("db");
    let input = data.split_off(..w * N).unwrap();
    let mut out = Vec::with_capacity(w * N);
    let mut answers = Vec::with_capacity(1024);
    let (mut edit, mut sync, mut probe, mut scan) = (0, 0, 0, 0);
    let total = Instant::now();
    let mut db = L::connect(&path, d, true);
    // Store::create stages and reopens a database. Rows opens in place.
    // Charge both to total, but compare ingestion from a ready connection.
    let setup = total.elapsed().as_nanos();
    let ingest = Instant::now();
    for (i, batch) in input.chunks_exact(4096 * w).enumerate() {
        submit(&mut db, batch, w, 0, group);
        assert_eq!(db.sync(), i as u64 + 1);
    }
    let build = ingest.elapsed().as_nanos();
    let flushes = db.flushes();
    let mut largest = bytes(dir);
    for round in 0..4 {
        let mods = data.split_off(..512 * w).unwrap();
        let probes = data.split_off(..1024 * w).unwrap();
        let expected = data.split_off(..1024).unwrap();
        let sorted = data.split_off(..N * w).unwrap();
        let start = Instant::now();
        submit(&mut db, mods, w, 256, group);
        edit += start.elapsed().as_nanos();
        let start = Instant::now();
        assert_eq!(db.sync(), 17 + round);
        sync += start.elapsed().as_nanos();
        answers.clear();
        let start = Instant::now();
        for k in probes.chunks_exact(w) {
            answers.push(db.contains(k) as u8);
        }
        probe += start.elapsed().as_nanos();
        assert!(answers == expected);
        out.clear();
        let start = Instant::now();
        db.scan(|k| out.extend_from_slice(k));
        scan += start.elapsed().as_nanos();
        assert!(out == sorted);
        assert_eq!(db.state(), (17 + round, N as u64));
        largest = largest.max(bytes(dir));
    }
    assert!(data.is_empty());
    drop(db);
    let closed = bytes(dir);
    let start = Instant::now();
    let mut db = L::connect(&path, d, false);
    assert!(db.contains(&out[..w]));
    let reopen = start.elapsed().as_nanos();
    let end = total.elapsed().as_nanos();
    assert_eq!(db.state(), (20, N as u64));
    let mut got = vec![];
    db.scan(|k| got.extend_from_slice(k));
    assert!(got == out);
    if grouping.is_some() {
        let bound = group * (size_of::<(&[u8], bool)>() + size_of::<u32>());
        print!(
            "{bound},{},",
            flushes.map_or(String::new(), |n| n.to_string())
        );
    }
    println!(
        "{setup},{build},{edit},{sync},{probe},{scan},{reopen},{end},{largest},{closed},{}",
        rusqlite::version()
    );
    // Keep the process available for peak working set observation.
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).unwrap();
}

fn main() {
    let args: Vec<_> = env::args_os().collect();
    let fixture = fs::read(&args[2]).unwrap();
    let d = Domain::new(u16::from_be_bytes(fixture[..2].try_into().unwrap()) as usize).unwrap();
    let cap = Connection::open_in_memory().unwrap();
    let limit: i64 = cap
        .query_row("PRAGMA hard_heap_limit=8388608", [], |r| r.get(0))
        .unwrap();
    assert_eq!(limit, 8388608);
    let dir = Path::new(&args[3]);
    let method = args[1].to_str().unwrap();
    let (layout, group) = match method.split_once('-') {
        Some((layout, n)) => (layout, Some(n.parse().unwrap())),
        None => (method, None),
    };
    match layout {
        "blocks" => trial::<Store>(d, &fixture[2..], dir, group),
        "rows" => trial::<Rows>(d, &fixture[2..], dir, group),
        _ => panic!("expected rows or blocks"),
    }
}
