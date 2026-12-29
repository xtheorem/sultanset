//! The snapshot index against a plain ordered model, using frames assembled
//! here rather than by the library's writer.
#![cfg(feature = "snapshots")]
use std::{collections::BTreeSet, fs, path::PathBuf};
use sultanset::{
    AdaptiveSet, Count, Domain, Error, Rule, Set,
    snapshot::{
        IndexLimits, InventoryIndex, InventoryView, Limits, LoadError, SnapshotError, encode,
    },
};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

// Bitwise CRC-32, independent of the crate under test.
fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |mut c, &b| {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = (c >> 1) ^ (0xedb8_8320 & (c & 1).wrapping_neg());
        }
        c
    })
}

fn seal(mut body: Vec<u8>) -> Vec<u8> {
    let crc = crc32(&body);
    body.extend(crc.to_be_bytes());
    body
}

/// `None` when front coding is not allowed for these keys.
fn frame(
    width: u16,
    end: Option<&[u8]>,
    keys: &[Vec<u8>],
    trim: usize,
    front: bool,
) -> Option<Vec<u8>> {
    let stride = usize::from(width).div_ceil(8);
    let kept = stride - trim;
    let mut rows = Vec::new();
    let mut last = vec![0; stride];
    for key in keys {
        assert!(key[kept..].iter().all(|&b| b == 0));
        let mut p = 0;
        if front {
            while p < kept && key[p] == last[p] {
                p += 1;
            }
            rows.push(p as u8);
        }
        rows.extend(&key[p..kept]);
        last.clone_from(key);
    }
    if front && (kept < 2 || rows.len() >= kept * keys.len()) {
        return None;
    }
    let mut out = b"SSNP\x02".to_vec();
    out.push(u8::from(front) * 4 + u8::from(end.is_some()) * 2);
    out.extend(width.to_be_bytes());
    out.extend([0, trim as u8]);
    out.extend((keys.len() as u32).to_be_bytes());
    out.extend(end.unwrap_or(&[]));
    out.extend(rows);
    Some(seal(out))
}

fn budget(max_index_bytes: usize) -> IndexLimits {
    IndexLimits {
        max_index_bytes,
        ..IndexLimits::default()
    }
}

/// Every answer about `probes`, all members and all positions.
fn check(index: &InventoryIndex<'_>, d: Domain, keys: &[Vec<u8>], probes: &[Vec<u8>]) {
    let model: BTreeSet<_> = keys.iter().cloned().collect();
    assert_eq!((index.domain(), index.len()), (d, keys.len()));
    assert_eq!(index.is_empty(), keys.is_empty());
    for pair in probes.as_chunks::<2>().0 {
        let (lo, hi) = ((&pair[0]).min(&pair[1]), (&pair[0]).max(&pair[1]));
        if d.address(lo).is_err() || d.address(hi).is_err() {
            continue;
        }
        let inside = model.range(lo.clone()..hi.clone()).count() as u64;
        let at = |k: &[u8]| Count::from_be_bytes(d, k).unwrap();
        assert_eq!(index.range_count(at(lo)..at(hi)), Ok(inside.into()));
        if lo < hi {
            assert_eq!(index.range_count(at(hi)..at(lo)), Err(Error::InvalidWindow));
        }
    }
    for (i, key) in keys.iter().enumerate() {
        assert_eq!(index.select(i as u64).as_ref(), Some(key));
        assert_eq!(index.contains_bytes(key), Ok(true));
        assert_eq!(index.rank_bytes(key), Ok(i));
    }
    assert_eq!(index.select(keys.len() as u64), None);
    assert_eq!(index.select(d.length()), None);
    for probe in probes {
        if d.address(probe).is_err() {
            assert!(index.contains_bytes(probe).is_err());
            assert!(index.rank_bytes(probe).is_err());
            continue;
        }
        let below = model.range(..probe.clone()).count();
        assert_eq!(index.contains_bytes(probe), Ok(model.contains(probe)));
        assert_eq!(index.rank_bytes(probe), Ok(below));
        let end = Count::from_be_bytes(d, probe).unwrap();
        assert_eq!(index.count_below(end), Ok((below as u64).into()));
    }
    assert_eq!(
        index.count_below(d.length()),
        Ok((keys.len() as u64).into())
    );
}

