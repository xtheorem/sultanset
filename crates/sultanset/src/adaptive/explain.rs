use super::{AdaptiveSet, Layout};
use crate::Domain;

/// What this finite inventory stores now. For the historical candidates
/// and the reason each was accepted or refused, keep the [super::Selection]
/// returned by [AdaptiveSet::try_import].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct StorageInfo {
    /// Width and declared universe, independent of the observed members.
    pub domain: Domain,
    /// Number of distinct keys.
    pub cardinality: usize,
    /// Representation currently in use.
    pub layout: Layout,
    /// Logical bytes for one full-width key per member, without spare capacity.
    pub packed_bytes: usize,
    /// Current buffer capacities, including shared buffers once. Excludes
    /// object headers, allocator overhead, scratch space and file encoding.
    pub retained_bytes: usize,
}

impl Layout {
    /// How this representation answers membership queries.
    pub fn description(self) -> &'static str {
        match self {
            Self::Packed => "Binary search over full-width sorted keys.",
            Self::Projected => "Check the fixed bits and search the varying span.",
            Self::MaskedList => "Gather varying bits and search the sorted codes.",
            Self::Dense => "Gather varying bits to index a bitmap.",
            Self::MaskedExceptions => "Search gathered codes and a separate list of exceptions.",
            Self::DenseExceptions => "Probe a bitmap and a separate list of exceptions.",
            Self::Regional => "Find the prefix region and check its suffixes, stride or bitmap.",
        }
    }
}

impl AdaptiveSet {
    /// Inspect current storage without re-running selection or expanding keys.
    ///
    /// ```
    /// use sultanset::{AdaptiveSet, Domain};
    /// let stock = AdaptiveSet::from_u64(Domain::new(1024)?, [7, 1, 7])?;
    /// let info = stock.explain();
    /// assert_eq!(info.packed_bytes, 2 * 128);
    /// println!("{} {} bytes", info.layout.description(), info.retained_bytes);
    /// # Ok::<(), sultanset::Error>(())
    /// ```
    pub fn explain(&self) -> StorageInfo {
        let cardinality = self.len();
        StorageInfo {
            domain: self.domain,
            cardinality,
            layout: self.layout(),
            // Every adaptive import originated in one full-width byte buffer.
            packed_bytes: cardinality * self.domain.byte_len(),
            retained_bytes: self.retained_bytes(),
        }
    }
}
