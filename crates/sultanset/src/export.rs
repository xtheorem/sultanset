use crate::{Count, Domain, Error, Packed, Set, diagram::Diagram};
use num_bigint::BigUint;
use std::ops::Range;

// On non-natural diagrams, directly probing tiny windows avoids both expensive
// prefix-rank passes and full-graph classify() descents while bounding work.
const DIRECT_PROBE_SPAN: usize = 1024;
// For larger non-natural windows, only stream without a rank precheck when the
// requested output limit is very small.
const NON_NATURAL_STREAM_LIMIT: usize = 4;
// Natural-order diagrams follow subgraphs directly without scanning the whole
// BDD, so tiny limits avoid a bottom-up count pass while large limits precheck.
const NATURAL_STREAM_LIMIT: usize = 64;

fn decode_u64(key: &[u8]) -> Result<u64, Error> {
    let (high, low) = key.split_at(key.len().saturating_sub(8));
    if high.iter().any(|&v| v != 0) {
        return Err(Error::KeyOverflow);
    }
    let mut bytes = [0; 8];
    bytes[8 - low.len()..].copy_from_slice(low);
    Ok(u64::from_be_bytes(bytes))
}

fn increment_be(bytes: &mut [u8]) {
    for byte in bytes.iter_mut().rev() {
        let (next, carry) = byte.overflowing_add(1);
        *byte = next;
        if !carry {
            return;
        }
    }
}

impl Domain {
    pub(crate) fn window<T: Into<Count>>(&self, range: Range<T>) -> Result<Range<Count>, Error> {
        let bounds = range.start.into()..range.end.into();
        if bounds.start > bounds.end || bounds.end > self.length() {
            return Err(Error::InvalidWindow);
        }
        Ok(bounds)
    }
}

impl Set {
    /// Borrow strictly increasing, fixed-width members without copying.
    /// Diagrams and complements return [`Error::ExpectedPacked`] so that
    /// their exception keys cannot be mistaken for members. Use
    /// [`Set::to_packed`] for an explicit, bounded conversion.
    pub fn packed_keys(&self) -> Result<impl ExactSizeIterator<Item = &[u8]>, Error> {
        if self.base.is_some() || self.inverted {
            return Err(Error::ExpectedPacked);
        }
        Ok(self.keys.keys(self.domain.byte_len()))
    }

    /// Export a complete ordered integer vector within a member limit.
    /// Wider keys are accepted only if their high bytes are zero.
    pub fn to_u64_vec(&self, limit: usize) -> Result<Vec<u64>, Error> {
        let n = self.count.try_usize().map_err(|_| Error::OutputLimit)?;
        if n > limit {
            return Err(Error::OutputLimit);
        }
        let mut out = Vec::new();
        out.try_reserve_exact(n).map_err(|_| Error::Capacity)?;
        if self.domain.byte_len() == 8 && self.base.is_none() && !self.inverted {
            out.extend(
                self.keys
                    .keys(8)
                    .map(|k| u64::from_be_bytes(k.try_into().unwrap())),
            );
            return Ok(out);
        }
        if self.base.is_none() && !self.inverted {
            for key in self.keys.keys(self.domain.byte_len()) {
                out.push(decode_u64(key)?);
            }
            return Ok(out);
        }
        if !self.inverted
            && let Some(d) = &self.base
            && d.is_list()
        {
            self.visit_edited_list(d, |key| {
                out.push(decode_u64(key)?);
                Ok(())
            })?;
            out.sort_unstable();
            return Ok(out);
        }
        for block in self.parts(self.domain.all()) {
            let hi_incl = u64::try_from(&block.end.0 - 1u8).map_err(|_| Error::KeyOverflow)?;
            let lo = u64::try_from(&block.start.0).map_err(|_| Error::KeyOverflow)?;
            out.extend(lo..=hi_incl);
        }
        Ok(out)
    }

