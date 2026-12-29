use croaring::{Bitmap64, Portable};
use roaring::RoaringTreemap;
use std::collections::BTreeSet;
use sultanset::{Domain, Rule, Set};

#[derive(Clone, Copy)]
pub enum Op {
    Union,
    Intersection,
    Difference,
    Xor,
}
use Op::*;

pub enum Engine {
    Vector(Vec<u64>),
    Tree(BTreeSet<u64>),
    Native(Bitmap64),
    Rust(RoaringTreemap, u32),
    Sultan(Set),
    Dense(Vec<u64>),
}

fn sorted(values: &[u64], rotation: u32) -> Vec<u64> {
    let mut v: Vec<_> = values.iter().map(|x| x.rotate_left(rotation)).collect();
    v.sort_unstable();
    v.dedup();
    v
}

// Linear sorted-vector control. Passing no output computes a count only.
fn merge(a: &[u64], b: &[u64], op: Op, mut out: Option<&mut Vec<u64>>) -> usize {
    let (mut i, mut j, mut n) = (0, 0, 0);
    while i < a.len() || j < b.len() {
        let x = a
            .get(i)
            .copied()
            .unwrap_or(u64::MAX)
            .min(b.get(j).copied().unwrap_or(u64::MAX));
        let left = a.get(i) == Some(&x);
        let right = b.get(j) == Some(&x);
        i += usize::from(left);
        j += usize::from(right);
        if match op {
            Union => true,
            Intersection => left && right,
            Difference => left && !right,
            Xor => left != right,
        } {
            n += 1;
            if let Some(v) = &mut out {
                v.push(x);
            }
        }
    }
    n
}

impl Engine {
    pub fn build(method: &str, d: Domain, keys: &[u64], primary: bool) -> Self {
        match method {
            "dense" => {
                let mut words = vec![0; d.length().try_usize().unwrap() / 64];
                if primary {
                    words.fill(0xaaaa_aaaa_aaaa_aaaa);
                } else {
                    for &x in keys {
                        words[x as usize / 64] |= 1 << (x % 64);
                    }
                }
                Self::Dense(words)
            }
            "vec" => Self::Vector(sorted(keys, 0)),
            "btree" => Self::Tree(keys.iter().copied().collect()),
            "croaring" => Self::Native(keys.iter().copied().collect()),
            "roaring" | "fold" => {
                let r = if method == "fold" { 24 } else { 0 };
                Self::Rust(
                    RoaringTreemap::from_sorted_iter(sorted(keys, r)).unwrap(),
                    r,
                )
            }
            "rule" if primary => Self::Sultan(Set::rule(d, Rule::Bit(63)).unwrap()),
            "packed" | "batch" | "rule" => Self::Sultan(Set::from_u64(d, keys).unwrap()),
            _ => panic!("unknown method"),
        }
    }

    pub fn edit(&mut self, keys: &[u64], add: bool, batch: bool) {
        if keys.is_empty() {
            return;
        }
        if batch {
            let Self::Sultan(a) = self else {
                unreachable!()
            };
            let b = Set::from_u64(a.domain(), keys).unwrap();
            *a = if add { a.union(&b) } else { a.difference(&b) }.unwrap();
            return;
        }
        for &x in keys {
            match self {
                Self::Dense(w) => {
                    let word = &mut w[x as usize / 64];
                    if add {
                        *word |= 1 << (x % 64);
                    } else {
                        *word &= !(1 << (x % 64));
                    }
                }
                Self::Vector(v) => match v.binary_search(&x) {
                    Ok(i) if !add => {
                        v.remove(i);
                    }
                    Err(i) if add => v.insert(i, x),
                    _ => {}
                },
                Self::Tree(t) => {
                    if add {
                        t.insert(x);
                    } else {
                        t.remove(&x);
                    }
                }
                Self::Native(t) => {
                    if add {
                        t.add(x)
                    } else {
                        t.remove(x)
                    }
                }
                Self::Rust(t, r) => {
                    let k = x.rotate_left(*r);
                    if add {
                        t.insert(k);
                    } else {
                        t.remove(k);
                    }
                }
                Self::Sultan(s) => {
                    s.assign_u64(x, add).unwrap();
                }
            }
        }
    }

