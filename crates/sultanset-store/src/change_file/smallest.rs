use super::{
    ChangeFormat, Format, Output, Path, ScanError, Store, StoreComparison, Write, buffered,
    compact, flat_event, header, invalid, io, overhead, publish,
};

// At widths 9..=16 a packed frame costs at most 3 + 2d bytes for
// d events. With at most 16 frames, packed cannot lose to 3D flat
// bytes once D >= 48. Until then at most 48 + 2*47 bytes are undecided.
const BLOCKS: usize = 16;
const COMMIT_AT: usize = 3 * BLOCKS;
const PREFIX: usize = COMMIT_AT + 2 * (COMMIT_AT - 1);
const MAX_BODY: u64 = (BLOCKS * (3 + 1024)) as u64;

impl Store {
    /// Publish the smaller complete SDC2 or SDC5 file in one store merge.
    /// Both formats must be acceptable to the receiver. Ties use SDC2
    /// through 8 bits and SDC5 from 9 bits up. Returns the actual format
    /// and the comparison for the published difference.
    ///
    /// The same byte budget, pending edits, deferred staging and no-overwrite
    /// guarantees as [`Self::publish_changes`] apply. This minimizes file
    /// bytes only. Use the matching explicit reader for the returned format.
    ///
    /// ```
    /// use sultanset::Domain;
    /// use sultanset_store::{ChangeFile, ChangeFormat, Options, Store};
    /// let dir = tempfile::tempdir()?;
    /// let d = Domain::new(16)?;
    /// let mut old = Store::create(dir.path().join("old"), d, Options::default())?;
    /// let mut new = Store::create(dir.path().join("new"), d, Options::default())?;
    /// old.assign(&[0, 1], true)?;
    /// new.assign(&[0, 2], true)?;
    /// let path = dir.path().join("changes");
    /// let (format, summary) = old.publish_smallest_changes(&mut new, &path, 28)?;
    /// assert_eq!(format, ChangeFormat::Sdc2);
    /// assert_eq!(summary.symmetric_difference_count(), 2.into());
    /// ChangeFile::open(&path, 28)?.verify(&mut old, &mut new)?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn publish_smallest_changes(
        &mut self,
        new: &mut Store,
        path: impl AsRef<Path>,
        max_bytes: u64,
    ) -> Output<(ChangeFormat, StoreComparison)> {
        publish(path.as_ref(), |file| {
            self.write_smallest_changes(new, file, max_bytes)
        })
    }

    /// Stream the smaller of SDC2 and SDC5 in one checked merge, with
    /// the tie rule of [`Self::publish_smallest_changes`]. Returns the
    /// selected format and both stores' comparison. The receiver must
    /// accept either format. All bytes are provisional until success.
    /// See [`Self::write_changes`] for budget, flush and failure semantics.
    pub fn write_smallest_changes(
        &mut self,
        new: &mut Store,
        file: &mut dyn Write,
        max_bytes: u64,
    ) -> Output<(ChangeFormat, StoreComparison)> {
        match self.domain().byte_len() {
            1 => self
                .write_changes(new, file, max_bytes)
                .map(|s| (ChangeFormat::Sdc2, s)),
            2 => {
                let length = self.domain().length().to_be_bytes();
                let base = overhead(length.len(), true);
                let budget = max_bytes
                    .checked_sub(base)
                    .ok_or_else(|| ScanError::Consumer(io::ErrorKind::FileTooLarge.into()))?;
                buffered(file, max_bytes.min(base + MAX_BODY), true, |out| {
                    narrow(self, new, out, &length, budget)
                })
            }
            _ => self
                .write_packed_changes(new, file, max_bytes)
                .map(|s| (ChangeFormat::Sdc5, s)),
        }
    }
}

// Ordered blocks keep the undecided frames within PREFIX. Return an error
// rather than panic during a merge if that reasoning is ever violated.
fn hold(prefix: &mut [u8; PREFIX], used: usize, frame: &[u8]) -> io::Result<()> {
    prefix
        .get_mut(used..used + frame.len())
        .ok_or_else(|| invalid("undecided changes exceed their bound"))?
        .copy_from_slice(frame);
    Ok(())
}

