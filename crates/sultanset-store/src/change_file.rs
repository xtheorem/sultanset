use super::{Change, ScanError, Store, StoreComparison};
use std::{
    fs::File,
    io::{self, BufWriter, Read, Write},
    path::Path,
};
use tempfile::NamedTempFile;

mod compact;
mod payload;
mod plan;
mod reader;
mod smallest;
#[cfg(test)]
mod staging_tests;
mod stream;
pub use plan::{ChangeFormat, ChangeLimit, ChangePlan};
pub use reader::ChangeFile;

// Clamp before converting so even a u64::MAX budget works on 32-bit hosts.
fn buffer_capacity(bound: u64) -> usize {
    bound.min(64 * 1024) as usize
}

// SDC2 through SDC5 append a big-endian u64 record count and CRC32 of all preceding
// bytes, including that count.
const TRAILER: u64 = 8 + 4;

fn overhead(length_bytes: usize, checked: bool) -> u64 {
    7 + length_bytes as u64 + if checked { TRAILER } else { 0 }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Format {
    Legacy,
    Flat,
    Compact,
    Directional,
    Packed,
}

impl Format {
    fn grouped(self) -> bool {
        matches!(self, Self::Compact | Self::Directional | Self::Packed)
    }

    fn magic(self) -> &'static [u8; 4] {
        match self {
            Self::Legacy => b"SDC1",
            Self::Flat => b"SDC2",
            Self::Compact => b"SDC3",
            Self::Directional => b"SDC4",
            Self::Packed => b"SDC5",
        }
    }
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

// Checksum below the buffer, once per chunk rather than once per key.
struct Digest<T> {
    inner: T,
    crc: Option<crc32fast::Hasher>,
}

impl<T> Digest<T> {
    fn new(inner: T, checked: bool) -> Self {
        Self {
            inner,
            crc: checked.then(crc32fast::Hasher::new),
        }
    }
}

impl<T: Read> Read for Digest<T> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        if let Some(crc) = &mut self.crc {
            crc.update(&buf[..n]);
        }
        Ok(n)
    }
}

impl<T: Write> Write for Digest<T> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        if let Some(crc) = &mut self.crc {
            crc.update(&buf[..n]);
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

type Output<T = StoreComparison> = Result<T, ScanError<io::Error>>;

impl Store {
    /// Publish an experimental binary change stream to a new local path.
    /// Requires the `change-files` feature and a trusted destination directory.
    /// Never replaces an existing file. Includes pending edits on both handles
    /// without committing them. Returns [`ScanError::Consumer`] for output errors.
    ///
    /// The destination path is resolved up front, under the path rules of
    /// [`Store::create`]. In particular a name ending in `-wal`, `-shm` or
    /// `-journal` is refused, since SQLite could later delete the file. The
    /// check for an existing destination and the temporary file wait until
    /// buffered output first reaches the filesystem. A budget or input
    /// failure before that point can precede an existing file, missing
    /// directory or permission error. An output error can therefore occur
    /// after pending blocks have been flushed within their uncommitted
    /// transactions. Publication follows complete validation, a buffered
    /// flush and file sync. This does not sync
    /// the directory or guarantee recovery after a crash. Cleanup is best effort.
    /// On Unix the file is created with mode 0600. Change it after publication
    /// if other users need access.
    /// The format is experimental and carries no store identity.
    ///
    /// `max_bytes` covers the SDC2 header, records, count and checksum. An over-budget file
    /// returns a consumer error of kind [`io::ErrorKind::FileTooLarge`].
    ///
    /// ```
    /// use sultanset::Domain;
    /// use sultanset_store::{Options, Store};
    /// let dir = tempfile::tempdir()?;
    /// let d = Domain::new(1024).unwrap();
    /// let mut old = Store::create(dir.path().join("old"), d, Options::default())?;
    /// let mut new = Store::create(dir.path().join("new"), d, Options::default())?;
    /// new.assign(&[255; 128], true)?;
    /// let path = dir.path().join("changes.sdc");
    /// let summary = old.publish_changes(&mut new, &path, 1024)?;
    /// assert_eq!(summary.right_only_count(), 1.into());
    /// assert_eq!(path.metadata()?.len(), 277);
    /// let file = sultanset_store::ChangeFile::open(&path, 1024)?;
    /// let checked = file.verify(&mut old, &mut new)?;
    /// assert_eq!(checked.right_only_count(), 1.into());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn publish_changes(
        &mut self,
        new: &mut Store,
        path: impl AsRef<Path>,
        max_bytes: u64,
    ) -> Output {
        publish(path.as_ref(), |file| {
            self.write_changes(new, file, max_bytes)
        })
    }