/// Random keys with shared prefixes, zero suffixes and near misses.
#[test]
fn every_encoding_and_budget_matches_the_model() {
    let mut rng = Rng(0x2020);
    let (mut fronts, mut sparse) = (0, 0);
    for case in 0..600 {
        let width = [1, 7, 8, 12, 16, 31, 64, 65, 130, 256, 1023, 1024][case % 12];
        let stride = usize::from(width).div_ceil(8);
        let full = Domain::new(width.into()).unwrap();
        let top = 0xffu8 >> (8 * stride - usize::from(width));
        let zeros = rng.next() as usize % stride;
        let fixed = rng.next() as usize % (stride - zeros);
        let alphabet = [2, 3, 256][rng.next() as usize % 3];
        let base = rng.next() as u8;
        let mut draw = || {
            let mut key = vec![base; stride];
            for b in &mut key[fixed..stride - zeros] {
                *b = (rng.next() % alphabet) as u8;
            }
            key[stride - zeros..].fill(0);
            key[0] &= top;
            key
        };
        let wanted = [0, 1, 2, 31, 32, 33, 64, 200][case / 12 % 8];
        let mut pool: BTreeSet<_> = (0..wanted + 40).map(|_| draw()).collect();
        // Clip some domains exactly at the largest key drawn.
        let mut end = None;
        if case % 3 == 1 {
            end = pool.pop_last();
        }
        let d = match &end {
            Some(e) => {
                let length = Count::from_be_bytes(full, e).unwrap();
                Domain::with_len(width.into(), length).unwrap()
            }
            None => full,
        };
        let pool: Vec<_> = pool.into_iter().collect();
        let keys: Vec<_> = pool.iter().take(wanted).cloned().collect();
        let mut probes = pool;
        probes.extend(end.clone());
        probes.extend([vec![0; stride], vec![0xff; stride], vec![0; stride + 1]]);
        for i in 0..probes.len().min(60) {
            let mut near = probes[i].clone();
            let at = (i * 7) % near.len();
            near[at] ^= 1 << (i % 8);
            probes.push(near);
            let mut last = probes[i].clone();
            *last.last_mut().unwrap() |= 1;
            probes.push(last);
        }
        let trims: &[usize] = if keys.is_empty() { &[0] } else { &[0, zeros] };
        for &trim in trims {
            for front in [false, true] {
                let Some(data) = frame(width, end.as_deref(), &keys, trim, front) else {
                    continue;
                };
                fronts += usize::from(front);
                for cap in [0, 9, 60, 500, 1 << 20] {
                    let index = InventoryIndex::new(&data, budget(cap)).unwrap();
                    assert!(
                        index.index_bytes() <= cap,
                        "{} > {cap}",
                        index.index_bytes()
                    );
                    assert!(front || index.index_bytes() == 0);
                    sparse += usize::from(front && index.index_bytes() == 0);
                    check(&index, d, &keys, &probes);
                }
            }
        }
    }
    assert!(fronts > 200 && sparse > 50, "{fronts} {sparse}");
}

