use super::{Change, Error::Corrupt, Result};
use sultanset::Domain;

// Full key with the low 12 bits cleared. A one-byte key has no prefix.
pub fn split<'a>(key: &[u8], scratch: &'a mut [u8; 128]) -> (&'a [u8], usize) {
    let n = key.len();
    let prefix = &mut scratch[..n];
    prefix.copy_from_slice(key);
    prefix[n - 1] = 0;
    if n > 1 {
        prefix[n - 2] &= 0xf0;
    }
    (prefix, slot(key))
}

pub(super) fn slot(key: &[u8]) -> usize {
    let n = key.len();
    let low = key[n - 1] as usize;
    if n > 1 {
        low | (usize::from(key[n - 2] & 15) << 8)
    } else {
        low
    }
}

#[cfg(test)]
thread_local! {
    static KEYS_BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// Replace all slot bits, including any left by the preceding visit.
pub(super) fn set_slot(key: &mut [u8], slot: usize) {
    #[cfg(test)]
    KEYS_BUILT.set(KEYS_BUILT.get() + 1);
    let n = key.len();
    key[n - 1] = slot as u8;
    if n > 1 {
        key[n - 2] = (key[n - 2] & 0xf0) | (slot >> 8) as u8;
    }
}

fn word_slots(index: usize, mut bits: u64) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        if bits == 0 {
            return None;
        }
        let j = bits.trailing_zeros() as usize;
        bits &= bits - 1;
        Some(64 * index + j)
    })
}

// The edit cache owns its prefix. Scans borrow it only until the next row.
pub struct Block<P = Vec<u8>> {
    pub prefix: P,
    words: [u64; 64],
    count: usize,
    pub dirty: bool,
}

impl<P: AsRef<[u8]>> Block<P> {
    pub fn empty(prefix: P) -> Self {
        Self {
            prefix,
            words: [0; 64],
            count: 0,
            dirty: false,
        }
    }

    #[cfg(feature = "change-files")]
    pub(super) fn words(&self) -> &[u64; 64] {
        &self.words
    }

    pub fn contains(&self, i: usize) -> bool {
        self.words[i / 64] & (1 << (i % 64)) != 0
    }

    pub fn toggle(&mut self, i: usize) {
        if self.contains(i) {
            self.count -= 1;
        } else {
            self.count += 1;
        }
        self.words[i / 64] ^= 1 << (i % 64);
        self.dirty = true;
    }