    /// Publish an experimental SDC3 file with the same guarantees and byte
    /// budget as [`Self::publish_changes`]. Groups changes by 4,096-slot
    /// block. At 512 changes the sizes tie and SDC3 uses two directional
    /// bitmaps. Isolated changes can cost more than SDC2. As for SDC2,
    /// path resolution and header budget errors may precede store checks.
    /// The event count must fit in a `u64`. Read with [`ChangeFile::open_compact`].
    ///
    /// ```
    /// use sultanset::Domain;
    /// use sultanset_store::{Store, ChangeFile, Options};
    /// let dir = tempfile::tempdir()?;
    /// let domain = Domain::new(1024).unwrap();
    /// let mut a = Store::create(dir.path().join("a"), domain, Options::default())?;
    /// let mut b = Store::create(dir.path().join("b"), domain, Options::default())?;
    /// b.assign(&[255; 128], true)?;
    /// let path = dir.path().join("compact.sdc");
    /// a.publish_compact_changes(&mut b, &path, 280)?;
    /// let checked = ChangeFile::open_compact(path, 280)?.verify(&mut a, &mut b)?;
    /// assert_eq!(checked.right_only_count(), 1.into());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn publish_compact_changes(
        &mut self,
        new: &mut Store,
        path: impl AsRef<Path>,
        max_bytes: u64,
    ) -> Output {
        publish(path.as_ref(), |file| {
            write_changes(self, new, file, max_bytes, Format::Compact)
        })
    }

    /// Publish experimental SDC4 with the same checks and byte budget as
    /// [`Self::publish_compact_changes`]. Blocks with only additions or
    /// only removals use a single bitmap starting at 256 changes. Mixed
    /// blocks retain the 512-change threshold. The count must fit in u64.
    ///
    /// ```
    /// use sultanset::Domain;
    /// use sultanset_store::{Store, ChangeFile, Options};
    /// let dir = tempfile::tempdir()?;
    /// let d = Domain::new(1024).unwrap();
    /// let mut a = Store::create(dir.path().join("a"), d, Options::default())?;
    /// let mut b = Store::create(dir.path().join("b"), d, Options::default())?;
    /// for i in 0..=255 {
    ///     let mut key = [0; 128];
    ///     key[127] = i;
    ///     b.assign(&key, true)?;
    /// }
    /// let path = dir.path().join("directional.sdc");
    /// a.publish_directional_changes(&mut b, &path, 790)?;
    /// let checked = ChangeFile::open_directional(path, 790)?.verify(&mut a, &mut b)?;
    /// assert_eq!(checked.right_only_count(), 256.into());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn publish_directional_changes(
        &mut self,
        new: &mut Store,
        path: impl AsRef<Path>,
        max_bytes: u64,
    ) -> Output {
        publish(path.as_ref(), |file| {
            write_changes(self, new, file, max_bytes, Format::Directional)
        })
    }

    /// Publish experimental SDC5 with the budget and guarantees of
    /// [`Self::publish_changes`]. Each singleton block uses a tag and
    /// full key. Larger blocks pack the count into the aligned prefix
    /// and use the payload rules of [`Self::publish_directional_changes`].
    /// The event count must fit in a `u64`.
    ///
    /// ```
    /// use sultanset::Domain;
    /// use sultanset_store::{Store, ChangeFile, Options};
    /// let dir = tempfile::tempdir()?;
    /// let domain = Domain::new(1024).unwrap();
    /// let mut old = Store::create(dir.path().join("old"), domain, Options::default())?;
    /// let mut new = Store::create(dir.path().join("new"), domain, Options::default())?;
    /// new.assign(&[255; 128], true)?;
    /// let path = dir.path().join("packed.sdc");
    /// old.publish_packed_changes(&mut new, &path, 277)?;
    /// let checked = ChangeFile::open_packed(path, 277)?.verify(&mut old, &mut new)?;
    /// assert_eq!(checked.right_only_count(), 1.into());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn publish_packed_changes(
        &mut self,
        new: &mut Store,
        path: impl AsRef<Path>,
        max_bytes: u64,
    ) -> Output {
        publish(path.as_ref(), |file| {
            self.write_packed_changes(new, file, max_bytes)
        })
    }

    /// Reproduce the original SDC1 experiment without a count or checksum.
    /// Prefer [`Store::publish_changes`] for new files.
    pub fn publish_changes_v1(
        &mut self,
        new: &mut Store,
        path: impl AsRef<Path>,
        max_bytes: u64,
    ) -> Output {
        publish(path.as_ref(), |file| {
            write_changes(self, new, file, max_bytes, Format::Legacy)
        })
    }
}

