//! Leave real WAL files behind without running any connection destructors.
use std::{env, fs, path::Path, process};
use sultanset::Domain;
use sultanset_store::{Options, Store};

const OPTIONS: Options = Options {
    cache_kib: 32,
    max_changes: 20000,
};

fn crash(dir: &Path, phase: &str) {
    let status = process::Command::new(env::current_exe().unwrap())
        .args(["--exact", "crash_writer", "--ignored"])
        .env("STORE_FIXTURE", dir)
        .env("STORE_PHASE", phase)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(23));
}

#[test]
#[ignore = "subprocess only, terminates the test binary"]
fn crash_writer() {
    let dir = std::path::PathBuf::from(env::var_os("STORE_FIXTURE").unwrap());
    let phase = env::var("STORE_PHASE").unwrap();
    let path = dir.join("db");
    drop(Store::create(&path, Domain::new(64).unwrap(), OPTIONS).unwrap());
    let mut s = Store::open(path, OPTIONS).unwrap();
    for i in 0..64u64 {
        s.assign(&i.to_be_bytes(), true).unwrap();
    }
    assert_eq!(s.sync().unwrap(), 1);
    let first = fs::metadata(dir.join("db-wal")).unwrap().len();
    fs::write(dir.join("ack"), first.to_string()).unwrap();
    let n = if phase.starts_with("spill") {
        12000
    } else {
        300
    };
    if phase.ends_with("-batch") || phase.ends_with("-pool") {
        let keys: Vec<_> = (1..=n as u64)
            .rev()
            .map(|i| recovery_key(i, &phase).to_be_bytes())
            .collect();
        let mut edits: Vec<_> = keys.iter().map(|k| (k.as_slice(), true)).collect();
        edits.extend([(&[0; 8][..], true), (&[0; 8][..], false)]);
        #[cfg(feature = "parallel")]
        if phase.ends_with("-pool") {
            sultanset_store::parallel::with_prefix_workers(4, |team| {
                assert_eq!(s.assign_partitioned(team, &edits).unwrap(), n + 1);
                if phase.starts_with("commit") {
                    assert_eq!(s.sync().unwrap(), 2);
                }
                process::exit(23);
            })
            .unwrap();
        }
        assert_eq!(s.assign_batch(&edits).unwrap(), n + 1);
    } else {
        s.assign(&0u64.to_be_bytes(), false).unwrap();
        for i in 1..=n as u64 {
            s.assign(&(i << 16).to_be_bytes(), true).unwrap();
        }
    }
    if phase.starts_with("commit") {
        assert_eq!(s.sync().unwrap(), 2);
    }
    process::exit(23);
}

fn recovery_key(i: u64, phase: &str) -> u64 {
    // Exercise all sixteen bins, including when only 300 keys are written.
    if phase.ends_with("-pool") {
        (i << 60) | (i << 16)
    } else {
        i << 16
    }
}

fn verify(path: &Path, generation: u64, phase: &str) {
    let mut s = Store::open(path, OPTIONS).unwrap();
    assert_eq!(s.generation().unwrap(), generation);
    let mut got = vec![];
    s.scan(|k| got.push(u64::from_be_bytes(k.try_into().unwrap())))
        .unwrap();
    let mut expected: Vec<u64> = (0..64).collect();
    if generation == 2 {
        expected.remove(0);
        expected.extend((1..=300).map(|i| recovery_key(i, phase)));
        expected.sort_unstable();
    }
    assert_eq!(got, expected);
    assert_eq!(s.cardinality().unwrap(), (got.len() as u64).into());
    s.assign(&u64::MAX.to_be_bytes(), true).unwrap();
    assert_eq!(s.sync().unwrap(), generation + 1);
    drop(s);
    assert!(
        Store::open(path, OPTIONS)
            .unwrap()
            .contains_bytes(&u64::MAX.to_be_bytes())
            .unwrap()
    );
}

#[test]
fn uncommitted_spill_is_invisible() {
    #[cfg(feature = "parallel")]
    check_spill("spill-pool");
    for phase in ["spill", "spill-batch"] {
        check_spill(phase);
    }
}

fn check_spill(phase: &str) {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    crash(p, phase);
    let ack = fs::read_to_string(p.join("ack"))
        .unwrap()
        .parse::<u64>()
        .unwrap();
    assert!(fs::metadata(p.join("db-wal")).unwrap().len() > ack + 32768);
    verify(&p.join("db"), 1, phase);
}

#[test]
fn interrupted_second_commit() {
    #[cfg(feature = "parallel")]
    check_commit("commit-pool");
    for phase in ["commit", "commit-batch"] {
        check_commit(phase);
    }
}

fn check_commit(phase: &str) {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    crash(p, phase);
    let ack = fs::read_to_string(p.join("ack"))
        .unwrap()
        .parse::<usize>()
        .unwrap();
    let log = fs::read(p.join("db-wal")).unwrap();
    // Each SQLite WAL frame has a 24-byte header and one database page.
    let size = 24 + u32::from_be_bytes(log[8..12].try_into().unwrap()) as usize;
    assert!(log.len() >= ack + 2 * size);
    assert_eq!((log.len() - ack) % size, 0);
    for start in (ack..log.len()).step_by(size) {
        for n in [
            start,
            start + 1,
            start + 23,
            start + 24,
            start + size / 2,
            start + size - 1,
        ] {
            let copy = tempfile::tempdir().unwrap();
            let db = copy.path().join("db");
            fs::copy(p.join("db"), &db).unwrap();
            fs::write(copy.path().join("db-wal"), &log[..n]).unwrap();
            verify(&db, 1, phase);
        }
    }
    verify(&p.join("db"), 2, phase);
}