fn narrow(
    old: &mut Store,
    new: &mut Store,
    out: &mut impl Write,
    length: &[u8],
    budget: u64,
) -> Output<(ChangeFormat, StoreComparison)> {
    let domain = old.domain();
    let mut prefix = [0; PREFIX];
    let mut packed = 0usize;
    let mut streaming = false;
    let mut count = 0;
    let summary = compact::groups(Format::Packed, old, new, &mut count, |frame, events| {
        // At most 65,536 events and 16 frames. Both costs are monotone.
        let next = packed + frame.len();
        if (next as u64).min(3 * events) > budget {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        if events < COMMIT_AT as u64 {
            hold(&mut prefix, packed, frame)?;
        } else {
            if !streaming {
                header(out, Format::Packed, domain.width(), length)?;
                out.write_all(&prefix[..packed])?;
                streaming = true;
            }
            out.write_all(frame)?;
        }
        packed = next;
        Ok(())
    })?;

    let format = if streaming {
        ChangeFormat::Sdc5
    } else if packed as u64 <= 3 * count {
        header(out, Format::Packed, domain.width(), length).map_err(ScanError::Consumer)?;
        out.write_all(&prefix[..packed])
            .map_err(ScanError::Consumer)?;
        ChangeFormat::Sdc5
    } else {
        // Only a flat win requires decoding, and only the undecided prefix.
        header(out, Format::Flat, domain.width(), length).map_err(ScanError::Consumer)?;
        let mut bytes = packed as u64;
        let decoded = compact::scan(
            Format::Packed,
            &mut &prefix[..packed],
            &mut bytes,
            domain,
            count,
            |key, change| flat_event(out, key, change),
        )
        .map_err(ScanError::Consumer)?;
        if decoded != count {
            return Err(ScanError::Consumer(invalid("packed prefix count mismatch")));
        }
        ChangeFormat::Sdc2
    };
    out.write_all(&count.to_be_bytes())
        .map_err(ScanError::Consumer)?;
    Ok((format, summary))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Error, Options};
    use sultanset::Domain;

    #[test]
    fn all_pairs_in_a_clipped_four_element_universe() {
        let dir = tempfile::tempdir().unwrap();
        let d = Domain::with_len(9, 4u64).unwrap();
        let [mut a, mut b] = ["a", "b"]
            .map(|name| Store::create(dir.path().join(name), d, Options::default()).unwrap());
        for x in 0u8..16 {
            for y in 0u8..16 {
                for i in 0..4 {
                    a.assign(&[0, i], x & (1 << i) != 0).unwrap();
                    b.assign(&[0, i], y & (1 << i) != 0).unwrap();
                }
                let events = (x ^ y).count_ones() as u64;
                let expected = if events == 2 {
                    ChangeFormat::Sdc2
                } else {
                    ChangeFormat::Sdc5
                };
                let cap = 20 + (3 * events).min(3 + 2 * events);
                let mut file = Vec::new();
                let (format, summary) = buffered(&mut file, cap, true, |out| {
                    narrow(&mut a, &mut b, out, &[4], cap - 20)
                })
                .unwrap();
                assert_eq!(format, expected);
                assert_eq!(summary.symmetric_difference_count(), events.into());
                assert_eq!(file.len() as u64, cap);
                let mut control = Vec::new();
                let fixed = if events == 2 {
                    Format::Flat
                } else {
                    Format::Packed
                };
                super::super::write_changes(&mut a, &mut b, &mut control, cap, fixed).unwrap();
                assert_eq!(file, control);
            }
        }
    }

    #[test]
    fn undecided_buffer_refuses_overflow_without_a_partial_copy() {
        let mut prefix = [0; PREFIX];
        hold(&mut prefix, PREFIX - 3, &[1; 3]).unwrap();
        for used in [PREFIX - 2, PREFIX, PREFIX + 5] {
            let before = prefix;
            let err = hold(&mut prefix, used, &[2; 3]).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
            assert_eq!(prefix, before);
        }
    }

    #[test]
    fn invalid_tail_after_commit_discards_buffered_frames() {
        let dir = tempfile::tempdir().unwrap();
        let [mut a, mut b] = ["a", "b"].map(|name| {
            Store::create(
                dir.path().join(name),
                Domain::new(16).unwrap(),
                Options::default(),
            )
            .unwrap()
        });
        for key in 0..48u16 {
            b.assign(&key.to_be_bytes(), true).unwrap();
        }
        b.sync().unwrap();
        b.count += 1;
        let path = dir.path().join("bad");
        let before = super::super::STAGED.get();
        assert!(matches!(
            a.publish_smallest_changes(&mut b, &path, u64::MAX),
            Err(ScanError::Store(Error::Corrupt))
        ));
        assert_eq!(super::super::STAGED.get(), before);
        assert!(!path.exists());
        assert!(matches!(b.sync(), Err(Error::Reopen)));
        assert_eq!(a.generation().unwrap(), 0);
    }
}