// Keep the file owner outside BufWriter. On error write_changes discards
// the buffered prefix and dropping this owner removes any spilled prefix.
struct Staging<'a> {
    path: &'a Path,
    dir: &'a Path,
    temp: Option<NamedTempFile>,
}

#[cfg(any(test, feature = "metrics"))]
thread_local! {
    static STAGED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

impl Staging<'_> {
    fn file(&mut self) -> io::Result<&mut File> {
        let temp = match &mut self.temp {
            Some(temp) => temp,
            slot @ None => {
                // Avoid writing a file that cannot be published. The
                // final rename still settles a race without replacing.
                crate::pager::check_vacant(self.path, "change file already exists")?;
                let temp = NamedTempFile::new_in(self.dir)?;
                #[cfg(any(test, feature = "metrics"))]
                STAGED.set(STAGED.get().saturating_add(1));
                slot.insert(temp)
            }
        };
        Ok(temp.as_file_mut())
    }
}

impl Write for Staging<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        self.file()?.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        match &mut self.temp {
            Some(temp) => temp.as_file_mut().flush(),
            None => Ok(()),
        }
    }
}

#[cfg(feature = "metrics")]
impl Store {
    /// Successful temporary change file creations on this thread, across stores.
    pub fn change_files_staged() -> u64 {
        STAGED.get()
    }

    // Preserve the direct, pre-scan staging control for paired experiments.
    #[doc(hidden)]
    pub fn publish_packed_changes_eager(
        &mut self,
        new: &mut Store,
        path: impl AsRef<Path>,
        max_bytes: u64,
    ) -> Output {
        publish(path.as_ref(), |stage| {
            let file = stage.file().map_err(ScanError::Consumer)?;
            write_changes(self, new, file, max_bytes, Format::Packed)
        })
    }
}

fn publish<T>(path: &Path, write: impl FnOnce(&mut Staging<'_>) -> Output<T>) -> Output<T> {
    let path = crate::location::resolve(path).map_err(ScanError::Consumer)?;
    let dir = path.parent().ok_or_else(|| {
        ScanError::Consumer(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a file path",
        ))
    })?;
    let mut stage = Staging {
        path: &path,
        dir,
        temp: None,
    };
    let summary = write(&mut stage)?;
    // Even a difference with zero events must have written its header.
    let temp = stage
        .temp
        .ok_or_else(|| ScanError::Consumer(io::Error::other("missing change file header")))?;
    temp.as_file().sync_all().map_err(ScanError::Consumer)?;
    temp.persist_noclobber(&path)
        .map_err(|e| ScanError::Consumer(e.error))?;
    Ok(summary)
}

fn write_changes(
    old: &mut Store,
    new: &mut Store,
    file: &mut dyn Write,
    max_bytes: u64,
    format: Format,
) -> Output {
    buffered(file, max_bytes, format != Format::Legacy, |out| {
        encode(old, new, out, max_bytes, format)
    })
}