    /// Materialize a list for reuse or filtering. Check the key limit and
    /// byte capacity before requesting the first member of a symbolic set.
    pub fn to_packed(&self, limit: usize) -> Result<Self, Error> {
        let n = self.count.try_usize().map_err(|_| Error::OutputLimit)?;
        if n > limit {
            return Err(Error::OutputLimit);
        }
        if !self.inverted && self.base.as_ref().is_none_or(|d| d.is_list()) {
            return Ok(self.normalized()?.into_owned());
        }
        let keys = Packed::ordered(self.domain.byte_len(), n, self.members(self.domain.all())?)?;
        Self::from_packed(self.domain, keys)
    }

    /// Stream distinct fixed-width keys in numeric order in [start, end).
    /// Drop the iterator to cancel, or use `try_for_each` to report an early stop.
    pub fn members<T: Into<Count>>(
        &self,
        range: Range<T>,
    ) -> Result<impl Iterator<Item = Vec<u8>> + '_, Error> {
        let window = self.domain.window(range)?;
        let stride = self.domain.byte_len();
        let iter: Box<dyn Iterator<Item = Vec<u8>> + '_> = if self.base.is_none() && !self.inverted
        {
            Box::new(self.keys.window(&self.domain, window).map(<[u8]>::to_vec))
        } else {
            Box::new(self.parts(window).flat_map(move |mut block| {
                std::iter::from_fn(move || {
                    if block.start == block.end {
                        return None;
                    }
                    let key = block.start.key(stride);
                    block.start.0 += 1u8;
                    Some(key)
                })
            }))
        };
        Ok(iter)
    }

    /// Stream maximal nonempty member intervals, clipped to [start, end).
    /// Both endpoints are counts so the exclusive end can be 2^1024.
    pub fn runs<T: Into<Count>>(
        &self,
        range: Range<T>,
    ) -> Result<impl Iterator<Item = Range<Count>> + '_, Error> {
        let window = self.domain.window(range)?;
        let mut parts = self.parts(window).peekable();
        Ok(std::iter::from_fn(move || {
            let mut run = parts.next()?;
            while let Some(next) = parts.next_if(|x| x.start == run.end) {
                run.end = next.end;
            }
            Some(run)
        }))
    }

    // Merge sorted exceptions with true blocks. Points in gaps become
    // singletons, points inside a block split it into its surviving pieces.
    fn parts(&self, window: Range<Count>) -> impl Iterator<Item = Range<Count>> + '_ {
        let mut points = self
            .keys
            .window(&self.domain, window.clone())
            .map(|k| Count(BigUint::from_bytes_be(k)))
            .peekable();
        let mut base: Box<dyn Iterator<Item = Range<Count>>> = match &self.base {
            Some(d) => Box::new(blocks(d, self.domain.width(), window, self.inverted)),
            None => Box::new(
                (self.inverted && !window.is_empty())
                    .then_some(window)
                    .into_iter(),
            ),
        };
        let mut pending = None;
        std::iter::from_fn(move || {
            loop {
                let block = pending.take().or_else(|| base.next());
                let Some(point) = points.peek() else {
                    return block;
                };
                if block.as_ref().is_none_or(|b| point < &b.start) {
                    pending = block;
                    let start = points.next().unwrap();
                    let end = Count(&start.0 + 1u8);
                    return Some(start..end);
                }
                let block = block.unwrap();
                if point >= &block.end {
                    return Some(block);
                }
                let hole = points.next().unwrap();
                let after = Count(&hole.0 + 1u8);
                if after < block.end {
                    pending = Some(after..block.end);
                }
                if block.start < hole {
                    return Some(block.start..hole);
                }
            }
        })
    }

    /// Collect a complete window or return `OutputLimit`. Never return a partial list.
    pub fn collect_members<T: Into<Count>>(
        &self,
        range: Range<T>,
        limit: usize,
    ) -> Result<Vec<Vec<u8>>, Error> {
        let window = self.domain.window(range)?;
        if window.start == window.end {
            return Ok(Vec::new());
        }
        let stride = self.domain.byte_len();

        // Plain packed sets know their exact window cardinality via two binary searches.
        if self.base.is_none() && !self.inverted {
            let keys = self.keys.window(&self.domain, window);
            if keys.len() > limit {
                return Err(Error::OutputLimit);
            }
            let mut result = Vec::new();
            result
                .try_reserve_exact(keys.len())
                .map_err(|_| Error::Capacity)?;
            result.extend(keys.map(<[u8]>::to_vec));
            return Ok(result);
        }

        let span = &window.end.0 - &window.start.0;
        let full_window = window.start.0 == BigUint::ZERO && window.end == self.domain.length();

        // Inverted packed sets know their exact window count in O(log |holes|).
        if self.base.is_none() {
            let holes = self.keys.window(&self.domain, window.clone()).len();
            if &span - holes > BigUint::from(limit) {
                return Err(Error::OutputLimit);
            }
            return self.collect_stream(window, limit);
        }

        if full_window && self.count.0 > BigUint::from(limit) {
            return Err(Error::OutputLimit);
        }

        let d = self.base.as_deref().unwrap();

        // Non-natural list diagrams avoid both rank passes and classify() scans.
        if d.is_list() && d.numeric_root().is_none() {
            return self.collect_non_natural_list(d, window, &span, limit);
        }

        let is_natural = d.numeric_root().is_some();

        // On non-natural diagrams, directly probe tiny windows without rank or classify().
        if !is_natural
            && let Ok(span_usize) = usize::try_from(&span)
            && span_usize <= DIRECT_PROBE_SPAN
        {
            return self.collect_direct_probe(window, span_usize, stride, limit);
        }

        // If the entire window span fits within the limit, it cannot overflow.
        let need_precheck = if full_window || span <= BigUint::from(limit) || limit == 0 {
            false
        } else if d.is_rule() {
            true
        } else if is_natural {
            limit > NATURAL_STREAM_LIMIT
        } else {
            limit > NON_NATURAL_STREAM_LIMIT
        };

        if need_precheck && self.range_count(window.clone())?.0 > BigUint::from(limit) {
            return Err(Error::OutputLimit);
        }

        self.collect_stream(window, limit)
    }

    fn collect_stream(&self, window: Range<Count>, limit: usize) -> Result<Vec<Vec<u8>>, Error> {
        let mut result = Vec::new();
        for key in self.members(window)? {
            if result.len() == limit {
                return Err(Error::OutputLimit);
            }
            result.try_reserve(1).map_err(|_| Error::Capacity)?;
            result.push(key);
        }
        Ok(result)
    }

    fn collect_direct_probe(
        &self,
        window: Range<Count>,
        span: usize,
        stride: usize,
        limit: usize,
    ) -> Result<Vec<Vec<u8>>, Error> {
        let mut cur = window.start.key(stride);
        let mut edits = self.keys.window(&self.domain, window).peekable();
        let mut result = Vec::new();
        for step in 0..span {
            let toggled = edits.next_if(|&k| k == cur.as_slice()).is_some();
            if self.base_value(&cur) ^ toggled {
                if result.len() == limit {
                    return Err(Error::OutputLimit);
                }
                result.try_reserve(1).map_err(|_| Error::Capacity)?;
                result.push(cur.clone());
            }
            if step + 1 < span {
                increment_be(&mut cur);
            }
        }
        Ok(result)
    }

    // Enumerate the finite base XOR its edits, before inversion. These are
    // members for an ordinary list or holes for its complement.
    fn visit_edited_list(
        &self,
        d: &Diagram,
        mut visit: impl FnMut(&[u8]) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let edited = !self.keys.is_empty();
        d.try_for_each_list_key(self.domain, |key| {
            if edited && self.keys.contains(key) {
                Ok(())
            } else {
                visit(key)
            }
        })?;
        for key in self.keys.keys(self.domain.byte_len()) {
            if !d.contains(key) {
                visit(key)?;
            }
        }
        Ok(())
    }

    pub(crate) fn list_subset(
        &self,
        d: &Diagram,
        limit: usize,
        keep: impl Fn(&[u8]) -> bool,
    ) -> Result<Vec<Vec<u8>>, Error> {
        let mut result = Vec::new();
        self.visit_edited_list(d, |key| {
            if keep(key) {
                if result.len() == limit {
                    return Err(Error::OutputLimit);
                }
                result.try_reserve(1).map_err(|_| Error::Capacity)?;
                let mut owned = Vec::new();
                owned
                    .try_reserve_exact(key.len())
                    .map_err(|_| Error::Capacity)?;
                owned.extend_from_slice(key);
                result.push(owned);
            }
            Ok(())
        })?;
        Ok(result)
    }

    fn collect_non_natural_list(
        &self,
        d: &Diagram,
        window: Range<Count>,
        span: &BigUint,
        limit: usize,
    ) -> Result<Vec<Vec<u8>>, Error> {
        let stride = self.domain.byte_len();
        let start = window.start.key(stride);
        let end = (window.end < self.domain.length()).then(|| window.end.key(stride));
        let cap = if self.inverted { usize::MAX } else { limit };
        let mut items = self.list_subset(d, cap, |key| {
            key >= start.as_slice() && end.as_deref().is_none_or(|e| key < e)
        })?;
        if !self.inverted {
            items.sort_unstable();
            return Ok(items);
        }
        let mut holes = items;
        let expected = span - holes.len();
        let n = usize::try_from(&expected).map_err(|_| Error::OutputLimit)?;
        if n > limit {
            return Err(Error::OutputLimit);
        }
        holes.sort_unstable();
        let mut result = Vec::new();
        result.try_reserve_exact(n).map_err(|_| Error::Capacity)?;
        let mut pos = window.start.0;
        for hole in holes {
            let h = BigUint::from_bytes_be(&hole);
            while pos < h {
                result.push(Count(pos.clone()).key(stride));
                pos += 1u8;
            }
            pos = h + 1u8;
        }
        while pos < window.end.0 {
            result.push(Count(pos.clone()).key(stride));
            pos += 1u8;
        }
        Ok(result)
    }
}

