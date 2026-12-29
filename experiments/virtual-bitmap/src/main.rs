use biodivine_lib_bdd::{Bdd, BddValuation, BddVariableSet};

fn check(name: &str, set: &Bdd, width: usize, exponent: usize) {
    let bytes = set.to_bytes();
    let restored = Bdd::from_bytes(&mut bytes.as_slice());
    assert_eq!(set, &restored);
    assert_eq!(
        restored.exact_cardinality().to_str_radix(2),
        format!("1{}", "0".repeat(exponent))
    );
    println!(
        "{width:4} {name:14} {:7} nodes {:8} bytes 2^{exponent} members",
        set.size(),
        bytes.len()
    );
}

fn main() {
    for w in [8usize, 24, 256, 1024] {
        let env = BddVariableSet::new_anonymous(w as u16);
        let vars = env.variables();
        let bit = |i: usize| env.mk_var(vars[i]);
        let odd = (0..w).rev().fold(env.mk_false(), |s, i| s.xor(&bit(i)));
        check("odd parity", &odd, w, w - 1);
        let zero = BddValuation::new(vec![false; w]);
        let added = odd.or(&env.mk_dnf_valuation(std::slice::from_ref(&zero)));
        assert!(added.eval_in(&zero) && !odd.eval_in(&zero));
        assert_eq!(added.exact_cardinality(), odd.exact_cardinality() + 1u32);
        assert_eq!(added.and_not(&odd).exact_cardinality().to_string(), "1");
        assert_eq!(
            odd.and(&bit(0)).exact_cardinality(),
            odd.exact_cardinality() >> 1usize
        );
        for paired in [true, false] {
            // The grouped order grows exponentially. Only build small instances.
            if !paired && w > 24 {
                continue;
            }
            let pos = |i: usize| {
                if paired {
                    2 * (i % (w / 2)) + i / (w / 2)
                } else {
                    i
                }
            };
            let eq = (0..w / 2).rev().fold(env.mk_true(), |s, i| {
                s.and(&bit(pos(i)).iff(&bit(pos(i + w / 2))))
            });
            check(
                if paired {
                    "equal-paired"
                } else {
                    "equal-grouped"
                },
                &eq,
                w,
                w / 2,
            );
            let test = |input: Vec<bool>| {
                let mut order = vec![false; w];
                for i in 0..w {
                    order[pos(i)] = input[i];
                }
                assert_eq!(
                    eq.eval_in(&BddValuation::new(order)),
                    input[..w / 2] == input[w / 2..]
                );
                assert_eq!(
                    odd.eval_in(&BddValuation::new(input.clone())),
                    input.iter().filter(|&&b| b).count() % 2 == 1
                );
            };
            if w == 8 {
                for n in 0..256 {
                    test((0..w).map(|i| (n >> i) & 1 != 0).collect());
                }
            }
            test(vec![false; w]);
            test(vec![true; w]);
            for i in 0..w {
                let mut x = vec![false; w];
                x[i] = true;
                test(x.clone());
                x[(i + w / 2) % w] = true;
                test(x);
            }
        }
    }
}