// Every subset of every length at one width.
fn subsets(width: u16, mut check: impl FnMut(&InventoryIndex<'_>, u64, u32)) {
    let full = 1u64 << width;
    for length in 0..=full {
        let d = Domain::with_len(width.into(), length).unwrap();
        let end = [length as u8];
        let end = (length < full).then_some(&end[..]);
        for bits in 0..1u32 << length {
            let keys: Vec<_> = (0..16)
                .filter(|i| bits >> i & 1 == 1)
                .map(|i| vec![i])
                .collect();
            let data = frame(width, end, &keys, 0, false).unwrap();
            let index = InventoryIndex::new(data, IndexLimits::default()).unwrap();
            assert_eq!(index.domain(), d);
            check(&index, length, bits);
        }
    }
}

#[test]
fn every_subset_of_four_bits() {
    subsets(4, |index, length, bits| {
        for k in 0..length {
            assert_eq!(index.contains_u64(k), Ok(bits >> k & 1 == 1));
            let below = (bits & ((1 << k) - 1)).count_ones();
            assert_eq!(index.count_below(k), Ok(u64::from(below).into()));
        }
        assert_eq!(index.contains_u64(length), Err(Error::OutOfDomain));
        assert_eq!(index.count_below(length + 1), Err(Error::InvalidWindow));
    });
}

#[test]
fn every_window_of_three_bits() {
    subsets(3, |index, length, bits| {
        for lo in 0..=length + 1 {
            for hi in 0..=length + 1 {
                let expected = if lo > hi || hi > length {
                    Err(Error::InvalidWindow)
                } else {
                    let inside = (lo..hi).filter(|k| bits >> k & 1 == 1).count();
                    Ok((inside as u64).into())
                };
                assert_eq!(index.range_count(lo..hi), expected);
            }
        }
    });
}

/// Accept exactly what the scanning view accepts, for resealed damage too.
#[test]
fn malformed_frames_never_open() {
    let keys: Vec<_> = (0..90u16)
        .map(|i| [&[9u8; 6][..], &(i * 5).to_be_bytes(), &[0, 0]].concat())
        .collect();
    let end = [&[9u8; 6][..], &[2, 0, 0, 0]].concat();
    let any = Limits {
        max_key_bytes: usize::MAX,
        ..Limits::default()
    };
    let mut accepted = 0;
    for front in [false, true] {
        let good = frame(80, Some(&end), &keys, 2, front).unwrap();
        for n in 0..good.len() {
            assert!(InventoryIndex::new(&good[..n], IndexLimits::default()).is_err());
        }
        for i in 0..good.len() {
            for flip in [1, 2, 4, 16, 128, 255] {
                let mut bad = good.clone();
                bad[i] ^= flip;
                let e = InventoryIndex::new(&bad, IndexLimits::default()).unwrap_err();
                assert_eq!(e, SnapshotError::Checksum);
                bad.truncate(good.len() - 4);
                let bad = seal(bad);
                let view = InventoryView::new(&bad, any).map(|v| v.len());
                let index = InventoryIndex::new(&bad, IndexLimits::default());
                assert_eq!(index.as_ref().map(|x| x.len()).map_err(|e| *e), view);
                if let Ok(index) = index {
                    accepted += 1;
                    let members: Vec<_> = (0..index.len())
                        .map(|i| index.select(i as u64).unwrap())
                        .collect();
                    assert!(members.is_sorted_by(|a, b| a < b));
                    check(&index, index.domain(), &members, &keys);
                }
            }
        }
    }
    assert!(accepted > 100, "{accepted}");
}

#[test]
fn only_plain_inventories_within_the_limits() {
    let d = Domain::new(1024).unwrap();
    let stock = AdaptiveSet::from_u64(d, 0..5000).unwrap();
    let list = stock.to_packed(5000).unwrap();
    let data = encode(&list, Limits::default()).unwrap();
    let exact = IndexLimits {
        max_bytes: data.len(),
        ..IndexLimits::default()
    };
    // Expanded keys exceed the frame limit many times over.
    assert!(data.len() < 5000 * 128 / 10);
    let index = InventoryIndex::new(&data, exact).unwrap();
    assert_eq!(index.encoded_bytes(), data.len());
    assert_eq!(index.select(4321), stock.select(4321));
    let short = IndexLimits {
        max_bytes: data.len() - 1,
        ..exact
    };
    assert_eq!(
        InventoryIndex::new(&data, short).unwrap_err(),
        SnapshotError::Limit
    );
    let small = Domain::new(8).unwrap();
    for set in [
        list.complement(),
        Set::rule(small, Rule::OddParity).unwrap(),
        Set::rule(small, Rule::Full).unwrap(),
    ] {
        let data = encode(&set, Limits::default()).unwrap();
        assert_eq!(
            InventoryIndex::new(data, IndexLimits::default()).unwrap_err(),
            SnapshotError::Invalid
        );
    }
}

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[test]
fn an_opened_file_is_independent_of_the_path() {
    let name = format!("sultanset-m20-{}.ssnp", std::process::id());
    let file = Scratch(std::env::temp_dir().join(name));
    let keys: Vec<_> = (0..300u32)
        .map(|i| (i * 7).to_be_bytes().to_vec())
        .collect();
    let data = frame(32, None, &keys, 0, true).unwrap();
    fs::write(&file.0, &data).unwrap();
    let limits = IndexLimits {
        max_bytes: data.len(),
        ..IndexLimits::default()
    };
    let index = InventoryIndex::open(&file.0, limits).unwrap();
    fs::remove_file(&file.0).unwrap();
    check(&index, Domain::new(32).unwrap(), &keys, &keys);
    fs::write(&file.0, [&data[..], &[0]].concat()).unwrap();
    assert!(matches!(
        InventoryIndex::open(&file.0, limits),
        Err(LoadError::Snapshot(SnapshotError::Limit))
    ));
    assert!(matches!(
        InventoryIndex::open(&file.0, IndexLimits::default()),
        Err(LoadError::Snapshot(SnapshotError::Checksum))
    ));
    assert!(matches!(
        InventoryIndex::open(std::env::temp_dir(), limits),
        Err(LoadError::NotFile)
    ));
}
