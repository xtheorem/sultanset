use super::{
    Change, Digest, File, Format, Output, Path, ScanError, Store, TRAILER, buffer_capacity,
    compact, invalid,
};
use std::{
    fmt,
    io::{self, BufReader, Read, Take},
};
use sultanset::{Count, Domain};

/// A single pass over a bounded local change file. Opening checks the
/// header and file size. Only a successful scan or verification checks
/// the entire file. Use a stable regular file throughout the operation.
///
/// Other file types are refused before opening, since opening a FIFO can
/// block. The type is checked again on the open handle. If the path is
/// replaced by a FIFO between the first check and the open, the open can
/// still block. Keep the path in a trusted directory.
pub struct ChangeFile {
    input: BufReader<Digest<Take<File>>>,
    domain: Domain,
    records: u64,
    payload_bytes: u64,
    format: Format,
    previous: [u8; 128],
    record: [u8; 129],
}

/// A summary without keys, buffered bytes or the file path.
impl fmt::Debug for ChangeFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChangeFile")
            .field("format", &self.format)
            .field("domain", &self.domain)
            .field("payload_bytes", &self.payload_bytes)
            .finish_non_exhaustive()
    }
}

impl ChangeFile {
    /// Open SDC2, rejecting files above `max_bytes` before reading payload.
    /// No fallback to the unchecked legacy format is attempted.
    pub fn open(path: impl AsRef<Path>, max_bytes: u64) -> io::Result<Self> {
        Self::open_format(path.as_ref(), max_bytes, Format::Flat)
    }

    /// Open SDC3 only. Block framing is checked during scan or verification.
    /// The byte budget limits file size. Each block can expand to 4,096 events.
    pub fn open_compact(path: impl AsRef<Path>, max_bytes: u64) -> io::Result<Self> {
        Self::open_format(path.as_ref(), max_bytes, Format::Compact)
    }

    /// Open SDC4 only. The byte budget bounds storage. A single bitmap
    /// can expand to 4,096 events. Groups are checked during scan or verify.
    pub fn open_directional(path: impl AsRef<Path>, max_bytes: u64) -> io::Result<Self> {
        Self::open_format(path.as_ref(), max_bytes, Format::Directional)
    }

    /// Open SDC5 only. Scan or verify to validate the packed headers,
    /// canonical block boundaries, payloads and trailer. The file byte
    /// budget does not limit the number of callbacks to the same value.
    pub fn open_packed(path: impl AsRef<Path>, max_bytes: u64) -> io::Result<Self> {
        Self::open_format(path.as_ref(), max_bytes, Format::Packed)
    }

    /// Explicit legacy SDC1 input. Structural checks alone cannot detect
    /// loss of whole records. Use [`Self::verify`] against the original pair.
    pub fn open_v1(path: impl AsRef<Path>, max_bytes: u64) -> io::Result<Self> {
        Self::open_format(path.as_ref(), max_bytes, Format::Legacy)
    }

