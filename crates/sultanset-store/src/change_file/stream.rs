use super::{Format, Output, Store, Write, write_changes};

impl Store {
    /// Write one experimental SDC2 difference at the sink's current position.
    /// Includes pending edits, without committing either store. Requires
    /// `change-files`. No seeking, staging file or second merge is needed.
    ///
    /// `max_bytes` covers this message including header, count and CRC32,
    /// before any downstream transformation. The encoder buffers at most
    /// 64 KiB of output. A successful return means both store tails passed
    /// validation, all bytes were accepted and the sink's [`Write::flush`]
    /// succeeded after the checksum. Short writes and interrupted I/O are
    /// retried. The caller owns framing, codec finalization and durability.
    ///
    /// Treat output as provisional. On **any** error, abandon the message.
    /// The sink may have accepted a prefix or even all bytes on flush failure.
    /// No rollback is possible. A budget refusal returns
    /// [`crate::ScanError::Consumer`] with [`std::io::ErrorKind::FileTooLarge`].
    /// Sink errors also return `Consumer` and can leave unread input unchecked.
    /// A panic during a spill can unwind through the active merge. If
    /// catching a writer panic, discard output and reopen both stores.
    /// Use [`Self::publish_changes`] for no-overwrite publication to a path.
    ///
    /// ```
    /// use sultanset::Domain;
    /// use sultanset_store::{ChangeFormat, Options, Store};
    /// let dir = tempfile::tempdir()?;
    /// let d = Domain::new(16)?;
    /// let mut old = Store::create(dir.path().join("old"), d, Options::default())?;
    /// let mut new = Store::create(dir.path().join("new"), d, Options::default())?;
    /// new.assign(&42u16.to_be_bytes(), true)?;
    /// let mut bytes = Vec::new();
    /// let counts = old.write_changes(&mut new, &mut bytes, 25)?;
    /// assert_eq!(counts.right_only_count(), 1.into());
    /// assert_eq!(&bytes[..4], b"SDC2");
    /// let mut frame = [0u8; 25];
    /// let (format, _) = old.write_smallest_changes(&mut new, &mut &mut frame[..], 25)?;
    /// assert_eq!(format, ChangeFormat::Sdc5);
    /// assert_eq!(&frame[..4], b"SDC5");
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn write_changes(
        &mut self,
        new: &mut Store,
        sink: &mut dyn Write,
        max_bytes: u64,
    ) -> Output {
        write_changes(self, new, sink, max_bytes, Format::Flat)
    }

    /// Stream one SDC5 difference using the encoding of
    /// [`Self::publish_packed_changes`]. All bytes are provisional until
    /// success. The budget, flush and failure rules of [`Self::write_changes`] apply.
    pub fn write_packed_changes(
        &mut self,
        new: &mut Store,
        sink: &mut dyn Write,
        max_bytes: u64,
    ) -> Output {
        write_changes(self, new, sink, max_bytes, Format::Packed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ChangeFormat, Error, Options, ScanError};
    use std::{
        fs,
        io::{self, ErrorKind},
        path::Path,
    };
    use sultanset::Domain;

    fn pair(dir: &Path, d: Domain) -> [Store; 2] {
        ["old", "new"].map(|name| Store::create(dir.join(name), d, Options::default()).unwrap())
    }

    // Interrupt every other write, including within the CRC, and the first
    // flush. Stop exactly at a chosen byte, or fail after all bytes arrived.
    #[derive(Default)]
    struct Choppy {
        bytes: Vec<u8>,
        writes: usize,
        flushes: usize,
        stop: Option<usize>,
        fail_flush: bool,
    }
    impl Write for Choppy {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.writes += 1;
            if self.writes % 2 == 1 {
                return Err(ErrorKind::Interrupted.into());
            }
            let left = self.stop.unwrap_or(usize::MAX) - self.bytes.len();
            if left == 0 {
                return Err(ErrorKind::BrokenPipe.into());
            }
            let n = bytes.len().min(3).min(left);
            self.bytes.extend_from_slice(&bytes[..n]);
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.flushes += 1;
            if self.flushes == 1 {
                return Err(ErrorKind::Interrupted.into());
            }
            if self.fail_flush {
                return Err(io::Error::other("flush"));
            }
            Ok(())
        }
    }