fn buffered<T, W: Write + ?Sized>(
    file: &mut W,
    max_bytes: u64,
    checked: bool,
    write: impl FnOnce(&mut BufWriter<Digest<&mut W>>) -> Output<T>,
) -> Output<T> {
    let mut out = BufWriter::with_capacity(buffer_capacity(max_bytes), Digest::new(file, checked));
    let result = write(&mut out);
    // Disarm BufWriter before handling errors. Never retry a failed prefix
    // on drop or flush the caller's writer between the count and checksum.
    let (mut digest, tail) = out.into_parts();
    let summary = result?;
    let tail = tail.map_err(|_| ScanError::Consumer(io::Error::other("writer panicked")))?;
    digest.write_all(&tail).map_err(ScanError::Consumer)?;
    if let Some(crc) = digest.crc {
        digest
            .inner
            .write_all(&crc.finalize().to_be_bytes())
            .map_err(ScanError::Consumer)?;
    }
    loop {
        match digest.inner.flush() {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            result => break result.map_err(ScanError::Consumer)?,
        }
    }
    Ok(summary)
}

fn header(out: &mut impl Write, format: Format, width: usize, length: &[u8]) -> io::Result<()> {
    out.write_all(format.magic())?;
    out.write_all(&(width as u16).to_be_bytes())?;
    out.write_all(&[length.len() as u8])?;
    out.write_all(length)
}

fn flat_event(out: &mut impl Write, key: &[u8], change: Change) -> io::Result<()> {
    out.write_all(&[u8::from(change == Change::Added)])?;
    out.write_all(key)
}

