use super::*;
use crate::{Error, Options};
use std::fs;
use sultanset::Domain;

fn pair(dir: &Path, width: usize) -> [Store; 2] {
    ["a", "b"].map(|name| {
        Store::create(
            dir.join(name),
            Domain::new(width).unwrap(),
            Options::default(),
        )
        .unwrap()
    })
}

fn stages<T>(expected: u64, run: impl FnOnce() -> T) -> T {
    let before = STAGED.get();
    let value = run();
    assert_eq!(STAGED.get() - before, expected);
    value
}

fn output_error(result: Output) -> io::ErrorKind {
    match result {
        Err(ScanError::Consumer(e)) => e.kind(),
        result => panic!("expected output error, got {result:?}"),
    }
}

#[test]
fn every_format_stages_once_on_success_and_never_for_small_refusals() {
    let root = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let [mut a, mut b] = pair(root.path(), 8);
    for changed in [false, true] {
        if changed {
            b.assign(&[7], true).unwrap();
        }
        // Width 8 and length 256 give nine header bytes.
        for (format, event) in [
            (Format::Legacy, 2),
            (Format::Flat, 2),
            (Format::Compact, 5),
            (Format::Directional, 5),
            (Format::Packed, 2),
        ] {
            let size =
                9 + if format == Format::Legacy { 0 } else { 12 } + if changed { event } else { 0 };
            let path = out.path().join("changes");
            let mut write = |cap| {
                publish(&path, |stage| {
                    write_changes(&mut a, &mut b, stage, cap, format)
                })
            };
            for cap in [0, size - 1] {
                assert_eq!(
                    output_error(stages(0, || write(cap))),
                    io::ErrorKind::FileTooLarge
                );
                assert_eq!(out.path().read_dir().unwrap().count(), 0);
            }
            stages(1, || write(size)).unwrap();
            let saved = fs::read(&path).unwrap();
            assert_eq!(saved.len() as u64, size);
            assert_eq!(
                output_error(stages(0, || write(size))),
                io::ErrorKind::AlreadyExists
            );
            assert_eq!(fs::read(&path).unwrap(), saved);
            assert_eq!(out.path().read_dir().unwrap().count(), 1);
            fs::remove_file(&path).unwrap();
        }
    }
}

#[test]
fn path_budget_domain_and_storage_failures_have_distinct_precedence() {
    let root = tempfile::tempdir().unwrap();
    let [mut a, mut b] = pair(root.path(), 8);
    let mut other = Store::create(
        root.path().join("other"),
        Domain::new(9).unwrap(),
        Options::default(),
    )
    .unwrap();
    let missing = root.path().join("absent").join("changes");
    b.assign(&[7], true).unwrap();
    stages(0, || {
        // Absolute path conversion precedes even the fixed byte cost.
        assert_eq!(
            output_error(a.publish_changes(&mut b, "", 0)),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            output_error(a.publish_changes(&mut other, &missing, 20)),
            io::ErrorKind::FileTooLarge
        );
        assert!(matches!(
            a.publish_changes(&mut other, &missing, 21),
            Err(ScanError::Store(Error::Key(sultanset::Error::WrongDomain)))
        ));
        assert_eq!(
            output_error(a.publish_changes(&mut b, &missing, 22)),
            io::ErrorKind::FileTooLarge
        );
        assert_eq!(
            output_error(a.publish_changes(&mut b, &missing, 23)),
            io::ErrorKind::NotFound
        );
        assert!(!missing.parent().unwrap().exists());
        assert_eq!(b.generation().unwrap(), 0);
        assert_eq!(b.sync().unwrap(), 1);
        // Validate the store tail before attempting the final flush.
        b.count += 1;
        assert!(matches!(
            a.publish_changes(&mut b, &missing, 23),
            Err(ScanError::Store(Error::Corrupt))
        ));
        assert!(matches!(b.sync(), Err(Error::Reopen)));
        assert_eq!(a.generation().unwrap(), 0);
    });
}

