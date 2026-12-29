//! Ordered finite algebra. Keep one key per input and materialize only
//! the result. The packed pair continues to use the specialized kernels.
use super::{AdaptiveSet, Repr};
use crate::{Error, Set, algebra::Op};
use std::cmp::Ordering::*;

type Reader<'a> = Box<dyn FnMut(&mut [u8]) + 'a>;

impl AdaptiveSet {
    // Encoding makes two passes. Keep the previous and current key on
    // the stack instead of allocating one Vec per row in both passes.
    #[cfg(feature = "snapshots")]
    pub(crate) fn snapshot_rows(&self) -> impl ExactSizeIterator<Item = impl AsRef<[u8]>> + '_ {
        struct Row([u8; 128], usize);
        impl AsRef<[u8]> for Row {
            fn as_ref(&self) -> &[u8] {
                &self.0[..self.1]
            }
        }
        let mut read = self.reader();
        let width = self.domain.byte_len();
        (0..self.len()).map(move |_| {
            let mut row = Row([0; 128], width);
            read(&mut row.0[..width]);
            row
        })
    }

    // Call exactly once per member, with a full-width destination.
    fn reader(&self) -> Reader<'_> {
        match &*self.repr {
            Repr::Packed { set, .. } => {
                let mut keys = set.keys.keys(self.domain.byte_len());
                Box::new(move |out| out.copy_from_slice(keys.next().unwrap()))
            }
            Repr::Projected(p) => {
                let mut keys = p.keys();
                Box::new(move |out| p.restore_into(keys.next().unwrap(), out))
            }
            Repr::Masked { data, .. } => {
                let mut keys = data.keys();
                Box::new(move |out| out.copy_from_slice(keys.next_key().unwrap()))
            }
            Repr::Regional(r) => Box::new(r.reader()),
        }
    }

    /// Editable union of two finite inventories. Stores full-width result
    /// keys. Inputs stay in their original layouts.
    pub fn union(&self, other: &Self) -> Result<Set, Error> {
        self.combine(other, Op::Union)
    }

    /// Editable intersection. Use [Self::intersection_count] if only the
    /// count is needed, so even the result need not be materialized.
    pub fn intersection(&self, other: &Self) -> Result<Set, Error> {
        self.combine(other, Op::Intersection)
    }

    /// Editable set of members of this inventory absent from the other.
    pub fn difference(&self, other: &Self) -> Result<Set, Error> {
        self.combine(other, Op::Difference)
    }

    /// Editable set of keys present in exactly one inventory.
    pub fn symmetric_difference(&self, other: &Self) -> Result<Set, Error> {
        self.combine(other, Op::Xor)
    }

    fn combine(&self, other: &Self, op: Op) -> Result<Set, Error> {
        if self.domain != other.domain {
            return Err(Error::WrongDomain);
        }
        if let (Repr::Packed { set: a, .. }, Repr::Packed { set: b, .. }) =
            (&*self.repr, &*other.repr)
        {
            return match op {
                Op::Intersection => a.intersection(b),
                Op::Difference => a.difference(b),
                Op::Union => a.union(b),
                Op::Xor => a.symmetric_difference(b),
            };
        }
        let width = self.domain.byte_len();
        let (mut left, mut right) = (self.reader(), other.reader());
        let (mut n, mut m) = (self.len(), other.len());
        let (a, b) = (&mut [0; 128][..width], &mut [0; 128][..width]);
        let mut out = Vec::new();
        if n != 0 {
            left(a);
        }
        if m != 0 {
            right(b);
        }
        let keep_left = !matches!(op, Op::Intersection);
        let keep_right = matches!(op, Op::Union | Op::Xor);
        let keep_both = matches!(op, Op::Intersection | Op::Union);
        loop {
            let order = match (n, m) {
                (0, 0) => break,
                (0, _) if keep_right => Greater,
                (_, 0) if keep_left => Less,
                (0, _) | (_, 0) => break,
                _ => (*a).cmp(b),
            };
            if match order {
                Less => keep_left,
                Equal => keep_both,
                Greater => keep_right,
            } {
                out.try_reserve(width).map_err(|_| Error::Capacity)?;
                out.extend_from_slice(if order == Greater { b } else { a });
            }
            if order != Greater {
                n -= 1;
                if n != 0 {
                    left(a);
                }
            }
            if order != Less {
                m -= 1;
                if m != 0 {
                    right(b);
                }
            }
        }
        Set::from_sorted_bytes(self.domain, out)
    }
}