    #[test]
    fn clipped_pending_short_writes_and_sink_failures() {
        let dir = tempfile::tempdir().unwrap();
        let [mut a, mut b] = pair(dir.path(), Domain::with_len(16, 5001).unwrap());
        a.assign(&[0, 0], true).unwrap();
        b.assign(&[0, 1], true).unwrap();
        b.assign(&5000u16.to_be_bytes(), true).unwrap();
        let mut reference = Vec::new();
        let before = super::super::STAGED.get();
        let (format, counts) = a
            .write_smallest_changes(&mut b, &mut reference, 30)
            .unwrap();
        assert_eq!(format, ChangeFormat::Sdc2);
        assert_eq!(counts.left_only_count(), 1.into());
        assert_eq!(counts.right_only_count(), 2.into());
        assert_eq!(reference.len(), 30);
        let mut short = [0u8; 29];
        assert!(
            matches!(a.write_changes(&mut b,&mut &mut short[..],30), Err(ScanError::Consumer(e)) if e.kind()==ErrorKind::WriteZero)
        );
        assert_eq!(short, reference[..29]);
        for cut in 0..=30 {
            let mut out = Choppy {
                stop: Some(cut),
                ..Default::default()
            };
            let result = a.write_changes(&mut b, &mut out, 30);
            if cut == 30 {
                result.unwrap();
                assert_eq!(out.flushes, 2);
            } else {
                assert!(
                    matches!(result,Err(ScanError::Consumer(e)) if e.kind()==ErrorKind::BrokenPipe)
                );
                assert_eq!(out.flushes, 0);
            }
            assert_eq!(out.bytes, reference[..cut]);
        }
        let mut out = Choppy {
            fail_flush: true,
            ..Default::default()
        };
        assert!(
            matches!(a.write_smallest_changes(&mut b,&mut out,30),Err(ScanError::Consumer(e)) if e.to_string()=="flush")
        );
        assert_eq!(out.flushes, 2);
        assert_eq!(out.bytes, reference);
        let mut prefix = vec![77];
        assert!(
            matches!(a.write_smallest_changes(&mut b,&mut prefix,29),Err(ScanError::Consumer(e)) if e.kind()==ErrorKind::FileTooLarge)
        );
        assert_eq!(prefix, [77]);
        a.write_changes(&mut b, &mut prefix, 30).unwrap();
        assert_eq!(prefix[1..], reference);
        assert_eq!(super::super::STAGED.get(), before);
        assert_eq!((a.sync().unwrap(), b.sync().unwrap()), (1, 1));
    }

    #[test]
    fn domain_and_header_errors_never_touch_the_sink() {
        for width in [8, 16, 1024] {
            let dir = tempfile::tempdir().unwrap();
            let [mut a, mut b] = pair(dir.path(), Domain::new(width).unwrap());
            let mut other = Store::create(
                dir.path().join("other"),
                Domain::with_len(width, 1).unwrap(),
                Options::default(),
            )
            .unwrap();
            let mut out = Choppy::default();
            assert!(matches!(a.write_smallest_changes(&mut b, &mut out, 0),
                Err(ScanError::Consumer(e)) if e.kind() == ErrorKind::FileTooLarge));
            assert!(matches!(
                a.write_smallest_changes(&mut other, &mut out, u64::MAX),
                Err(ScanError::Store(Error::Key(sultanset::Error::WrongDomain)))
            ));
            assert_eq!((out.writes, out.flushes), (0, 0));
            let mut expected = Vec::new();
            a.write_smallest_changes(&mut b, &mut expected, u64::MAX)
                .unwrap();
            a.write_smallest_changes(&mut b, &mut out, expected.len() as u64)
                .unwrap();
            assert_eq!(out.bytes, expected);
            assert_eq!(out.flushes, 2);
        }
    }

    #[test]
    fn interrupted_spills_late_budget_and_corrupt_tail() {
        let dir = tempfile::tempdir().unwrap();
        let [mut a, mut b] = pair(dir.path(), Domain::new(1024).unwrap());
        for i in 0..600u32 {
            let mut key = [0; 128];
            key[124..].copy_from_slice(&(i << 12).to_be_bytes());
            b.assign(&key, true).unwrap();
        }
        let cap = 148 + 129 * 600;
        for packed in [true, false] {
            let path = dir.path().join(if packed { "packed" } else { "flat" });
            if packed {
                a.publish_packed_changes(&mut b, &path, cap).unwrap();
            } else {
                a.publish_changes(&mut b, &path, cap).unwrap();
            }
            let reference = fs::read(path).unwrap();
            let mut out = Choppy::default();
            let write = if packed {
                Store::write_packed_changes
            } else {
                Store::write_changes
            };
            write(&mut a, &mut b, &mut out, cap).unwrap();
            assert_eq!(out.bytes, reference);
            assert_eq!(out.flushes, 2);
            let mut short = Choppy::default();
            assert!(
                matches!(write(&mut a,&mut b,&mut short,cap-1),Err(ScanError::Consumer(e)) if e.kind()==ErrorKind::FileTooLarge)
            );
            assert!(!short.bytes.is_empty() && short.bytes.len() < reference.len());
            assert!(reference.starts_with(&short.bytes));
            assert_eq!(short.flushes, 0);
            let mut broken = Choppy {
                stop: Some(97),
                ..Default::default()
            };
            assert!(
                matches!(write(&mut a,&mut b,&mut broken,cap),Err(ScanError::Consumer(e)) if e.kind()==ErrorKind::BrokenPipe)
            );
            assert_eq!(broken.bytes, reference[..97]);
            assert_eq!(broken.writes, 68); // 33 short successes, then failure, each interrupted first
            assert_eq!(broken.flushes, 0);
        }
        b.count += 1;
        let mut out = Choppy::default();
        assert!(matches!(
            a.write_smallest_changes(&mut b, &mut out, cap),
            Err(ScanError::Store(Error::Corrupt))
        ));
        assert!(!out.bytes.is_empty() && out.bytes.len() < cap as usize - 12);
        assert_eq!(out.flushes, 0);
        assert!(matches!(b.sync(), Err(Error::Reopen)));
        assert_eq!(a.generation().unwrap(), 0);
    }
}
