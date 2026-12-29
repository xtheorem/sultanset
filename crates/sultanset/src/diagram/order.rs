//! Choose a common variable order for two operands. The set is the same in
//! every order. Only the graph size and the traversal cost change.
use super::*;
use std::collections::hash_map::Entry;

// Work allowances, tried in turn when neither operand can simply be rebuilt.
// Small allowances keep one unsuitable order from spending the full budget
// before a suitable one is tried.
const STAGES: [usize; 3] = [1 << 12, 1 << 16, MAX_PAIRS];

// Reconsider numeric order when a result first reaches this many nodes, and
// again at each later doubling. Leave it only for a graph smaller by the
// given factor, because other orders make ordered traversal more expensive.
const LARGE: usize = 1 << 12;
const GAIN: usize = 16;
// Steps allowed per node of the graph being reconsidered.
const EFFORT: usize = 4;

// Equality stays linear only if both bits of each pair are tested together.
fn adjacent(bits: &[Bit]) -> bool {
    let w = bits.len();
    let (pairs, rest) = bits.as_chunks::<2>();
    rest.is_empty()
        && pairs
            .iter()
            .all(|[a, b]| a.position(w).abs_diff(b.position(w)) == w / 2)
}

fn levels(bits: &[Bit]) -> Vec<usize> {
    let w = bits.len();
    bits.iter().map(|b| w - 1 - b.position(w)).collect()
}

impl Diagram {
    /// Logical bit tested at each level, in the form accepted by `Order::Custom`.
    #[cfg(any(test, feature = "snapshots"))]
    pub(crate) fn levels(&self) -> Vec<usize> {
        levels(&self.bits)
    }

    // At most two nodes per level in any order.
    fn portable(&self) -> bool {
        matches!(self.origin, Origin::Rule(r) if !matches!(r, Rule::EqualHalves))
    }

    // True if this operand already has the order or is a rule that stays
    // compact when rebuilt in it.
    fn fits(&self, bits: &[Bit]) -> bool {
        *self.bits == *bits
            || self.portable()
            || (matches!(self.origin, Origin::Rule(Rule::EqualHalves)) && adjacent(bits))
    }

    /// Combine two diagrams exactly. Keep an order that both operands share
    /// or that one can adopt cheaply. Use numeric order for ordinary rules
    /// with no order in common, unless the result pairs address halves so
    /// strongly that paired order is far smaller. Otherwise convert a graph
    /// within the same limits that apply to the combination itself.
    pub fn combine(
        domain: Domain,
        left: (&Self, bool),
        right: (&Self, bool),
        op: Op,
    ) -> Result<Self, Error> {
        let (a, b) = (left.0, right.0);
        // A shared order needs no alternate level maps on the common
        // small-result path. Construct them only if a trial is necessary.
        let natural =
            std::cell::LazyCell::new(|| compile(domain, &(0..domain.width()).collect::<Vec<_>>()));
        let common = if a.bits == b.bits {
            Some(&a.bits)
        } else if a.portable() && b.portable() {
            // A constant has no tests and therefore no order to preserve.
            if a.constant().is_some() {
                Some(&b.bits)
            } else if b.constant().is_some() {
                Some(&a.bits)
            } else {
                Some(&*natural)
            }
        } else if !a.portable() && b.fits(&a.bits) {
            Some(&a.bits)
        } else if !b.portable() && a.fits(&b.bits) {
            Some(&b.bits)
        } else {
            None
        };
        if let Some(bits) = common {
            let result = Self::apply(domain, bits, left, right, op, MAX_PAIRS);
            if !domain.width().is_multiple_of(2)
                || matches!(&result, Ok(d) if d.bdd.size() < LARGE)
                || *bits != *natural
            {
                return result;
            }
            let paired = compile(domain, &Order::Paired.levels(domain.width())?);
            return match result {
                Ok(d) => Ok(d.reconsider(&paired, a.bdd.size().max(b.bdd.size()))),
                Err(Error::Capacity) => Self::apply(domain, &paired, left, right, op, MAX_PAIRS),
                error => error,
            };
        }
        // Prefer to leave the larger graph alone. Numeric order is a last
        // resort for two unrelated custom orders.
        let natural = &*natural;
        let mut orders = [&a.bits, &b.bits, natural];
        if b.bdd.size() > a.bdd.size() {
            orders.swap(0, 1);
        }
        let n = if orders[..2].contains(&natural) { 2 } else { 3 };
        for limit in STAGES {
            for bits in &orders[..n] {
                match Self::apply(domain, bits, left, right, op, limit) {
                    Err(Error::Capacity) => {}
                    done => return done,
                }
            }
        }
        Err(Error::Capacity)
    }

