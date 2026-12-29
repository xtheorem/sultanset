//! Shared with the row-per-key benchmark so both layouts pay for the same order.
use super::{Error, Result};
use sultanset::Domain;

pub(crate) struct Batch<'a> {
    edits: &'a [(&'a [u8], bool)],
    order: Vec<u32>,
}

impl<'a> Batch<'a> {
    pub fn new(domain: Domain, limit: u32, edits: &'a [(&'a [u8], bool)]) -> Result<Self> {
        Self::using(domain, limit, edits, |order| {
            order.extend(0..edits.len() as u32);
            // The index breaks ties without a stable sort or a second key buffer.
            order.sort_unstable_by_key(|&i| (edits[i as usize].0, i));
        })
    }

    pub(crate) fn using(
        domain: Domain,
        limit: u32,
        edits: &'a [(&'a [u8], bool)],
        sort: impl FnOnce(&mut Vec<u32>),
    ) -> Result<Self> {
        if edits.len() > limit as usize {
            return Err(Error::BatchTooLarge);
        }
        for &(key, _) in edits {
            domain.address(key).map_err(Error::Key)?;
        }
        let mut order = Vec::new();
        if !edits.is_sorted_by_key(|&(key, _)| key) {
            order
                .try_reserve_exact(edits.len())
                .map_err(|_| Error::Key(sultanset::Error::Capacity))?;
            sort(&mut order);
        }
        Ok(Self { edits, order })
    }

    pub fn winners(&self) -> impl Iterator<Item = (&'a [u8], bool)> + '_ {
        let mut iter = (0..self.edits.len())
            .map(|i| {
                let pos = if self.order.is_empty() {
                    i
                } else {
                    self.order[i] as usize
                };
                self.edits[pos]
            })
            .peekable();
        std::iter::from_fn(move || {
            let (key, mut value) = iter.next()?;
            while let Some((_, next)) = iter.next_if(|&(k, _)| k == key) {
                value = next;
            }
            Some((key, value))
        })
    }
}