fn encode(
    old: &mut Store,
    new: &mut Store,
    out: &mut impl Write,
    max_bytes: u64,
    format: Format,
) -> Output {
    let checked = format != Format::Legacy;
    let domain = old.domain();
    let length = domain.length().to_be_bytes();
    let too_large = || io::Error::from(io::ErrorKind::FileTooLarge);
    let mut remaining = max_bytes
        .checked_sub(overhead(length.len(), checked))
        .ok_or_else(|| ScanError::Consumer(too_large()))?;
    header(out, format, domain.width(), &length).map_err(ScanError::Consumer)?;
    let mut count = 0u64;
    let summary = if format.grouped() {
        compact::groups(format, old, new, &mut count, |frame, _| {
            remaining = remaining
                .checked_sub(frame.len() as u64)
                .ok_or_else(too_large)?;
            out.write_all(frame)
        })?
    } else {
        old.try_scan_changes(new, |key, change| {
            remaining = remaining
                .checked_sub(1 + key.len() as u64)
                .ok_or_else(too_large)?;
            count += 1; // each event costs at least two bytes of the u64 budget
            flat_event(out, key, change)
        })?
    };
    if checked {
        out.write_all(&count.to_be_bytes())
            .map_err(ScanError::Consumer)?;
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Error, Options};
    use std::fs;
    use sultanset::Domain;

    fn pair(dir: &Path, domain: Domain) -> [Store; 2] {
        ["a", "b"].map(|name| Store::create(dir.join(name), domain, Options::default()).unwrap())
    }

    #[test]
    fn io_capacity_follows_the_file_or_budget_up_to_64_kib() {
        for n in [0, 8, 27, 65535, 65536, 65537, u64::MAX] {
            assert_eq!(buffer_capacity(n) as u64, n.min(65536));
        }
    }

    #[test]
    fn event_limits_cover_every_version_and_stop_before_group_expansion() {
        let root = tempfile::tempdir().unwrap();
        let [mut a, mut b] = pair(root.path(), Domain::with_len(14, 8193).unwrap());
        let formats = [
            Format::Legacy,
            Format::Flat,
            Format::Compact,
            Format::Directional,
            Format::Packed,
        ];
        let open_file = |path: &Path, cap, format| match format {
            Format::Legacy => ChangeFile::open_v1(path, cap),
            Format::Flat => ChangeFile::open(path, cap),
            Format::Compact => ChangeFile::open_compact(path, cap),
            Format::Directional => ChangeFile::open_directional(path, cap),
            Format::Packed => ChangeFile::open_packed(path, cap),
        };
        for format in formats {
            let path = root.path().join(format!("empty{}", format.magic()[3]));
            publish(&path, |file| {
                write_changes(&mut a, &mut b, file, 64, format)
            })
            .unwrap();
            assert_eq!(
                open_file(&path, 64, format)
                    .unwrap()
                    .scan_with_limit(0, |_, _| panic!("unexpected event"))
                    .unwrap(),
                0
            );
        }
        // One singleton, an entire one-way block, one last singleton.
        a.assign(&4095u16.to_be_bytes(), true).unwrap();
        for k in 4096u16..=8192 {
            b.assign(&k.to_be_bytes(), true).unwrap();
        }
        for format in formats {
            let path = root.path().join(format!("full{}", format.magic()[3]));
            publish(&path, |file| {
                write_changes(&mut a, &mut b, file, u64::MAX, format)
            })
            .unwrap();
            let open = || open_file(&path, u64::MAX, format).unwrap();
            for (limit, grouped_visits) in [(0, 0), (1, 1), (4096, 1), (4097, 4097), (4098, 4098)] {
                let mut visits = 0;
                let result = open().scan_with_limit(limit, |key, change| {
                    assert_eq!(key, (4095u16 + visits).to_be_bytes());
                    assert_eq!(
                        change,
                        if visits == 0 {
                            Change::Removed
                        } else {
                            Change::Added
                        }
                    );
                    visits += 1;
                    Ok(())
                });
                if limit < 4098 {
                    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::FileTooLarge);
                    assert_eq!(visits, if format.grouped() { grouped_visits } else { 0 });
                } else {
                    assert_eq!(result.unwrap(), 4098);
                    assert_eq!(visits, 4098);
                }
            }
            let err = open()
                .scan_with_limit(4098, |_, _| Err(io::Error::other("stop")))
                .unwrap_err();
            assert_eq!(err.to_string(), "stop");
        }
    }

    #[test]
    fn matching_events_still_require_valid_store_totals() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("changes");
        let [mut a, mut b] = pair(dir.path(), Domain::new(8).unwrap());
        b.assign(&[1], true).unwrap();
        a.publish_changes(&mut b, &path, 100).unwrap();
        b.count += 1;
        let result = ChangeFile::open(&path, 100).unwrap().verify(&mut a, &mut b);
        assert!(matches!(result, Err(ScanError::Store(Error::Corrupt))));
        assert!(matches!(b.sync(), Err(Error::Reopen)));
        assert_eq!(a.generation().unwrap(), 0);
    }

    #[test]
    fn exact_byte_budget_clipped_domain_no_overwrite_and_cleanup() {
        let root = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let path = output.path().join("change");
        let [mut a, mut b] = pair(root.path(), Domain::with_len(16, 5000).unwrap());
        a.assign(&[0, 3], true).unwrap();
        b.assign(&[0, 2], true).unwrap();
        b.assign(&[0, 3], true).unwrap();
        a.assign(&4999u16.to_be_bytes(), true).unwrap();
        let expected = b"SDC1\x00\x10\x02\x13\x88\x01\x00\x02\x00\x13\x87";
        for cap in [0, 8, 9, 14] {
            assert!(matches!(a.publish_changes_v1(&mut b, &path, cap),
                Err(ScanError::Consumer(e)) if e.kind()==io::ErrorKind::FileTooLarge));
            assert_eq!(fs::read_dir(output.path()).unwrap().count(), 0);
        }
        let summary = a.publish_changes_v1(&mut b, &path, 15).unwrap();
        assert_eq!(summary.intersection_count(), 1.into());
        assert_eq!(fs::read(&path).unwrap(), expected);
        assert!(
            matches!(b.publish_changes(&mut a, &path, 27), Err(ScanError::Consumer(e)) if e.kind()==io::ErrorKind::AlreadyExists)
        );
        assert_eq!(fs::read(&path).unwrap(), expected);
        assert_eq!(fs::read_dir(output.path()).unwrap().count(), 1);
        assert_eq!((a.sync().unwrap(), b.sync().unwrap()), (1, 1));
    }

    #[test]
    fn empty_full_width_header_and_late_failure_after_buffer_spill() {
        let root = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let path = output.path().join("change");
        let [mut a, mut b] = pair(root.path(), Domain::new(1024).unwrap());
        assert!(a.publish_changes_v1(&mut b, &path, 136).unwrap().is_equal());
        let bytes = fs::read(&path).unwrap();
        assert_eq!(&bytes[..8], b"SDC1\x04\x00\x81\x01");
        assert_eq!(&bytes[8..], &[0; 128]);
        fs::remove_file(&path).unwrap();
        for n in 0u16..1024 {
            let mut key = [0; 128];
            key[126..].copy_from_slice(&n.to_be_bytes());
            a.assign(&key, true).unwrap();
        }
        a.count += 1;
        assert!(matches!(
            a.publish_changes(&mut b, &path, u64::MAX),
            Err(ScanError::Store(Error::Corrupt))
        ));
        assert_eq!(fs::read_dir(output.path()).unwrap().count(), 0);
        assert!(matches!(a.sync(), Err(Error::Reopen)));
        assert_eq!(b.generation().unwrap(), 0);
    }

    struct Failing<'a> {
        file: &'a mut File,
        fail_flush: bool,
    }
    impl Write for Failing<'_> {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if !self.fail_flush && self.file.metadata()?.len() >= 9 {
                return Err(io::Error::other("write"));
            }
            self.file.write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::other("flush"))
        }
    }

    #[test]
    fn write_or_flush_error_leaves_no_output_and_no_failed_handles() {
        let dir = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let [mut a, mut b] = pair(dir.path(), Domain::new(8).unwrap());
        b.assign(&[7], true).unwrap();
        for format in [
            Format::Flat,
            Format::Compact,
            Format::Directional,
            Format::Packed,
        ] {
            for fail_flush in [false, true] {
                let result = publish(&output.path().join("changes"), |file| {
                    write_changes(
                        &mut a,
                        &mut b,
                        &mut Failing {
                            file: file.file().map_err(ScanError::Consumer)?,
                            fail_flush,
                        },
                        u64::MAX,
                        format,
                    )
                });
                let expected = if fail_flush { "flush" } else { "write" };
                assert!(matches!(result, Err(ScanError::Consumer(e)) if e.to_string()==expected));
                assert_eq!(fs::read_dir(output.path()).unwrap().count(), 0);
                assert_eq!(a.compare(&mut b).unwrap().right_only_count(), 1.into());
            }
        }
    }

    #[test]
    fn compact_corrupt_store_totals_reject_publication_and_verification() {
        for format in [Format::Compact, Format::Directional, Format::Packed] {
            for verify in [true, false] {
                let dir = tempfile::tempdir().unwrap();
                let out = tempfile::tempdir().unwrap();
                let path = out.path().join("file");
                let [mut a, mut b] = pair(dir.path(), Domain::new(32).unwrap());
                for i in 0..11000u32 {
                    b.assign(&(i << 12).to_be_bytes(), true).unwrap();
                }
                let write = |a: &mut Store, b: &mut Store| {
                    publish(&path, |file| write_changes(a, b, file, u64::MAX, format))
                };
                if verify {
                    write(&mut a, &mut b).unwrap();
                }
                b.count += 1;
                let result = if verify {
                    match format {
                        Format::Packed => ChangeFile::open_packed(&path, u64::MAX),
                        Format::Directional => ChangeFile::open_directional(&path, u64::MAX),
                        _ => ChangeFile::open_compact(&path, u64::MAX),
                    }
                    .unwrap()
                    .verify(&mut a, &mut b)
                } else {
                    write(&mut a, &mut b)
                };
                assert!(matches!(result, Err(ScanError::Store(Error::Corrupt))));
                assert_eq!(
                    fs::read_dir(out.path()).unwrap().count(),
                    usize::from(verify)
                );
                assert!(matches!(b.sync(), Err(Error::Reopen)));
                assert_eq!(a.generation().unwrap(), 0);
            }
        }
    }
}