    // Equality of the halves can be written with single-bit rules, which
    // carry no hint that numeric order will be exponential. Checking only as
    // a graph outgrows its operands keeps the total effort proportional to
    // the final size over a series of growing combinations.
    fn reconsider(self, bits: &[Bit], operands: usize) -> Self {
        let size = self.bdd.size();
        if size < LARGE
            || size.ilog2() <= operands.max(1).ilog2()
            || residual_exceeds(&self.bdd, self.bits.len() / 2, size / GAIN)
        {
            return self;
        }
        match convert(&self, bits, size.saturating_mul(EFFORT).min(MAX_PAIRS)) {
            Ok(bdd) if bdd.size() <= size / GAIN => Self {
                bdd,
                bits: bits.into(),
                origin: self.origin,
            },
            _ => self,
        }
    }

    // The limit applies separately to each conversion and to the distinct
    // unresolved node pairs of the combination.
    fn apply(
        domain: Domain,
        bits: &[Bit],
        left: (&Self, bool),
        right: (&Self, bool),
        op: Op,
        limit: usize,
    ) -> Result<Self, Error> {
        let reorder = |d: &Self| match d.origin {
            _ if *d.bits == *bits => Ok(None),
            Origin::Rule(rule) if d.fits(bits) => {
                Self::rule(domain, rule, Order::Custom(&levels(bits))).map(|d| Some(d.bdd))
            }
            _ => convert(d, bits, limit).map(Some),
        };
        let a = reorder(left.0)?;
        let b = reorder(right.0)?;
        let a = a.as_ref().unwrap_or(&left.0.bdd);
        let b = b.as_ref().unwrap_or(&right.0.bdd);
        let eval = |x: Option<bool>, y: Option<bool>| {
            op.partial(x.map(|v| v ^ left.1), y.map(|v| v ^ right.1))
        };
        // A large Cartesian product is only a warning. Check reachable
        // tasks under the actual operation, including terminal shortcuts.
        if a.size().saturating_mul(b.size()) > limit
            && Bdd::check_binary_op(limit, a, b, eval).is_none()
        {
            return Err(Error::Capacity);
        }
        let bdd = Bdd::binary_op_with_limit(MAX_NODES, a, b, eval).ok_or(Error::Capacity)?;
        Ok(Self {
            bdd,
            bits: bits.into(),
            origin: Origin::Combined,
        })
    }
}

// Fixing the high half in a paired BDD can only remove nodes. The
// surviving low bits occur in natural order, so reducing the
// restriction gives the same graph as the corresponding subgraph of
// the natural BDD. Its size is a lower bound on the paired size.
// One witness above the acceptance threshold rules out the entire trial.
fn residual_exceeds(bdd: &Bdd, half: usize, threshold: usize) -> bool {
    let mut root = bdd.root_pointer();
    while !root.is_terminal() && bdd.var_of(root).to_index() < half {
        let low = bdd.low_link_of(root);
        root = if low.is_terminal() {
            bdd.high_link_of(root)
        } else {
            low
        };
    }
    if root.is_terminal() {
        return false;
    }
    if root == bdd.root_pointer() {
        return bdd.size() > threshold;
    }

    // Both terminals are reachable from any nonconstant reduced node.
    let mut count = 2;
    let mut seen = vec![false; root.to_index() + 1];
    let mut stack = vec![root];
    while let Some(p) = stack.pop() {
        if p.is_terminal() || std::mem::replace(&mut seen[p.to_index()], true) {
            continue;
        }
        count += 1;
        if count > threshold {
            return true;
        }
        stack.push(bdd.low_link_of(p));
        stack.push(bdd.high_link_of(p));
    }
    false
}

/// Rewrite a graph in another order without visiting assignments. Convert
/// children first, then place each test above, between or below the tests of
/// its converted children. All converted functions share one node table.
/// `limit` bounds the total number of steps and therefore the nodes made,
/// including those only needed for intermediate functions.
pub(super) fn convert(d: &Diagram, bits: &[Bit], limit: usize) -> Result<Bdd, Error> {
    // Each internal node needs at least one step.
    if d.bdd.size().saturating_sub(2) > limit {
        return Err(Error::Capacity);
    }
    let w = bits.len();
    let mut target = vec![Var::from_index(0); w];
    for (level, bit) in bits.iter().enumerate() {
        target[bit.position(w)] = Var::from_index(level);
    }
    let mut table = Table {
        nodes: terminals(w),
        unique: HashMap::new(),
        done: HashMap::new(),
        steps: limit,
    };
    let mut map = Vec::with_capacity(d.bdd.size());
    map.extend([Ptr::zero(), Ptr::one()]);
    for i in 2..d.bdd.size() {
        let p = Ptr::from_index(i);
        let var = target[d.bits[d.bdd.var_of(p).to_index()].position(w)];
        let low = map[d.bdd.low_link_of(p).to_index()];
        let high = map[d.bdd.high_link_of(p).to_index()];
        map.push(table.test(var, low, high)?);
    }
    table.extract(map[d.bdd.root_pointer().to_index()])
}