#[test]
fn accepted_prefix_controls_spill_even_when_the_complete_file_is_larger() {
    let root = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let [mut a, mut b] = pair(root.path(), 1024);
    let path = out.path().join("packed");
    let missing = out.path().join("absent").join("packed");
    let key = |block: u32, slot: u32| {
        let mut k = [0; 128];
        k[124..].copy_from_slice(&((block << 12) | slot).to_be_bytes());
        k
    };
    // The last singleton will be rejected. Precede it with one group of
    // d additions and n-1 singletons. Prefix = 136 + 129n + 2d.
    for (n, d, prefix) in [(505, 127, 65535), (506, 63, 65536), (505, 128, 65537)] {
        for slot in 0..128 {
            b.assign(&key(0, slot), slot < d).unwrap();
        }
        for block in 1..=506 {
            b.assign(&key(block, 0), block <= n).unwrap();
        }
        let size = prefix + 129 + 12;
        let spills = prefix > 65536;
        let mut partial = Vec::new();
        let err = a.write_smallest_changes(&mut b, &mut partial, size - 1);
        assert!(
            matches!(err, Err(ScanError::Consumer(e)) if e.kind() == io::ErrorKind::FileTooLarge)
        );
        assert_eq!(!partial.is_empty(), spills);
        assert!(partial.len() as u64 <= prefix);
        assert_eq!(
            output_error(stages(u64::from(spills), || a.publish_packed_changes(
                &mut b,
                &path,
                size - 1
            ))),
            io::ErrorKind::FileTooLarge
        );
        assert_eq!(out.path().read_dir().unwrap().count(), 0);
        let err = output_error(stages(0, || {
            a.publish_packed_changes(&mut b, &missing, size - 1)
        }));
        assert_eq!(
            err,
            if spills {
                io::ErrorKind::NotFound
            } else {
                io::ErrorKind::FileTooLarge
            }
        );
        stages(1, || a.publish_packed_changes(&mut b, &path, size)).unwrap();
        assert_eq!(path.metadata().unwrap().len(), size);
        assert!(fs::read(&path).unwrap().starts_with(&partial));
        ChangeFile::open_packed(&path, size)
            .unwrap()
            .verify(&mut a, &mut b)
            .unwrap();
        fs::remove_file(&path).unwrap();
    }
    assert_eq!(b.generation().unwrap(), 0);
    assert_eq!(b.sync().unwrap(), 1);
}

// Exercise the buffered writer (including its discard-on-error path)
// through the real lazy file. The first write accepts a short prefix.
struct Fault<'a, 'b> {
    stage: &'a mut Staging<'b>,
    remaining: usize,
    attempts: usize,
}

impl Write for Fault<'_, '_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.attempts += 1;
        if self.remaining == 0 {
            return Err(io::Error::other("injected write"));
        }
        let n = self.stage.write(&buf[..buf.len().min(self.remaining)])?;
        self.remaining -= n;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.stage.flush()
    }
}

#[test]
fn partial_body_or_crc_is_discarded_without_retry() {
    let root = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let [mut a, mut b] = pair(root.path(), 8);
    b.assign(&[42], true).unwrap();
    for (remaining, attempts) in [(1, 2), (21, 3)] {
        let result = stages(1, || {
            publish(&out.path().join("packed"), |stage| {
                assert_eq!(stage.write(&[]).unwrap(), 0);
                stage.flush().unwrap();
                assert!(stage.temp.is_none());
                let mut fault = Fault {
                    stage,
                    remaining,
                    attempts: 0,
                };
                let result = write_changes(&mut a, &mut b, &mut fault, 23, Format::Packed);
                assert_eq!(fault.attempts, attempts);
                result
            })
        });
        assert!(matches!(result,Err(ScanError::Consumer(e)) if e.to_string()=="injected write"));
        assert_eq!(out.path().read_dir().unwrap().count(), 0);
        assert_eq!(b.generation().unwrap(), 0);
    }
}

#[test]
fn destination_appearing_after_staging_is_preserved() {
    let out = tempfile::tempdir().unwrap();
    let path = out.path().join("changes");
    let result = stages(1, || {
        publish(&path, |stage| {
            stage.write_all(b"ours").map_err(ScanError::Consumer)?;
            fs::write(&path, b"theirs").unwrap();
            Ok(())
        })
    });
    assert!(matches!(result, Err(ScanError::Consumer(e))
        if e.kind() == io::ErrorKind::AlreadyExists));
    assert_eq!(fs::read(&path).unwrap(), b"theirs");
    assert_eq!(out.path().read_dir().unwrap().count(), 1);
}