    pub fn contains(&self, x: u64) -> bool {
        match self {
            Self::Dense(w) => w[x as usize / 64] & (1 << (x % 64)) != 0,
            Self::Vector(v) => v.binary_search(&x).is_ok(),
            Self::Tree(t) => t.contains(&x),
            Self::Native(t) => t.contains(x),
            Self::Rust(t, r) => t.contains(x.rotate_left(*r)),
            Self::Sultan(s) => s.contains_bytes(&x.to_be_bytes()).unwrap(),
        }
    }

    pub fn ordered(&self) -> Vec<u64> {
        match self {
            Self::Dense(w) => (0..w.len() as u64 * 64)
                .filter(|&x| self.contains(x))
                .collect(),
            Self::Vector(v) => v.clone(),
            Self::Tree(t) => t.iter().copied().collect(),
            Self::Native(t) => t.to_vec(),
            Self::Rust(t, r) => {
                let mut keys: Vec<_> = t.iter().map(|x| x.rotate_right(*r)).collect();
                if *r != 0 {
                    keys.sort_unstable();
                }
                keys
            }
            Self::Sultan(s) => s.to_u64_vec(65536).unwrap(),
        }
    }

    pub fn overlap(&self, other: &Self) -> u64 {
        match (self, other) {
            (Self::Dense(a), Self::Dense(b)) => a
                .iter()
                .zip(b)
                .map(|(x, y)| (x & y).count_ones() as u64)
                .sum(),
            (Self::Vector(a), Self::Vector(b)) => merge(a, b, Intersection, None) as u64,
            (Self::Tree(a), Self::Tree(b)) => a.intersection(b).count() as u64,
            (Self::Native(a), Self::Native(b)) => a.and_cardinality(b),
            (Self::Rust(a, _), Self::Rust(b, _)) => a.intersection_len(b),
            (Self::Sultan(a), Self::Sultan(b)) => {
                a.intersection_count(b).unwrap().try_u64().unwrap()
            }
            _ => unreachable!(),
        }
    }

    pub fn combine(&self, other: &Self, op: Op) -> Self {
        match (self, other) {
            (Self::Dense(a), Self::Dense(b)) => Self::Dense(
                a.iter()
                    .zip(b)
                    .map(|(x, y)| match op {
                        Union => x | y,
                        Intersection => x & y,
                        Difference => x & !y,
                        Xor => x ^ y,
                    })
                    .collect(),
            ),
            (Self::Vector(a), Self::Vector(b)) => {
                let mut out = Vec::new();
                merge(a, b, op, Some(&mut out));
                Self::Vector(out)
            }
            (Self::Tree(a), Self::Tree(b)) => Self::Tree(match op {
                Union => a | b,
                Intersection => a & b,
                Difference => a - b,
                Xor => a ^ b,
            }),
            (Self::Native(a), Self::Native(b)) => Self::Native(match op {
                Union => a.or(b),
                Intersection => a.and(b),
                Difference => a.andnot(b),
                Xor => a.xor(b),
            }),
            (Self::Rust(a, r), Self::Rust(b, _)) => Self::Rust(
                match op {
                    Union => a | b,
                    Intersection => a & b,
                    Difference => a - b,
                    Xor => a ^ b,
                },
                *r,
            ),
            (Self::Sultan(a), Self::Sultan(b)) => Self::Sultan(
                match op {
                    Union => a.union(b),
                    Intersection => a.intersection(b),
                    Difference => a.difference(b),
                    Xor => a.symmetric_difference(b),
                }
                .unwrap(),
            ),
            _ => unreachable!(),
        }
    }

    // Existing experiment tags describe the raw u64 and rotated Roaring layouts.
    pub fn encoded_bytes(&self) -> Option<usize> {
        match self {
            Self::Native(t) => Some(t.serialize::<Portable>().len()),
            Self::Rust(t, r) => {
                let mut bytes = vec![if *r == 0 { 1 } else { 2 }];
                t.serialize_into(&mut bytes).unwrap();
                Some(bytes.len())
            }
            _ => None,
        }
    }
}