struct Table {
    nodes: Vec<BddNode>,
    unique: HashMap<BddNode, Ptr>,
    done: HashMap<(Var, Ptr, Ptr), Ptr>,
    steps: usize,
}

impl Table {
    fn node(&mut self, var: Var, low: Ptr, high: Ptr) -> Result<Ptr, Error> {
        if low == high {
            return Ok(low);
        }
        let node = BddNode::mk_node(var, low, high);
        self.nodes.try_reserve(1).map_err(|_| Error::Capacity)?;
        self.unique.try_reserve(1).map_err(|_| Error::Capacity)?;
        Ok(match self.unique.entry(node) {
            Entry::Occupied(e) => *e.get(),
            Entry::Vacant(e) => *e.insert(push(&mut self.nodes, node)?),
        })
    }

    // The function "if var then high else low", where neither branch tests
    // var but either may test bits above it. Split on those bits first. An
    // explicit stack avoids recursion through 1,024 levels.
    fn test(&mut self, var: Var, low: Ptr, high: Ptr) -> Result<Ptr, Error> {
        enum Task {
            Split(Ptr, Ptr),
            Join(Var, Ptr, Ptr),
        }
        let mut stack = vec![Task::Split(low, high)];
        let mut results = Vec::new();
        while let Some(task) = stack.pop() {
            let result = match task {
                Task::Split(a, b) if a == b => a,
                Task::Split(a, b) => {
                    // Every visit counts, including those answered by a table.
                    self.steps = self.steps.checked_sub(1).ok_or(Error::Capacity)?;
                    let (x, y) = (self.nodes[a.to_index()], self.nodes[b.to_index()]);
                    let top = x.var.min(y.var);
                    debug_assert_ne!(top, var);
                    if top > var {
                        self.node(var, a, b)?
                    } else if let Some(&p) = self.done.get(&(var, a, b)) {
                        p
                    } else {
                        let split = |p, n: BddNode| {
                            if n.var == top {
                                (n.low_link, n.high_link)
                            } else {
                                (p, p)
                            }
                        };
                        let (a0, a1) = split(a, x);
                        let (b0, b1) = split(b, y);
                        stack.push(Task::Join(top, a, b));
                        stack.push(Task::Split(a1, b1));
                        stack.push(Task::Split(a0, b0));
                        continue;
                    }
                }
                Task::Join(top, a, b) => {
                    let high = results.pop().unwrap();
                    let low = results.pop().unwrap();
                    let p = self.node(top, low, high)?;
                    self.done.try_reserve(1).map_err(|_| Error::Capacity)?;
                    self.done.insert((var, a, b), p);
                    p
                }
            };
            results.push(result);
        }
        debug_assert_eq!(results.len(), 1);
        Ok(results[0])
    }

    // Drop intermediate functions. Edges only point backwards, so a single
    // reverse pass finds the reachable nodes and the root ends up last.
    fn extract(self, root: Ptr) -> Result<Bdd, Error> {
        if let Some(value) = root.as_bool() {
            return finish(&terminals(self.nodes[0].var.to_index())[..1 + usize::from(value)]);
        }
        let end = root.to_index() + 1;
        let mut map = vec![None; end];
        map[end - 1] = Some(root);
        for i in (2..end).rev() {
            if map[i].is_some() {
                let node = self.nodes[i];
                for child in [node.low_link, node.high_link] {
                    map[child.to_index()] = Some(child);
                }
            }
        }
        (map[0], map[1]) = (Some(Ptr::zero()), Some(Ptr::one()));
        let mut nodes = self.nodes[..2].to_vec();
        for i in 2..end {
            if map[i].is_some() {
                let node = self.nodes[i];
                let [low, high] =
                    [node.low_link, node.high_link].map(|p| map[p.to_index()].unwrap());
                map[i] = Some(push(&mut nodes, BddNode::mk_node(node.var, low, high))?);
            }
        }
        finish(&nodes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn residual_cannot_exclude_a_fitting_paired_graph() {
        // Every Boolean function on four bits. Construct both orders
        // independently, including functions with skipped levels.
        let d = Domain::new(4).unwrap();
        let keys: Vec<_> = (0u8..16).map(|n| [n]).collect();
        let mut excluded = 0;
        for mask in 0..=u16::MAX {
            let graph = |order| {
                let members = keys
                    .iter()
                    .filter(|k| mask & (1 << k[0]) != 0)
                    .map(|k| k.as_slice())
                    .collect();
                Diagram::list(d, members, order).unwrap().bdd
            };
            let natural = graph(Order::Natural);
            let paired = graph(Order::Paired);
            assert!(!residual_exceeds(&natural, 2, paired.size()), "{mask}");
            if residual_exceeds(&natural, 2, 4) {
                assert!(paired.size() > 4);
                excluded += 1;
            }
        }
        assert!(excluded > 0);
    }
}