    fn open_format(path: &Path, max_bytes: u64, format: Format) -> io::Result<Self> {
        let checked = format != Format::Legacy;
        // Opening a FIFO waits for a writer. The path can still change
        // before the open, so also check what was actually opened.
        let regular = |meta: std::fs::Metadata| {
            if !meta.is_file() {
                return Err(invalid("expected a regular change file"));
            }
            Ok(meta)
        };
        regular(std::fs::metadata(path)?)?;
        let file = File::open(path)?;
        let meta = regular(file.metadata()?)?;
        let size = meta.len();
        if size > max_bytes {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let trailer = if checked { TRAILER } else { 0 };
        if size < 8 + trailer {
            return Err(invalid("short change file"));
        }
        // Never include the stored CRC itself in the running checksum.
        let body = file.take(size - if checked { 4 } else { 0 });
        let mut input = BufReader::with_capacity(buffer_capacity(size), Digest::new(body, checked));
        let mut header = [0; 7];
        input.read_exact(&mut header)?;
        if &header[..4] != format.magic() {
            return Err(invalid("wrong change file version"));
        }
        let width = u16::from_be_bytes([header[4], header[5]]) as usize;
        let full = Domain::new(width).map_err(|_| invalid("invalid address width"))?;
        let n = header[6] as usize;
        if !(1..=width / 8 + 1).contains(&n) {
            return Err(invalid("invalid length encoding"));
        }
        let mut length = [0; 129];
        input.read_exact(&mut length[..n])?;
        if n > 1 && length[0] == 0 {
            return Err(invalid("noncanonical length"));
        }
        let end = Count::from_be_bytes(full, &length[..n])
            .map_err(|_| invalid("invalid domain length"))?;
        let bytes = size
            .checked_sub(7 + n as u64 + trailer)
            .ok_or_else(|| invalid("short header"))?;
        let stride = full.byte_len() as u64 + 1;
        if format.grouped() {
            let minimum = if format == Format::Packed {
                stride
            } else {
                stride + 3
            };
            if bytes != 0 && (end == Count::from(0u64) || bytes < minimum) {
                return Err(invalid("impossible compact payload"));
            }
        } else if !bytes.is_multiple_of(stride) || Count::from(bytes / stride) > end {
            return Err(invalid("invalid record framing or population"));
        }
        let domain = Domain::with_len(width, end).map_err(|_| invalid("invalid domain"))?;
        Ok(Self {
            input,
            domain,
            records: 0,
            payload_bytes: bytes,
            format,
            previous: [0; 128],
            record: [0; 129],
        })
    }

    /// The domain declared by the file, including its logical length.
    pub fn domain(&self) -> Domain {
        self.domain
    }

    fn next_flat(&mut self) -> io::Result<Option<(&[u8], Change)>> {
        if self.payload_bytes == 0 {
            return Ok(None);
        }
        let n = self.domain.byte_len();
        self.input.read_exact(&mut self.record[..=n])?;
        let change = match self.record[0] {
            0 => Change::Removed,
            1 => Change::Added,
            _ => return Err(invalid("invalid change direction")),
        };
        let key = &self.record[1..=n];
        self.domain
            .address(key)
            .map_err(|_| invalid("change outside domain"))?;
        if self.records != 0 && key <= &self.previous[..n] {
            return Err(invalid("changes must be strictly increasing"));
        }
        self.previous[..n].copy_from_slice(key);
        self.payload_bytes -= (n + 1) as u64;
        self.records += 1;
        Ok(Some((key, change)))
    }

    fn finish(mut self) -> io::Result<u64> {
        if self.payload_bytes != 0 {
            return Err(invalid("extra changes in file"));
        }
        if self.input.get_ref().crc.is_some() {
            let mut count = [0; 8];
            self.input.read_exact(&mut count)?;
            if u64::from_be_bytes(count) != self.records {
                return Err(invalid("change count mismatch"));
            }
        }
        let digest = self.input.into_inner();
        let mut file = digest.inner.into_inner();
        if let Some(crc) = digest.crc {
            let mut stored = [0; 4];
            file.read_exact(&mut stored)?;
            if u32::from_be_bytes(stored) != crc.finalize() {
                return Err(invalid("change checksum mismatch"));
            }
        }
        use std::io::Seek;
        if file.stream_position()? != file.metadata()?.len() {
            return Err(invalid("change file size changed during read"));
        }
        Ok(self.records)
    }

    /// Stream ordered changes and return the exact record count.
    /// Output remains provisional until success. Callback errors stop
    /// immediately, skipping the rest of the file and its integrity check.
    pub fn scan(self, visit: impl FnMut(&[u8], Change) -> io::Result<()>) -> io::Result<u64> {
        self.scan_with_limit(u64::MAX, visit)
    }

    /// Like [`Self::scan`], with at most `max_events` callbacks. Returns
    /// [`io::ErrorKind::FileTooLarge`] if the event budget is exceeded.
    /// Flat files are checked from their size before any callback. For
    /// grouped files, admit whole validated blocks only. Earlier callbacks
    /// remain provisional and an error can leave the tail unchecked.
    /// A limit of zero accepts only an empty stream.
    pub fn scan_with_limit(
        mut self,
        max_events: u64,
        mut visit: impl FnMut(&[u8], Change) -> io::Result<()>,
    ) -> io::Result<u64> {
        if self.format.grouped() {
            self.records = compact::scan(
                self.format,
                &mut self.input,
                &mut self.payload_bytes,
                self.domain,
                max_events,
                visit,
            )?;
            return self.finish();
        }
        let stride = self.domain.byte_len() as u64 + 1;
        if self.payload_bytes / stride > max_events {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        while let Some((key, change)) = self.next_flat()? {
            visit(key, change)?;
        }
        self.finish()
    }

    /// Match every key and direction against a fresh scan of `old` and `new`,
    /// including pending edits. Success proves equality of the change streams,
    /// not database identity. No edits are applied or committed.
    ///
    /// File errors and mismatches return [`ScanError::Consumer`] and may
    /// stop before the tails. Store errors retain their usual recovery rules.
    pub fn verify(mut self, old: &mut Store, new: &mut Store) -> Output {
        if self.domain != old.domain() || self.domain != new.domain() {
            return Err(ScanError::Consumer(invalid("change domain mismatch")));
        }
        let summary = if self.format.grouped() {
            // Each grouped version has one encoding of this ordered
            // difference. Match full frames directly, never just a digest.
            let mut frame = [0; compact::MAX_FRAME];
            compact::groups(self.format, old, new, &mut self.records, |expected, _| {
                self.payload_bytes = self
                    .payload_bytes
                    .checked_sub(expected.len() as u64)
                    .ok_or_else(|| invalid("missing changes"))?;
                let actual = &mut frame[..expected.len()];
                self.input.read_exact(actual)?;
                if actual != expected {
                    return Err(invalid("change block does not match stores"));
                }
                Ok(())
            })?
        } else {
            old.try_scan_changes(new, |key, change| {
                if self.next_flat()? != Some((key, change)) {
                    return Err(invalid("change does not match stores"));
                }
                Ok(())
            })?
        };
        self.finish().map_err(ScanError::Consumer)?;
        Ok(summary)
    }
}
