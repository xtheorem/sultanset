//! M23 independent qualification of [`IndexedFixedSet`], written from its
//! public contract.
//!
//! Address universe: unsigned big-endian keys of [`Domain::byte_len`] bytes
//! in [0, length). A key is a member from an effective insert until an
//! effective remove or a clear. The models are a `BTreeSet` of key bytes and
//! a bitmask, each with a member limit. This file validates keys by its own
//! rule and compares every point call and both ordered exports.
//!
//! Heap counts are the requests and frees that the calling thread makes to
//! the Rust global allocator of this test binary. A realloc counts as one of
//! each. They exclude other threads, the stack and the operating system.
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::BTreeSet;
use sultanset::{Count, Domain, Error, IndexedFixedSet};

thread_local! {
    /// Requests, requested bytes and frees. Const cells never allocate.
    static HEAP: Cell<[usize; 3]> = const { Cell::new([0; 3]) };
    /// Refuse this thread's next request of exactly this many bytes.
    static REFUSE: Cell<usize> = const { Cell::new(0) };
}

/// Requests this large are refused without asking the system.
const HUGE: usize = 1 << 31;
const QUIET: [usize; 3] = [0; 3];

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
    assert_eq!(spent, QUIET, "requests, bytes and frees");
    value
}

/// Compiles only if the two borrows have independent lifetimes.
fn lend<'k, 'o>(
    domain: Domain,
    slots: &'k mut [u8],
    order: &'o mut [u32],
) -> IndexedFixedSet<&'k mut [u8], &'o mut [u32]> {
    quiet(|| IndexedFixedSet::from_buffers(domain, slots, order)).expect("borrowed")
}

