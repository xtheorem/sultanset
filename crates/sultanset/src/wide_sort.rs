//! In-place MSD partitioning for 128-byte keys. A single scoped team
//! drains disjoint top buckets. No thread creation below that split.
use std::{sync::Mutex, thread};

type Key = [u8; 128];
const LANES: usize = 32;
const SERIAL: usize = 4096;

// Skip only bytes proved equal on every key. A short sample can reduce
// the amount we need to compare but cannot certify the skip.
fn common(keys: &[Key], start: usize) -> usize {
    let first = &keys[0];
    let mut end = first.len();
    for key in &keys[1..] {
        if key[start..end] != first[start..end] {
            end = start
                + key[start..end]
                    .iter()
                    .zip(&first[start..end])
                    .take_while(|(x, y)| x == y)
                    .count();
            if end == start {
                break;
            }
        }
    }
    end
}

// Split on a byte, using fewer streams while the input exceeds cache.
// Each swap fills one slot at the destination and advances its cursor.
fn split<const N: usize>(keys: &mut [Key], at: usize) -> [usize; N] {
    let bucket = |k: &Key| usize::from(k[at]) * N / 256;
    let mut sizes = [0; N];
    for k in keys.iter() {
        sizes[bucket(k)] += 1;
    }
    let mut end = 0;
    let mut next = sizes.map(|n| {
        end += n;
        end - n
    });
    let mut limit = 0;
    for (i, n) in sizes.iter().enumerate() {
        limit += n;
        while next[i] < limit {
            let j = bucket(&keys[next[i]]);
            if i != j {
                keys.swap(next[i], next[j]);
            }
            next[j] += 1;
        }
    }
    sizes
}

fn serial(keys: &mut [Key], start: usize, fuel: usize) {
    if start == 128 || keys.len() < 2 {
        return;
    }
    if keys.len() < 96 || fuel == 0 {
        keys.sort_unstable_by(|a, b| a[start..].cmp(&b[start..]));
        return;
    }
    let at = common(keys, start);
    if at == 128 {
        return;
    }
    let sizes = split::<256>(keys, at);
    let mut tail = keys;
    for n in sizes {
        let (head, rest) = tail.split_at_mut(n);
        if n > 1 {
            serial(head, at + 1, fuel - 1);
        }
        tail = rest;
    }
}

pub(crate) fn sort(keys: &mut [Key], cap: usize) {
    if keys.len() < SERIAL {
        keys.sort_unstable();
        return;
    }
    if keys.is_sorted_by(|a, b| a >= b) {
        keys.reverse();
        return;
    }
    schedule(keys, cap, 0, true);
}

fn schedule(keys: &mut [Key], cap: usize, start: usize, retry: bool) {
    let at = common(keys, start);
    if at == 128 {
        return;
    }
    let sizes = split::<LANES>(keys, at);
    let mut tail = keys;
    let mut jobs = sizes.map(|n| {
        let (head, rest) = std::mem::take(&mut tail).split_at_mut(n);
        tail = rest;
        head
    });
    // Deeply skewed inputs cannot force unbounded recursion. After
    // four byte partitions a comparison sort finishes each bucket.
    let run = |job: &mut [Key]| serial(job, at, 4);
    let total = sizes.iter().sum::<usize>();
    // A few outliers can conceal a shared prefix. Retry once inside
    // the dominant bucket, before creating any workers.
    if retry && cap > 1 && total >= 131072 && sizes.iter().any(|&n| n > total - total / 8) {
        for job in jobs {
            if job.len() > total - total / 8 {
                schedule(job, cap, at, false);
            } else {
                run(job);
            }
        }
        return;
    }
    let max = cap
        .min(crate::execution::DEFAULT_MAX_AUTO_WORKERS)
        .min(total / 32768)
        .min(sizes.iter().filter(|&&n| n >= SERIAL).count());
    if total < 131072 || max < 2 {
        for job in jobs {
            run(job);
        }
        return;
    }
    let workers = max.min(thread::available_parallelism().map_or(1, usize::from));
    jobs.sort_unstable_by_key(|job| job.len());
    let queue = Mutex::new(jobs.into_iter().rev());
    let drain = || loop {
        let Some(job) = queue.lock().unwrap().next() else {
            break;
        };
        run(job);
    };
    thread::scope(|scope| {
        for _ in 1..workers {
            if thread::Builder::new().spawn_scoped(scope, drain).is_err() {
                break;
            }
        }
        drain();
    });
}