// Left-first traversal of aligned numeric intervals, independent of BDD order.
// Only mixed intervals split. A constant subtree yields one block or none.
fn blocks(
    diagram: &Diagram,
    width: usize,
    window: Range<Count>,
    inverted: bool,
) -> impl Iterator<Item = Range<Count>> + '_ {
    let numeric_root = diagram.numeric_root();
    let positions = if numeric_root.is_none() && diagram.node_count() > 32 {
        diagram.node_positions()
    } else {
        Vec::new()
    };
    let mut stack = Vec::new();
    if window.start != window.end {
        stack.push((BigUint::ZERO, width, numeric_root));
    }
    let mut scratch = Vec::new();
    std::iter::from_fn(move || {
        while let Some((start, free, root)) = stack.pop() {
            let end = &start + (BigUint::from(1u8) << free);
            if start >= window.end.0 || end <= window.start.0 {
                continue;
            }
            let uniform = match root {
                Some(node) => node.as_bool(),
                None => diagram.classify(&start, free, &positions, &mut scratch),
            };
            match uniform.map(|v| v ^ inverted) {
                Some(false) => continue,
                Some(true) => {
                    return Some(
                        Count(start).max(window.start.clone())..Count(end).min(window.end.clone()),
                    );
                }
                None => {
                    debug_assert!(free > 0);
                    let mid = &start + (BigUint::from(1u8) << (free - 1));
                    let (low, high) = root.map(|p| diagram.split_numeric(p, free)).unzip();
                    if mid < window.end.0 && end > window.start.0 {
                        let skip_high = high
                            .and_then(|p| p.as_bool())
                            .is_some_and(|v| !(v ^ inverted));
                        if !skip_high {
                            stack.push((mid.clone(), free - 1, high));
                        }
                    }
                    if start < window.end.0 && mid > window.start.0 {
                        let skip_low = low
                            .and_then(|p| p.as_bool())
                            .is_some_and(|v| !(v ^ inverted));
                        if !skip_low {
                            stack.push((start, free - 1, low));
                        }
                    }
                }
            }
        }
        None
    })
}