/// Run a block on owned storage, then on borrowed buffers whose stale key
/// bytes read as addresses and whose stale order is not a permutation.
macro_rules! both {
    ($domain:expr, $capacity:expr, |$set:ident, $storage:ident| $body:block) => {{
        let (domain, capacity): (Domain, usize) = ($domain, $capacity);
        {
            let $storage = "owned";
            let mut $set = IndexedFixedSet::new(domain, capacity).expect($storage);
            $body
        }
        let mut slots = vec![0x01; capacity * domain.byte_len()];
        let mut order = vec![7u32; capacity];
        let $storage = "borrowed";
        let mut $set = lend(domain, &mut slots, &mut order);
        $body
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

/// A domain together with this file's own statement of its rules.
struct Shape {
    domain: Domain,
    stride: usize,
    /// Live bits of the first key byte.
    top: u8,
    /// Exclusive upper endpoint in `stride` bytes. None for the full width.
    end: Option<Vec<u8>>,
}

impl Shape {
    /// A clip of `(first, low)` ends at `low` with `first` set in byte zero.
    fn new(width: usize, clip: Option<(u8, u128)>) -> Self {
        let (whole, stride) = (Domain::new(width).unwrap(), width.div_ceil(8));
        let end = clip.map(|(first, low)| {
            let (mut end, n) = (vec![0; stride], stride.min(16));
            end[stride - n..].copy_from_slice(&low.to_be_bytes()[16 - n..]);
            end[0] |= first;
            end
        });
        let length = end
            .as_ref()
            .map(|end| Count::from_be_bytes(whole, end).unwrap());
        let domain = length.map_or(whole, |length| Domain::with_len(width, length).unwrap());
        let top = 0xFF >> (8 * stride - width);
        Self {
            domain,
            stride,
            top,
            end,
        }
    }

    /// Length, then padding, then the declared length.
    fn classify(&self, key: &[u8]) -> Result<(), Error> {
        match &self.end {
            _ if key.len() != self.stride => Err(Error::WrongLength),
            _ if key[0] & !self.top != 0 => Err(Error::NonzeroPadding),
            Some(end) if key >= end.as_slice() => Err(Error::OutOfDomain),
            _ => Ok(()),
        }
    }

    /// Up to `want` distinct addresses, then keys that break each rule this
    /// shape has. The addresses are the lowest, the highest, keys that differ
    /// only in their first byte and uniform draws. Returns their number.
    fn keys(&self, rng: &mut Rng, want: usize) -> (Vec<Vec<u8>>, usize) {
        let first = |byte: u8, rest: u8| {
            let mut key = vec![rest; self.stride];
            key[0] = byte;
            key
        };
        let ones = first(self.top, 0xFF);
        let mut high = self.end.clone().unwrap_or_else(|| ones.clone());
        let mut keys = vec![ones.clone()];
        for i in 0..want {
            // Step down from the endpoint, borrowing across bytes.
            let _ = high.iter_mut().rev().try_for_each(|byte| {
                *byte = byte.wrapping_sub(1);
                (*byte == 0xFF).then_some(())
            });
            let mut low = vec![0; self.stride];
            low[self.stride - 1] = i as u8;
            let mut draw: Vec<u8> = (0..self.stride).map(|_| rng.next() as u8).collect();
            draw[0] &= self.top;
            keys.extend([low, high.clone(), first(i as u8 & self.top, 0x5A), draw]);
        }
        let mut seen = BTreeSet::new();
        keys.retain(|key| self.classify(key).is_ok() && seen.insert(key.clone()));
        keys.truncate(want);
        let valid = keys.len();
        let mut wrong = vec![vec![], vec![0; self.stride + 1], ones];
        wrong.extend(self.end.clone());
        wrong.extend([self.top.wrapping_add(1), 0x80, 0xFF].map(|byte| first(byte, 0)));
        keys.extend(wrong.into_iter().filter(|key| self.classify(key).is_err()));
        (keys, valid)
    }
}

fn shapes() -> Vec<Shape> {
    // Every stride with its own search or copy path, and their neighbours.
    let full = [1, 7, 8, 9, 16, 32, 33, 64, 65, 128, 250, 505, 512, 1024];
    let clipped = [
        (8, 0, 0),       // no address
        (16, 0, 1),      // one address
        (9, 0, 256),     // the endpoint sits on a byte boundary
        (9, 0, 300),     // padding and a clip in the same first byte
        (32, 0, 1000),   // a four-byte stride
        (64, 0x80, 1),   // 2^63 + 1
        (65, 1, 0),      // 2^64
        (1024, 0, 3),    // three addresses in 128-byte keys
        (1024, 0x80, 0), // 2^1023
    ];
    let full = full.into_iter().map(|width| Shape::new(width, None));
    let clipped = clipped.map(|(width, first, low)| Shape::new(width, Some((first, low))));
    full.chain(clipped).collect()
}

/// Phases that mostly fill and mostly drain, with lookups, clears while
/// draining and one call in ten on an invalid key. The heap is quiet in every
/// set call, including the refused ones, and in both ordered exports.
#[test]
fn churn_on_full_and_clipped_domains_matches_a_model_on_a_quiet_heap() {
    let mut rng = Rng(0x4D32_3300);
    // Calls refused for capacity, calls rejected for the key, effective edits.
    let mut seen = [0usize; 3];
    for (number, shape) in shapes().iter().enumerate() {
        // Slot numbers pass one byte where the keys are short enough to afford it.
        let capacities = [0, 1, 2, 3, 9, 40, 300].into_iter();
        for capacity in capacities.filter(|&capacity| capacity < 300 || shape.stride <= 4) {
            let label = format!("shape {number} end {:02x?} capacity {capacity}", shape.end);
            let (keys, valid) = shape.keys(&mut rng, capacity + capacity / 4 + 3);
            for key in &keys {
                // The library's own validator agrees with this file's rule.
                let checked = shape.domain.address(key).map(|_| ());
                assert_eq!(checked, shape.classify(key), "{label} {key:02x?}");
            }
            let refused = seen[0];
            let (phase, stride) = (4 * capacity + 40, shape.stride);
            let mut out = vec![0; capacity * stride + 5];
            both!(shape.domain, capacity, |set, storage| {
                let mut model: BTreeSet<&[u8]> = BTreeSet::new();
                for index in 0..4 * phase {
                    let key = match valid {
                        0 => rng.below(keys.len()),
                        _ if rng.below(10) == 0 => valid + rng.below(keys.len() - valid),
                        _ => rng.below(valid),
                    };
                    let key = keys[key].as_slice();
                    let filling = index / phase % 2 == 0;
                    let grow = rng.below(10) < if filling { 9 } else { 2 };
                    let op = rng.below(150).max(usize::from(filling));
                    let checked = shape.classify(key);
                    let at = (storage, index, op, grow);
                    let want = match (op, checked) {
                        (0, _) => {
                            model.clear();
                            Ok(false)
                        }
                        (_, Err(error)) => Err(error),
                        (1..30, _) => Ok(model.contains(key)),
                        _ if !grow => Ok(model.remove(key)),
                        _ if model.contains(key) => Ok(false),
                        _ if model.len() == capacity => Err(Error::Capacity),
                        _ => Ok(model.insert(key)),
                    };
                    let got = quiet(|| match op {
                        0 => {
                            set.clear();
                            Ok(false)
                        }
                        1..30 => set.contains_bytes(key),
                        30..90 => set.assign(key, grow),
                        _ if grow => set.insert(key),
                        _ => set.remove(key),
                    });
                    assert_eq!(got, want, "{label} {at:?} {key:02x?}");
                    match want {
                        Err(Error::Capacity) => seen[0] += 1,
                        Err(_) => seen[1] += 1,
                        Ok(changed) => seen[2] += usize::from(changed),
                    }
                    quiet(|| {
                        let member = checked.map(|()| model.contains(key));
                        assert_eq!(set.contains_bytes(key), member, "{label} {at:?} after");
                        let state = (set.len(), set.is_empty(), set.capacity(), set.domain());
                        let expect = (model.len(), model.is_empty(), capacity, shape.domain);
                        assert_eq!(state, expect, "{label} {at:?}");
                        assert_eq!(set.keys().len(), model.len(), "{label} {at:?} keys len");
                        assert!(set.keys().eq(model.iter().copied()), "{label} {at:?} keys");

                        // One byte short writes nothing. An exact fit and a
                        // longer output succeed and leave the tail alone.
                        let bytes = model.len() * stride;
                        out.fill(0xA5);
                        if bytes > 0 {
                            let short = set.write_sorted(&mut out[..bytes - 1]);
                            assert_eq!(short, Err(Error::OutputLimit), "{label} {at:?}");
                            let clean = out.iter().all(|&byte| byte == 0xA5);
                            assert!(clean, "{label} {at:?} wrote before refusing");
                        }
                        let room = if index % 2 == 0 { bytes } else { out.len() };
                        let wrote = set.write_sorted(&mut out[..room]);
                        assert_eq!(wrote, Ok(bytes), "{label} {at:?} room {room}");
                        let sorted = out[..bytes].chunks_exact(stride).eq(model.iter().copied());
                        assert!(sorted, "{label} {at:?} sorted bytes");
                        let tail = out[bytes..].iter().all(|&byte| byte == 0xA5);
                        assert!(tail, "{label} {at:?} wrote past the keys");
                    });
                }
            });
            assert!(
                valid <= capacity || seen[0] > refused,
                "{label} never reached the limit"
            );
        }
    }
    // The generator must keep exercising what this test claims to cover.
    assert!(
        seen[0] > 2_000 && seen[1] > 6_000 && seen[2] > 20_000,
        "{seen:?}"
    );
}

/// Every sequence of five calls over a few keys. Each sequence starts with a
/// clear, so it meets the slots in whatever arrangement the last one left.
#[test]
fn every_short_sequence_on_tiny_universes_matches_a_bitmask() -> Result<(), Error> {
    let cases: [(Domain, &[&[u8]]); 2] = [
        (Domain::new(2)?, &[&[0], &[1], &[2], &[3]]),
        // The last address of a clipped domain, across a byte boundary.
        (
            Domain::with_len(16, 257u64)?,
            &[&[0, 0], &[0, 255], &[1, 0]],
        ),
    ];
    for (domain, keys) in cases {
        let (ops, stride) = (2 * keys.len() + 1, domain.byte_len());
        let members = |mask: u8| (0..keys.len()).filter(move |i| mask >> i & 1 != 0);
        for capacity in 0..=keys.len() {
            both!(domain, capacity, |set, storage| {
                for sequence in 0..ops.pow(5) {
                    set.clear();
                    let (mut code, mut mask) = (sequence, 0u8);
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
                    let mut out = [0xA5; 9];
                    let n = set.write_sorted(&mut out)?;
                    let sorted = out[..n].chunks_exact(stride).eq(set.keys());
                    let tail = out[n..].iter().all(|&byte| byte == 0xA5);
                    assert!(
                        sorted && tail,
                        "{storage} {capacity} {sequence} wrote {out:?}"
                    );
                }
            });
        }
    }
    Ok(())
}

#[test]
fn construction_takes_exactly_the_storage_it_names() -> Result<(), Error> {
    let domain = Domain::new(17)?; // three-byte keys
    // Borrowed buffers hold whole keys and one order entry per key slot.
    for bytes in 0..=13 {
        for entries in 0..=5 {
            let (mut slots, mut order) = (vec![0xEE; bytes], vec![9u32; entries]);
            let made = quiet(|| {
                IndexedFixedSet::from_buffers(domain, &mut slots, &mut order)
                    .map(|set| (set.capacity(), set.len(), set.keys().len()))
            });
            let fits = bytes == 3 * entries;
            let want = if fits {
                Ok((entries, 0, 0))
            } else {
                Err(Error::WrongLength)
            };
            assert_eq!(made, want, "{bytes} key bytes, {entries} order entries");
        }
    }
    // Owned storage is one block of keys and one of slot numbers.
    for capacity in [0, 1, 24] {
        let (made, spent) = measure(|| IndexedFixedSet::new(domain, capacity));
        let set = made?;
        let blocks = 2 * usize::from(capacity != 0);
        assert_eq!(
            spent,
            [blocks, (3 + 4) * capacity, 0],
            "capacity {capacity}"
        );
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
    for size in [3 * 24, 4 * 24] {
        REFUSE.set(size);
        let (made, spent) = measure(|| IndexedFixedSet::new(domain, 24).map(|_| ()));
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
        let made = quiet(|| IndexedFixedSet::new(domain, capacity).map(|_| ()));
        assert_eq!(made, Err(Error::Capacity), "capacity {capacity}");
    }
    // Slot numbers are 32-bit. The largest capacity reaches the allocator,
    // which the meter refuses, and one more is refused before any request.
    #[cfg(target_pointer_width = "64")]
    {
        let (bytes, most) = (Domain::new(8)?, u32::MAX as usize);
        let (made, spent) = measure(|| IndexedFixedSet::new(bytes, most).map(|_| ()));
        assert_eq!(made, Err(Error::Capacity));
        assert_ne!(
            spent[0], 0,
            "a capacity of u32::MAX was refused without a request"
        );
        let made = quiet(|| IndexedFixedSet::new(bytes, most + 1).map(|_| ()));
        assert_eq!(made, Err(Error::Capacity));
    }
    Ok(())
}
