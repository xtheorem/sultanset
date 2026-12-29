use super::*;
use std::collections::HashSet;

impl Diagram {
    #[cfg(test)]
    pub(crate) fn nodes(&self) -> usize {
        self.bdd.size().saturating_sub(2)
    }

    pub(crate) fn primitive(&self) -> Option<Rule> {
        match self.origin {
            Origin::Rule(rule) => Some(rule),
            _ => None,
        }
    }

    // Levels refer to this diagram's own order, which the frame records
    // separately. The two terminal records are implicit.
    pub(crate) fn records(&self) -> impl ExactSizeIterator<Item = (u16, u32, u32)> + '_ {
        debug_assert!(matches!(self.origin, Origin::Combined));
        (2..self.bdd.size()).map(|i| {
            let p = Ptr::from_index(i);
            (
                self.bdd.var_of(p).to_index() as u16,
                self.bdd.low_link_of(p).to_index() as u32,
                self.bdd.high_link_of(p).to_index() as u32,
            )
        })
    }

    pub(crate) fn restore(
        domain: Domain,
        order: Order<'_>,
        records: &[[u8; 10]],
    ) -> Result<Self, Error> {
        let width = domain.width();
        let bits = compile(domain, &order.levels(width)?);
        let mut nodes = terminals(width);
        let mut seen = HashSet::new();
        let mut referenced = Vec::new();
        let len = records.len().checked_add(2).ok_or(Error::Capacity)?;
        nodes
            .try_reserve_exact(records.len())
            .map_err(|_| Error::Capacity)?;
        seen.try_reserve(records.len())
            .map_err(|_| Error::Capacity)?;
        referenced
            .try_reserve_exact(len)
            .map_err(|_| Error::Capacity)?;
        referenced.resize(len, false);
        for bytes in records {
            let level = u16::from_be_bytes(bytes[..2].try_into().unwrap());
            let low = u32::from_be_bytes(bytes[2..6].try_into().unwrap()) as usize;
            let high = u32::from_be_bytes(bytes[6..].try_into().unwrap()) as usize;
            if level as usize >= width || low == high || !seen.insert(bytes) {
                return Err(Error::InvalidDiagram);
            }
            let var = Var::from_index(level as usize);
            for child in [low, high] {
                if child >= nodes.len() || nodes[child].var <= var {
                    return Err(Error::InvalidDiagram);
                }
                referenced[child] = true;
            }
            nodes.push(BddNode::mk_node(
                var,
                Ptr::from_index(low),
                Ptr::from_index(high),
            ));
        }
        // Every edge points backwards. If each node except the last has an
        // incoming edge, following parents must lead to the unique root.
        if referenced[..nodes.len() - 1].contains(&false) {
            return Err(Error::InvalidDiagram);
        }
        Ok(Self {
            bdd: finish(&nodes)?,
            bits,
            origin: Origin::Combined,
        })
    }
}
