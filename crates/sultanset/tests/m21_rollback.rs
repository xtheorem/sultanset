//! Inject one recoverable allocation refusal in this test binary only.
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use sultanset::{Domain, Error, MutableSet};

struct RefuseOnce;
thread_local! {
    // A const, non-dropping Cell avoids allocating inside the allocator.
    static REFUSE: Cell<usize> = const { Cell::new(0) };
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: a refused allocation returns null. All others and all frees
// use System with the original layout and pointer.
unsafe impl GlobalAlloc for RefuseOnce {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCS.try_with(|n| n.set(n.get().wrapping_add(1)));
        if REFUSE
            .try_with(|slot| {
                if slot.get() == layout.size() {
                    slot.set(0);
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false)
        {
            return std::ptr::null_mut();
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: RefuseOnce = RefuseOnce;

#[test]
fn default_executor_needs_no_index_slots_or_reuse_counters() {
    use sultanset::{
        AdaptiveSet,
        execution::{BatchExecutor, BatchOptions, batch_intersection_counts},
    };
    let data = AdaptiveSet::from_u64(Domain::new(32).unwrap(), [7, 8]).unwrap();
    let sets = vec![data; 4096];
    let opts = BatchOptions::new();
    ALLOCS.set(0);
    let exec = BatchExecutor::new(sets, opts).unwrap();
    assert_eq!(ALLOCS.get(), 0);
    let run = |sets: &[AdaptiveSet]| {
        ALLOCS.set(0);
        let output = batch_intersection_counts(sets, &[(0, 1)], opts).unwrap();
        let allocs = ALLOCS.get();
        assert_eq!(output.counts, [2.into()]);
        allocs
    };
    assert_eq!(run(&exec.sets()[..2]), run(exec.sets()));
}

#[test]
fn optional_trimming_preserves_edits_on_allocation_refusal() -> Result<(), Error> {
    let mut set = MutableSet::new(Domain::new(32)?).with_auto_compaction(1024);
    for i in 0..1024u32 {
        set.insert(&i.to_be_bytes())?;
    }
    let before = set.stats();
    for i in (257..1024u32).rev() {
        set.remove(&i.to_be_bytes())?;
    }
    REFUSE.set(1024);
    let result = set.remove(&256u32.to_be_bytes());
    assert_eq!(REFUSE.replace(0), 0);
    assert!(result?);
    assert_eq!(set.stats(), before);
    assert!(!set.contains_bytes(&256u32.to_be_bytes())?);
    assert!(set.remove(&255u32.to_be_bytes())?);
    assert_eq!(set.stats().compactions, 1);
    assert_eq!(set.stats().compaction_bytes, 1020);
    assert_eq!(set.len(), 255);
    Ok(())
}

#[test]
fn nonempty_sparse_region_reuses_capacity_until_explicit_compaction() -> Result<(), Error> {
    let mut set = MutableSet::new(Domain::new(32)?);
    for i in 0..1024u32 {
        set.insert(&i.to_be_bytes())?;
    }
    let before = set.stats();
    ALLOCS.set(0);
    for i in (1..1024u32).rev() {
        set.remove(&i.to_be_bytes())?;
    }
    for i in 1..1024u32 {
        set.insert(&i.to_be_bytes())?;
    }
    for i in (256..1024u32).rev() {
        set.remove(&i.to_be_bytes())?;
    }
    assert_eq!(ALLOCS.get(), 0);
    assert_eq!(set.stats(), before);
    assert_eq!(set.compact(511)?, 0);
    REFUSE.set(512);
    let result = set.compact(512);
    assert_eq!(REFUSE.replace(0), 0);
    assert_eq!(result, Err(Error::Capacity));
    assert_eq!(set.stats(), before);
    let released = set.compact(512)?;
    assert!(released >= 1536);
    assert_eq!(before.retained_bytes - set.stats().retained_bytes, released);
    assert_eq!(set.compact(512)?, 0);
    for i in 0..1024u32 {
        assert_eq!(set.contains_bytes(&i.to_be_bytes())?, i < 256);
    }
    Ok(())
}

#[test]
fn later_region_failure_undoes_only_new_members() -> Result<(), Error> {
    let mut set = MutableSet::new(Domain::new(1024)?);
    let original = [0; 128];
    set.insert(&original)?;
    let mut second = original;
    second[127] = 7;
    let mut distant = original;
    distant[0] = 128;
    let batch = [original, second, second, distant].concat();
    // Fail the last key's 126-byte prefix, after the first insertion.
    REFUSE.set(126);
    let result = set.assign_batch(&batch, true);
    assert_eq!(REFUSE.replace(0), 0);
    assert_eq!(result, Err(Error::Capacity));
    assert_eq!(set.len(), 1);
    assert!(set.contains_bytes(&original)?);
    assert!(!set.contains_bytes(&second)? && !set.contains_bytes(&distant)?);
    assert_eq!(set.stats().regions, 1);
    assert_eq!(set.assign_batch(&batch, true)?, 2);
    Ok(())
}

#[test]
fn conversion_refusal_preserves_edit_and_allows_retry() -> Result<(), Error> {
    let mut set = MutableSet::new(Domain::new(32)?).with_auto(8192);
    for k in 0..5119u32 {
        set.insert(&k.to_be_bytes())?;
    }
    let key = 5119u32.to_be_bytes();
    REFUSE.set(8192);
    let inserted = set.insert(&key);
    assert_eq!(REFUSE.replace(0), 0);
    assert!(inserted?);
    assert_eq!(set.stats().conversions, 0);
    REFUSE.set(8192);
    let converted = set.optimize(8192);
    assert_eq!(REFUSE.replace(0), 0);
    assert_eq!(converted, Err(Error::Capacity));
    assert!(set.contains_bytes(&key)?);
    assert_eq!(set.len(), 5120);
    assert_eq!(set.optimize(8192)?, 1);
    assert_eq!(set.stats().dense_regions, 1);
    assert_eq!(set.to_packed(5120)?.packed_keys()?.count(), 5120);
    Ok(())
}