    fn slots(&self) -> impl Iterator<Item = usize> + '_ {
        self.words
            .iter()
            .enumerate()
            .flat_map(|(i, &word)| word_slots(i, word))
    }

    pub fn len(&self) -> usize {
        self.count
    }

    // Call only for equal prefixes. Slot i then denotes the same key on both sides.
    pub fn common_slots(&self, other: &Self) -> u64 {
        self.words
            .iter()
            .zip(&other.words)
            .map(|(a, b)| u64::from((a & b).count_ones()))
            .sum()
    }

    // Consume resident keys through this block's inclusive end. Keys below
    // the prefix missed every earlier block. Keep the first later key for
    // the next block, including when the current block has no matches.
    pub fn count_matches<'a>(
        &self,
        keys: &mut std::iter::Peekable<impl Iterator<Item = &'a [u8]>>,
    ) -> u64 {
        let prefix = self.prefix.as_ref();
        let end = &mut [0; 128][..prefix.len()];
        end.copy_from_slice(prefix);
        set_slot(end, 4095);
        // Sorted input crosses the lower bound only once. Keys in gaps
        // between populated blocks must still be consumed before probing.
        while keys.next_if(|key| *key < prefix).is_some() {}
        let mut hits = 0;
        while let Some(key) = keys.next_if(|key| *key <= &*end) {
            if self.contains(slot(key)) {
                hits += 1;
            }
        }
        hits
    }

    pub fn visit(&self, mut f: impl FnMut(&[u8])) {
        let Ok(()) = self.try_visit(|key| {
            f(key);
            Ok::<_, std::convert::Infallible>(())
        });
    }

    pub fn try_visit<E>(
        &self,
        mut f: impl FnMut(&[u8]) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        let prefix = self.prefix.as_ref();
        let key = &mut [0; 128][..prefix.len()];
        key.copy_from_slice(prefix);
        for i in self.slots() {
            set_slot(key, i);
            f(key)?;
        }
        Ok(())
    }

    // Equal prefixes only. Enumerate changed slots in one pass so additions
    // and removals stay interleaved in address order.
    pub fn try_visit_changes<E>(
        &self,
        new: &Self,
        mut visit: impl FnMut(&[u8], Change) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        let prefix = self.prefix.as_ref();
        let key = &mut [0; 128][..prefix.len()];
        key.copy_from_slice(prefix);
        for (i, (old, next)) in self.words.iter().zip(&new.words).enumerate() {
            for slot in word_slots(i, old ^ next) {
                set_slot(key, slot);
                visit(
                    key,
                    if new.contains(slot) {
                        Change::Added
                    } else {
                        Change::Removed
                    },
                )?;
            }
        }
        Ok(())
    }

    fn crc(prefix: &[u8], bytes: &[u8]) -> [u8; 4] {
        let mut h = crc32fast::Hasher::new();
        h.update(prefix);
        h.update(bytes);
        h.finalize().to_be_bytes()
    }

    // Length disambiguates a sorted u16 array from a full bitmap.
    pub fn encode(&self) -> Option<Vec<u8>> {
        if self.count == 0 {
            return None;
        }
        let mut data = Vec::with_capacity(4 + (2 * self.count).min(512));
        if self.count < 256 {
            for i in self.slots() {
                data.extend((i as u16).to_be_bytes());
            }
        } else {
            for word in self.words {
                data.extend(word.to_le_bytes());
            }
        }
        data.extend(Self::crc(self.prefix.as_ref(), &data));
        Some(data)
    }

    pub fn decode(d: Domain, prefix: P, bytes: &[u8]) -> Result<Self> {
        if prefix.as_ref().len() != d.byte_len()
            || split(prefix.as_ref(), &mut [0; 128]).1 != 0
            || !(6..=516).contains(&bytes.len())
        {
            return Err(Corrupt);
        }
        let (data, crc) = bytes.split_at(bytes.len() - 4);
        if crc != Self::crc(prefix.as_ref(), data) || !data.len().is_multiple_of(2) {
            return Err(Corrupt);
        }
        let mut b = Self::empty(prefix);
        if data.len() == 512 {
            for (word, chunk) in b.words.iter_mut().zip(data.as_chunks::<8>().0) {
                *word = u64::from_le_bytes(*chunk);
                b.count += word.count_ones() as usize;
            }
            if b.count < 256 {
                return Err(Corrupt);
            }
        } else {
            let mut prev = None;
            for chunk in data.as_chunks::<2>().0 {
                let i = usize::from(u16::from_be_bytes(*chunk));
                if i >= 4096 || prev.is_some_and(|p| p >= i) {
                    return Err(Corrupt);
                }
                b.toggle(i);
                prev = Some(i);
            }
            b.dirty = false;
        }
        // The domain is a prefix, so validating the largest member suffices.
        let j = b.words.iter().rposition(|&x| x != 0).ok_or(Corrupt)?;
        let max = j * 64 + 63 - b.words[j].leading_zeros() as usize;
        if d.byte_len() == 1 && max > 255 {
            return Err(Corrupt);
        }
        let key = &mut [0; 128][..d.byte_len()];
        key.copy_from_slice(b.prefix.as_ref());
        set_slot(key, max);
        d.address(key).map_err(|_| Corrupt)?;
        Ok(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorted_matches_skip_gaps_and_leave_the_next_block() {
        let mut first = Block::empty([0x10, 0]);
        first.toggle(0);
        first.toggle(4095);
        let mut last = Block::empty([0x30, 0]);
        last.toggle(0);
        let keys = [
            [0, 0],
            [0x0f, 255],
            [0x10, 0],
            [0x1f, 255],
            [0x20, 0],
            [0x30, 0],
        ];
        let mut keys = keys.iter().map(|k| k.as_slice()).peekable();
        assert_eq!(first.count_matches(&mut keys), 2);
        assert_eq!(keys.peek().copied(), Some([0x20, 0].as_slice()));
        assert_eq!(last.count_matches(&mut keys), 1);
        assert_eq!(keys.next(), None);
    }

    #[test]
    fn paired_reads_build_only_validation_keys_and_emitted_changes() {
        use crate::{Options, Store};
        let dir = tempfile::tempdir().unwrap();
        let [mut old, mut new] = ["old", "new"].map(|name| {
            Store::create(
                dir.path().join(name),
                Domain::new(16).unwrap(),
                Options::default(),
            )
            .unwrap()
        });
        for k in 0u16..4096 {
            old.assign(&k.to_be_bytes(), true).unwrap();
            new.assign(&k.to_be_bytes(), true).unwrap();
        }
        new.assign(&[0, 42], false).unwrap();
        old.assign(&[16, 1], true).unwrap();
        new.assign(&[32, 1], true).unwrap();
        old.sync().unwrap();
        new.sync().unwrap();

        // Each decoder reconstructs the maximum key once to check the domain.
        KEYS_BUILT.set(0);
        assert_eq!(
            old.compare(&mut new).unwrap().symmetric_difference_count(),
            3.into()
        );
        assert_eq!(KEYS_BUILT.replace(0), 4);
        assert_eq!(
            old.intersection_count_with_store(&mut new).unwrap(),
            4095.into()
        );
        assert_eq!(KEYS_BUILT.replace(0), 4);
        let mut emitted = 0;
        old.scan_changes(&mut new, |_, _| emitted += 1).unwrap();
        assert_eq!(emitted, 3);
        assert_eq!(KEYS_BUILT.replace(0), 4 + emitted);

        #[cfg(feature = "change-files")]
        {
            // Only the four input rows need a maximum for domain validation.
            let path = dir.path().join("changes.sdc");
            old.publish_compact_changes(&mut new, &path, 1024).unwrap();
            assert_eq!(KEYS_BUILT.replace(0), 4);
            crate::ChangeFile::open_compact(&path, 1024)
                .unwrap()
                .verify(&mut old, &mut new)
                .unwrap();
            assert_eq!(KEYS_BUILT.replace(0), 4);
        }
    }

    #[test]
    fn borrowed_and_cached_blocks_emit_every_slot_in_order() {
        for width in [8, 16, 257, 1024] {
            let domain = Domain::new(width).unwrap();
            let n = domain.byte_len();
            let mut prefix = vec![0; n];
            if n >= 2 {
                prefix[n - 2] = 0xb0;
            }
            let mut block = Block::empty(prefix.clone());
            let slots = if n == 1 { 256 } else { 4096 };
            for i in 0..slots {
                block.toggle(i);
            }
            let data = block.encode().unwrap();
            let borrowed = Block::decode(domain, prefix.as_slice(), &data).unwrap();
            let mut next = 0;
            borrowed.visit(|key| {
                let mut scratch = [0; 128];
                let (high, low) = split(key, &mut scratch);
                assert_eq!(high, prefix);
                assert_eq!(low, next);
                next += 1;
            });
            assert_eq!(next, slots);
            let owned = Block::decode(domain, prefix, &data).unwrap();
            assert!(owned.slots().eq(0..slots));
        }
    }
}
