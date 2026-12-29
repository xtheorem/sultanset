//! M24 independent qualification of [`RegionalFixedSet`], written from its
//! public contract.
//!
//! Address universe: unsigned big-endian keys of [`Domain::byte_len`] bytes
//! in [0, length). A key is a member from an effective insert until an
//! effective remove or a clear. The models are an ordered map from each
//! member to where its bytes were last seen and a bitmask, each with a member
//! limit. Every case states which keys its domain refuses. The tests compare
//! every point call, both ordered exports and the place of each stored key.
//!
//! Heap counts are the requests and frees that the calling thread makes to
//! the Rust global allocator of this test binary. A realloc counts as one of
//! each. They exclude other threads, the stack and the operating system.
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use sultanset::{Count, Domain, Error, RegionalFixedSet};

thread_local! {
    /// Requests, requested bytes and frees. Const cells never allocate.
    static HEAP: Cell<[usize; 3]> = const { Cell::new([0; 3]) };
    /// Refuse this thread's next request of exactly this many bytes.
    static REFUSE: Cell<usize> = const { Cell::new(0) };
}

/// Requests this large are refused without asking the system.
const HUGE: usize = 1 << 31;

struct Meter;

// SAFETY: a refused request returns null. Every other call goes to System
// with the caller's own pointer and layout. The provided zeroed alloc and
// realloc are built from these two methods.
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let size = layout.size();
        let _ = HEAP.try_with(|heap| {
            let [requests, bytes, frees] = heap.get();
            heap.set([requests + 1, bytes.wrapping_add(size), frees]);
        });
        let refused = REFUSE.try_with(|next| next.get() == size && next.replace(0) != 0);
        if size >= HUGE || refused == Ok(true) {
            return std::ptr::null_mut();
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let _ = HEAP.try_with(|heap| {
            let [requests, bytes, frees] = heap.get();
            heap.set([requests, bytes, frees + 1]);
        });
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static METER: Meter = Meter;

/// Run `work` and report the [requests, bytes, frees] of this thread.
fn measure<T>(work: impl FnOnce() -> T) -> (T, [usize; 3]) {
    let before = HEAP.get();
    let value = work();
    let after = HEAP.get();
    (value, [0, 1, 2].map(|i| after[i].wrapping_sub(before[i])))
}

/// Run `work`, which must leave this thread's heap alone.
fn quiet<T>(work: impl FnOnce() -> T) -> T {
    let (value, spent) = measure(work);
    assert_eq!(spent, [0; 3], "requests, bytes and frees");
    value
}

/// Compiles only if the two borrows have independent lifetimes.
fn lend<'k, 'w>(
    domain: Domain,
    keys: &'k mut [u8],
    workspace: &'w mut [u32],
) -> RegionalFixedSet<&'k mut [u8], &'w mut [u32]> {
    quiet(|| RegionalFixedSet::from_buffers(domain, keys, workspace)).expect("borrowed")
}

/// Run a block on owned storage, then on borrowed buffers whose stale key
/// bytes read as addresses and whose stale workspace describes no set.
macro_rules! both {
    ($domain:expr, $capacity:expr, |$set:ident, $storage:ident| $body:block) => {{
        let (domain, capacity): (Domain, usize) = ($domain, $capacity);
        {
            let $storage = "owned";
            let mut $set = RegionalFixedSet::new(domain, capacity).expect($storage);
            $body
        }
        let words = RegionalFixedSet::workspace_words(capacity).expect("words");
        let mut keys = vec![0x01; capacity * domain.byte_len()];
        let mut workspace = vec![[7, u32::MAX][capacity % 2]; words];
        let $storage = "borrowed";
        let mut $set = lend(domain, &mut keys, &mut workspace);
        $body
    }};
}

/// Compare the counters and both ordered exports with `$want`, which yields
/// the members in order. `$out` has room for them. The heap stays quiet.
macro_rules! audit {
    ($set:expr, $want:expr, $out:expr, $at:expr) => {{
        let (set, want, out, at) = (&$set, $want, &mut $out[..], $at);
        quiet(|| {
            let (n, stride) = (want.clone().count(), set.domain().byte_len());
            assert_eq!((set.len(), set.is_empty()), (n, n == 0), "{at:?}");
            // The iterator knows what remains wherever it stands.
            let mut keys = set.keys();
            for (i, key) in want.clone().enumerate() {
                let next = (keys.len(), keys.next());
                assert_eq!(next, (n - i, Some(key)), "{at:?} key {i}");
            }
            assert_eq!((keys.len(), keys.next()), (0, None), "{at:?} keys end");

            // One byte short writes nothing. An exact fit and a longer
            // output succeed and leave the tail alone.
            let bytes = n * stride;
            out.fill(0xA5);
            if bytes > 0 {
                let short = set.write_sorted(&mut out[..bytes - 1]);
                assert_eq!(short, Err(Error::OutputLimit), "{at:?}");
                let clean = out.iter().all(|&byte| byte == 0xA5);
                assert!(clean, "{at:?} wrote before refusing");
            }
            let room = if n % 2 == 0 { bytes } else { out.len() };
            let wrote = set.write_sorted(&mut out[..room]);
            assert_eq!(wrote, Ok(bytes), "{at:?} room {room}");
            let sorted = out[..bytes].chunks_exact(stride).eq(want.clone());
            assert!(sorted, "{at:?} sorted bytes");
            let tail = out[bytes..].iter().all(|&byte| byte == 0xA5);
            assert!(tail, "{at:?} wrote past the keys");
        })
    }};
}

/// SplitMix64.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let z = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// The positions below `n` in one of seven orders. Each makes consecutive
/// arrivals land at a different place among the keys already there.
fn arrange(order: usize, n: usize, rng: &mut Rng) -> Vec<usize> {
    let mut list: Vec<usize> = (0..n).collect();
    match order % 7 {
        // Each arrival is the largest, or the smallest.
        0 => {}
        1 => list.reverse(),
        // From both ends inward, or from the middle outward.
        2 | 3 => {
            for (i, at) in list.iter_mut().enumerate() {
                *at = if i % 2 == 0 { i / 2 } else { n - 1 - i / 2 };
            }
            if order % 7 == 3 {
                list.reverse();
            }
        }
        // Each lands just above the smallest, or just below the largest.
        4 => list[n.min(1)..].reverse(),
        5 => list.rotate_right(n.min(1)),
        _ => (1..n).rev().for_each(|i| list.swap(i, rng.below(i + 1))),
    }
    list
}

/// The keys of one replay with this file's own statement of the domain rules.
struct Case {
    domain: Domain,
    /// Every address a replay may use, in increasing order.
    keys: Vec<Vec<u8>>,
    /// Keys the domain refuses, each with its error.
    wrong: Vec<(Vec<u8>, Error)>,
    /// The fills take every address, or every second one.
    step: usize,
}

/// About `count` addresses of `stride` bytes. Most hold a rank in the bytes
/// at `hi` and `lo`, with `per` ranks to each value of the first, between
/// bytes they all share. The lowest key, the highest and a few that change
/// one shared byte leave those prefixes. A clipped domain ends at the largest
/// of them instead of holding the highest key.
fn skewed(stride: usize, (hi, lo, per): (usize, usize, usize), count: usize, clip: bool) -> Case {
    assert!(hi < lo && lo < stride && count / per < 256);
    let ranked = |rank: usize| {
        let mut key = vec![0x5A; stride];
        (key[hi], key[lo]) = ((rank / per) as u8, (rank % per) as u8);
        key
    };
    let (whole, ones) = (Domain::new(8 * stride).unwrap(), vec![0xFF; stride]);
    let mut keys: BTreeSet<Vec<u8>> = (1..count).map(ranked).collect();
    keys.insert(vec![0; stride]);
    for stray in 0..8 {
        let mut key = ranked(1 + count * stray / 8);
        key[(hi + 1 + 5 * stray) % stride] = [0x00, 0xFF, 0x59, 0x5B][stray % 4];
        keys.insert(key);
    }
    let mut wrong = vec![vec![], vec![0; stride + 1], ones[1..].to_vec()];
    let mut wrong: Vec<_> = wrong
        .drain(..)
        .map(|key| (key, Error::WrongLength))
        .collect();
    let domain = if clip {
        let end = keys.pop_last().unwrap();
        let length = Count::from_be_bytes(whole, &end).unwrap();
        wrong.extend([end, ones].map(|key| (key, Error::OutOfDomain)));
        Domain::with_len(8 * stride, length).unwrap()
    } else {
        keys.insert(ones);
        whole
    };
    let keys = keys.into_iter().collect();
    Case {
        domain,
        keys,
        wrong,
        step: 2,
    }
}

/// The highest `count` addresses of a domain that ends `count` above
/// `first` in its first key byte. A count of 2^width leaves it unclipped.
/// The rules are length, then padding, then the declared length.
fn dense(width: usize, first: u8, count: usize) -> Case {
    let (whole, stride) = (Domain::new(width).unwrap(), width.div_ceil(8));
    let top = 0xFF >> (8 * stride - width);
    let key = |index: usize| {
        let (mut key, low) = (vec![0; stride], stride.min(2));
        key[stride - low..].copy_from_slice(&(index as u16).to_be_bytes()[2 - low..]);
        key[0] |= first;
        key
    };
    let (full, ones) = (width < 32 && count == 1 << width, vec![0xFF; stride]);
    let mut wrong = vec![
        (vec![], Error::WrongLength),
        (vec![0; stride + 1], Error::WrongLength),
    ];
    if top != 0xFF {
        let mut above = vec![0; stride];
        above[0] = top + 1;
        wrong.extend([above, ones].map(|key| (key, Error::NonzeroPadding)));
    } else if !full {
        wrong.push((ones, Error::OutOfDomain));
    }
    let domain = if full {
        whole
    } else {
        wrong.extend([count, count + 1].map(|index| (key(index), Error::OutOfDomain)));
        let length = Count::from_be_bytes(whole, &key(count)).unwrap();
        Domain::with_len(width, length).unwrap()
    };
    Case {
        domain,
        keys: (0..count).map(key).collect(),
        wrong,
        step: 1,
    }
}

/// Fill in one order, put every key through the calls that cannot change
/// that fill, churn while one quarter of the keys fills and the rest drains,
/// empty the set in another order and fill it twice more. Every call is
/// compared with the model on a quiet heap. `seen` counts the calls refused
/// for capacity, the calls rejected for the key and the effective edits.
fn replay(
    label: &str,
    case: &Case,
    capacity: usize,
    order: usize,
    rng: &mut Rng,
    seen: &mut [usize; 3],
) {
    let (keys, wrong, stride) = (&case.keys, &case.wrong, case.domain.byte_len());
    let fill = arrange(order, keys.len().div_ceil(case.step), rng);
    let drain = arrange(order + 3, keys.len(), rng);
    let (every, refused) = (capacity / 6 + 1, seen[0]);
    let mut out = vec![0; capacity * stride + 5];
    both!(case.domain, capacity, |set, storage| {
        // Each member and where its bytes were when last compared, if known.
        let mut model: BTreeMap<usize, usize> = BTreeMap::new();
        let mut calls = 0;
        // Call 0 looks a key up, 1 inserts it, 2 removes it, 3 and 4 assign
        // it and 5 clears. A key index past the addresses names a wrong key.
        // Returns the number of members.
        let mut step = |op: usize, index: usize, full: bool| {
            let at = (label, storage, order, calls, op, index);
            calls += 1;
            let (key, valid) = match index.checked_sub(keys.len()) {
                None => (&keys[index], Ok(())),
                Some(index) => (&wrong[index].0, Err(wrong[index].1)),
            };
            let want = match (op, valid) {
                (5, _) => {
                    model.clear();
                    Ok(false)
                }
                (_, Err(error)) => Err(error),
                (0, _) => Ok(model.contains_key(&index)),
                (1 | 3, _) if model.contains_key(&index) => Ok(false),
                (1 | 3, _) if model.len() == capacity => Err(Error::Capacity),
                (1 | 3, _) => Ok(model.insert(index, 0).is_none()),
                _ => Ok(model.remove(&index).is_some()),
            };
            let got = quiet(|| match op {
                0 => set.contains_bytes(key),
                1 => set.insert(key),
                2 => set.remove(key),
                3 | 4 => set.assign(key, op == 3),
                _ => {
                    set.clear();
                    Ok(false)
                }
            });
            assert_eq!(got, want, "{at:?} {key:02x?}");
            match want {
                Err(Error::Capacity) => seen[0] += 1,
                Err(_) => seen[1] += 1,
                Ok(changed) => seen[2] += usize::from(changed && op != 0),
            }
            let member = valid.map(|()| model.contains_key(&index));
            let state = quiet(|| (set.contains_bytes(key), set.len(), set.capacity()));
            assert_eq!(state, (member, model.len(), capacity), "{at:?} after");
            if full {
                assert_eq!(set.domain(), case.domain, "{at:?}");
                audit!(
                    set,
                    model.keys().map(|&index| keys[index].as_slice()),
                    out,
                    at
                );
                // An edit never moves a key.
                for (key, place) in set.keys().zip(model.values_mut()) {
                    let now = key.as_ptr() as usize;
                    assert!(*place == 0 || *place == now, "{at:?} moved {key:02x?}");
                    *place = now;
                }
            }
            model.len()
        };

        for (i, &at) in fill.iter().enumerate() {
            step(1 + 2 * (i % 2), at * case.step, i % every == 0);
        }
        let mut len = step(0, 0, true);
        for index in 0..keys.len() + wrong.len() {
            for op in 0..5 {
                // A full set also refuses or ignores every insertion.
                let adds = len == capacity && op == 1 + 2 * (index % 2);
                if op == 0 || index >= keys.len() || adds {
                    step(op, index, false);
                }
            }
        }

        // Keep the set at its limit while the members move between quarters,
        // with one call in sixteen on any key, valid or not.
        let quarter = keys.len().div_ceil(4);
        let turns = if keys.is_empty() { 0 } else { 2 * capacity + 8 };
        for turn in 0..4 * turns {
            let hot = [2, 0, 3, 1][turn / turns] * quarter;
            let inside = (hot + rng.below(quarter)) % keys.len();
            let rest = (keys.len() - quarter).max(1);
            let outside = (hot + quarter + rng.below(rest)) % keys.len();
            let (draw, audit, pair) = (rng.below(16), turn % every == 0, 2 * (turn % 2));
            len = match draw {
                0 => step(rng.below(5), rng.below(keys.len() + wrong.len()), audit),
                _ if len == capacity || draw > 12 => step(2 + pair, outside, audit),
                1..4 => step(1 + pair, outside, audit),
                _ => step(1 + pair, inside, audit),
            };
        }

        // Every eighth edit of the drain and of the refill is followed by a
        // call on a wrong key, each call and key in turn.
        let refuse = |step: &mut dyn FnMut(usize, usize, bool) -> usize, i: usize| {
            if i.is_multiple_of(8) {
                step(i / 8 % 5, keys.len() + i / 8 % wrong.len(), false);
            }
        };
        for (i, &index) in drain.iter().enumerate() {
            step(2 + 2 * (i % 2), index, i % every == 0);
            refuse(&mut step, i);
        }
        step(0, 0, true);
        for (i, &at) in fill.iter().rev().enumerate() {
            step(1, at * case.step, i + 1 == fill.len() || i % every == 0);
            refuse(&mut step, i + 4);
        }
        step(5, 0, true);
        for &at in &fill[..fill.len() / 2] {
            step(3, at * case.step, false);
        }
        step(0, 0, true);
    });
    assert!(
        fill.len() <= capacity || seen[0] > refused,
        "{label} never reached the limit"
    );
}

/// Sizes on both sides of every multiple of 64 and of the points where the
/// documented blocks, of 160 to 256 slot numbers, may grow in number. Two or
/// three runs each, which between them meet every combination of key layout,
/// arrival order and clipping.
#[test]
fn skewed_fills_and_churn_use_the_whole_capacity_at_every_size() {
    // Key bytes, then where a rank sits and how many ranks share its first
    // byte. Short keys, both integer widths, each copy width, a rank that
    // straddles the first four or eight bytes and ranks far past them.
    const LAYOUTS: [(usize, (usize, usize, usize)); 17] = [
        (2, (0, 1, 256)),
        (3, (0, 2, 16)),
        (4, (2, 3, 256)),
        (4, (0, 3, 16)),
        (5, (0, 4, 16)),
        (8, (6, 7, 256)),
        (8, (0, 7, 16)),
        (9, (7, 8, 16)),
        (12, (3, 11, 16)),
        (16, (8, 15, 16)),
        (16, (14, 15, 256)),
        (32, (27, 28, 16)),
        (33, (0, 32, 16)),
        (64, (30, 40, 16)),
        (128, (126, 127, 256)),
        (128, (5, 125, 16)),
        (128, (0, 1, 256)),
    ];
    let (mut rng, mut seen) = (Rng(0x4D32_3400), [0usize; 3]);
    let marks = (64..=1216)
        .step_by(64)
        .chain([160, 480, 673, 993, 1313, 2040]);
    let marks = marks.flat_map(|size| size - 1..=size + 1);
    let sizes: BTreeSet<usize> = (0..=40).chain(marks).collect();
    let mut pick = 0;
    for &capacity in &sizes {
        for _ in 0..if capacity < 322 { 3 } else { 2 } {
            let (stride, rank) = LAYOUTS[pick % LAYOUTS.len()];
            let case = skewed(stride, rank, 2 * capacity + 2, pick % 2 == 1);
            let label = format!("capacity {capacity} stride {stride} rank {rank:?}");
            replay(&label, &case, capacity, pick, &mut rng, &mut seen);
            pick += 1;
        }
    }
    // The generator must keep exercising what this test claims to cover.
    assert!(
        pick >= 2 * 7 * LAYOUTS.len()
            && seen[0] > 100_000
            && seen[1] > 20_000
            && seen[2] > 1_000_000,
        "{pick} {seen:?}"
    );
}

/// Every address of small, clipped and padded domains, below, at and above
/// the capacity, including a capacity above the domain length.
#[test]
fn clipped_and_padded_domains_fill_to_their_last_address() {
    let cases = [
        (8, 0, 0),         // no address
        (16, 0, 1),        // one address
        (7, 0, 128),       // every one-byte key that has padding
        (8, 0, 200),       // a clip in one byte
        (8, 0, 256),       // every one-byte key
        (9, 0, 300),       // padding and a clip in the same first byte
        (10, 0, 1024),     // every padded two-byte key
        (32, 0, 700),      // a four-byte stride
        (33, 0x01, 400),   // from 2^32, behind seven padding bits
        (64, 0x80, 513),   // from 2^63
        (72, 0x40, 600),   // nine bytes
        (1021, 0x10, 300), // 128 bytes with padding
        (1024, 0x80, 257), // from 2^1023
    ];
    let (mut rng, mut seen) = (Rng(0x4D32_3401), [0usize; 3]);
    for (number, (width, first, count)) in cases.into_iter().enumerate() {
        let case = dense(width, first, count);
        for capacity in BTreeSet::from([0, 1, count / 2, count, count + 7]) {
            let label = format!("width {width} from {first:#04x} count {count} in {capacity}");
            replay(
                &label,
                &case,
                capacity,
                number + capacity,
                &mut rng,
                &mut seen,
            );
        }
    }
    assert!(
        seen[0] > 10_000 && seen[1] > 5_000 && seen[2] > 50_000,
        "{seen:?}"
    );
}

/// A cluster shares all but its last two bytes. At each size a key that
/// leaves that prefix at some byte arrives below or above the cluster, into
/// the last free slot or into a full set, on the side that was growing.
#[test]
fn a_key_outside_the_shared_prefix_arrives_at_every_fill() {
    for stride in [5, 16, 128] {
        let domain = Domain::new(8 * stride).unwrap();
        let member = |i: u16| {
            let mut key = vec![0x5A; stride];
            key[stride - 2..].copy_from_slice(&i.to_be_bytes());
            key
        };
        let cluster: Vec<Vec<u8>> = (0..530).map(member).collect();
        let mut out = vec![0; (cluster.len() + 1) * stride + 5];
        for n in 1..=cluster.len() {
            for up in [false, true] {
                let mut stray = cluster[0].clone();
                stray[n % (stride - 2)] = if up { 0x5B } else { 0x59 };
                let fits = (n + usize::from(up)) % 2 == 0;
                both!(domain, n + usize::from(fits), |set, storage| {
                    let at = (stride, n, up, storage);
                    quiet(|| {
                        for i in 0..n {
                            let key = &cluster[if up { i } else { n - 1 - i }];
                            assert_eq!(set.insert(key), Ok(true), "{at:?} member {i}");
                        }
                        let absent = (set.contains_bytes(&stray), set.remove(&stray));
                        assert_eq!(absent, (Ok(false), Ok(false)), "{at:?}");
                        let arrival = if fits { Ok(true) } else { Err(Error::Capacity) };
                        assert_eq!(set.insert(&stray), arrival, "{at:?}");
                    });
                    let mut want: Vec<&[u8]> = cluster[..n].iter().map(Vec::as_slice).collect();
                    if fits {
                        want.insert(if up { n } else { 0 }, &stray);
                    }
                    audit!(set, want.iter().copied(), out, at);
                    // Lookups that part from one member at each byte.
                    for byte in 0..stride {
                        let mut near = cluster[n / 2].clone();
                        near[byte] ^= 1;
                        let member = want.binary_search(&near.as_slice()).is_ok();
                        assert_eq!(set.contains_bytes(&near), Ok(member), "{at:?} byte {byte}");
                    }
                    if fits {
                        assert_eq!(set.remove(&stray), Ok(true), "{at:?}");
                        audit!(set, cluster[..n].iter().map(Vec::as_slice), out, at);
                    }
                });
            }
        }
    }
}

/// Every sequence of five calls over three keys of one, two and sixteen
/// bytes. Each sequence starts with a clear, so it meets the slots in
/// whatever arrangement the last one left.
#[test]
fn every_short_sequence_on_tiny_universes_matches_a_bitmask() -> Result<(), Error> {
    let cases: [(Domain, [&[u8]; 3]); 3] = [
        (Domain::new(8)?, [&[0x00], &[0x7F], &[0xFF]]),
        // The last address of a clipped domain, across a byte boundary.
        (Domain::with_len(16, 257u64)?, [&[0, 0], &[0, 255], &[1, 0]]),
        // Apart at the first byte and at the last.
        (
            Domain::new(128)?,
            [&[0x3F; 16], &[0x40; 16], b"@@@@@@@@@@@@@@@A"],
        ),
    ];
    for (domain, keys) in cases {
        let ops = 2 * keys.len() + 1;
        let members = |mask: u8| (0..keys.len()).filter(move |i| mask >> i & 1 != 0);
        let mut out = [0; 3 * 16 + 5];
        for capacity in 1..=keys.len() {
            both!(domain, capacity, |set, storage| {
                for sequence in 0..ops.pow(5) {
                    set.clear();
                    let (mut code, mut mask) = (sequence, 0u8);
                    quiet(|| {
                        for _ in 0..5 {
                            let (op, at) = (code % ops, (storage, capacity, sequence, code));
                            code /= ops;
                            if op == ops - 1 {
                                set.clear();
                                mask = 0;
                            } else {
                                let (key, add, bit) = (keys[op / 2], op % 2 == 0, 1u8 << (op / 2));
                                let full = mask.count_ones() as usize == capacity;
                                let want = match (add, mask & bit != 0) {
                                    (true, false) if full => Err(Error::Capacity),
                                    (add, member) => Ok(add != member),
                                };
                                mask ^= if want == Ok(true) { bit } else { 0 };
                                let got = match (code % 2, add) {
                                    (0, _) => set.assign(key, add),
                                    (_, true) => set.insert(key),
                                    (_, false) => set.remove(key),
                                };
                                assert_eq!(got, want, "{at:?} key {key:?}");
                            }
                            assert_eq!(set.len(), mask.count_ones() as usize, "{at:?}");
                            assert!(set.keys().eq(members(mask).map(|i| keys[i])), "{at:?}");
                            for (i, key) in keys.iter().enumerate() {
                                let member = Ok(mask >> i & 1 != 0);
                                assert_eq!(set.contains_bytes(key), member, "{at:?} key {key:?}");
                            }
                        }
                    });
                    let at = (storage, capacity, sequence);
                    audit!(set, members(mask).map(|i| keys[i]), out, at);
                }
            });
        }
    }
    Ok(())
}

/// A freed slot holds the link to the next one in its own key bytes. Keys of
/// one, two and three bytes free and reuse every slot number they can reach.
#[test]
fn the_shortest_keys_reuse_every_slot() {
    let mut rng = Rng(0x4D32_3402);
    for (width, count, spread) in [(8, 256, 1), (16, 65_536, 1), (24, 70_000, 239)] {
        let (domain, stride) = (Domain::new(width).unwrap(), width / 8);
        let slot = |i: usize| (i as u32 * spread).to_be_bytes();
        let table: Vec<[u8; 4]> = (0..count).map(slot).collect();
        let key = |i: usize| &table[i][4 - stride..];
        let mut out = vec![0; count * stride + 5];
        both!(domain, count + 3, |set, storage| {
            // Fill, empty and fill again in unrelated orders, then replace
            // every second key.
            for (round, expect) in [true, false, true, false, true].into_iter().enumerate() {
                let order = arrange(6, count, &mut rng);
                let touched = order.iter().filter(|&&i| round < 3 || i % 2 == 1);
                quiet(|| {
                    for &i in touched {
                        let changed = set.assign(key(i), expect);
                        assert_eq!(changed, Ok(true), "{storage} width {width} round {round}");
                    }
                });
            }
            audit!(set, (0..count).map(key), out, (storage, width));
            let more = set.insert(key(0)).and(set.remove(&vec![0; stride + 1]));
            assert_eq!(more, Err(Error::WrongLength), "{storage} width {width}");
        });
    }
}

#[test]
fn construction_takes_exactly_the_storage_it_names() -> Result<(), Error> {
    let domain = Domain::new(17)?; // three-byte keys
    let words = |capacity| quiet(|| RegionalFixedSet::workspace_words(capacity));
    // Borrowed buffers hold whole keys and exactly the words named for them.
    for bytes in (0..=13).chain([3 * 255, 3 * 256, 3 * 257, 3 * 513 + 1]) {
        let fit = words(bytes / 3)?;
        for entries in [
            0,
            fit.saturating_sub(1),
            fit,
            fit + 1,
            words(bytes / 3 + 1)?,
        ] {
            let (mut keys, mut workspace) = (vec![0xEE; bytes], vec![0x0909_0909u32; entries]);
            let made = quiet(|| {
                RegionalFixedSet::from_buffers(domain, &mut keys, &mut workspace)
                    .map(|set| (set.capacity(), set.len(), set.keys().len()))
            });
            let fits = bytes % 3 == 0 && entries == fit;
            let want = if fits {
                Ok((bytes / 3, 0, 0))
            } else {
                Err(Error::WrongLength)
            };
            assert_eq!(made, want, "{bytes} key bytes, {entries} words");
            let kept = keys.iter().all(|&byte| byte == 0xEE);
            let kept = kept && workspace.iter().all(|&word| word == 0x0909_0909);
            assert!(fits || kept, "{bytes} key bytes, {entries} words: wrote");
        }
    }
    // The documented sizes: 4 * C + 12 bytes through 256 keys, then below 8.1 * C.
    assert_eq!(words(0), Ok(0));
    for capacity in 1..=5_000 {
        let size = 4 * words(capacity)?;
        let within = if capacity <= 256 {
            size == 4 * capacity + 12
        } else {
            10 * size < 81 * capacity
        };
        assert!(within, "capacity {capacity} takes {size} bytes");
    }
    // What an earlier set left in both buffers is ignored like any content.
    let (mut keys, mut workspace) = (vec![0; 3 * 300], vec![0; words(300)?]);
    for round in 0..4u8 {
        let mut set = lend(domain, &mut keys, &mut workspace);
        let old = [0, 1].map(|first| set.contains_bytes(&[first, 1, 37]));
        assert_eq!((set.len(), set.keys().len(), old), (0, 0, [Ok(false); 2]));
        let key = |i: u16| {
            let [hi, lo] = (i * 7 % 300).to_be_bytes();
            [round % 2, hi, lo]
        };
        for i in 0..300 {
            assert_eq!(set.insert(&key(i)), Ok(true), "round {round} key {i}");
        }
        assert_eq!(set.insert(&[1, 0xFF, 0xFF]), Err(Error::Capacity));
        for i in 0..40 * u16::from(round) {
            assert_eq!(set.remove(&key(i)), Ok(true), "round {round} key {i}");
        }
        assert_eq!(set.contains_bytes(&[round % 2, 1, 37]), Ok(true));
    }
    // Owned storage is one block of keys and one of workspace words.
    for capacity in [0, 1, 24, 257, 700] {
        let size = 3 * capacity + 4 * words(capacity)?;
        let (made, spent) = measure(|| RegionalFixedSet::new(domain, capacity));
        let set = made?;
        let blocks = 2 * usize::from(capacity != 0);
        assert_eq!(spent, [blocks, size, 0], "capacity {capacity}");
        assert_eq!(
            (set.capacity(), set.len(), set.domain()),
            (capacity, 0, domain)
        );
        assert_eq!(
            measure(move || drop(set)).1,
            [0, 0, blocks],
            "capacity {capacity}"
        );
    }
    // Refusing either block reports capacity and releases the other.
    for size in [3 * 24, 4 * words(24)?] {
        REFUSE.set(size);
        let (made, spent) = measure(|| RegionalFixedSet::new(domain, 24).map(|_| ()));
        assert_eq!(
            (made, REFUSE.replace(0)),
            (Err(Error::Capacity), 0),
            "block of {size}"
        );
        assert_eq!(
            spent[0],
            spent[2] + 1,
            "refusing {size} bytes leaked the other block"
        );
    }
    // A byte count that overflows is refused before any request.
    for capacity in [usize::MAX, usize::MAX / 3 + 1, usize::MAX / 4 + 1] {
        let made = quiet(|| RegionalFixedSet::new(domain, capacity).map(|_| ()));
        assert_eq!(made, Err(Error::Capacity), "capacity {capacity}");
    }
    // Slot numbers are 32-bit. The largest capacity has a workspace size and
    // reaches the allocator, which the meter refuses. One more has no size
    // and is refused before any request.
    #[cfg(target_pointer_width = "64")]
    {
        let (bytes, most) = (Domain::new(8)?, u32::MAX as usize);
        assert!(words(most)? > most);
        let (made, spent) = measure(|| RegionalFixedSet::new(bytes, most).map(|_| ()));
        assert_eq!(made, Err(Error::Capacity));
        assert_ne!(
            spent[0], 0,
            "a capacity of u32::MAX was refused without a request"
        );
        assert_eq!(words(most + 1), Err(Error::Capacity));
        let made = quiet(|| RegionalFixedSet::new(bytes, most + 1).map(|_| ()));
        assert_eq!(made, Err(Error::Capacity));
    }
    Ok(())
}
