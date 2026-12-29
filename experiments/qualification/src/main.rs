// Differential fuzz of AdaptiveSet, Set and Prepared32 against BTreeSet of padded byte keys.
use std::collections::BTreeSet;
use sultanset::adaptive::{Layout, Options};
use sultanset::*;
struct R(u64);
impl R {
    fn n(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x9e3779b97f4a7c15) >> 8
    }
    fn b(&mut self, m: u64) -> u64 {
        self.n() % m
    }
}
fn rnd_key(r: &mut R, w: usize) -> Vec<u8> {
    let k = w.div_ceil(8);
    let mut v: Vec<u8> = (0..k).map(|_| r.n() as u8).collect();
    v[0] &= 0xff >> (k * 8 - w);
    v
}
fn family(r: &mut R, w: usize, tmpl: &[u8], mask: &[u8], n: usize, ex: u64) -> BTreeSet<Vec<u8>> {
    let mut s = BTreeSet::new();
    for _ in 0..n {
        let x = rnd_key(r, w);
        let mut k: Vec<u8> = tmpl
            .iter()
            .zip(mask)
            .zip(&x)
            .map(|((t, m), x)| (t & !m) | (x & m))
            .collect();
        if ex > 0 && r.b(ex) == 0 {
            k = rnd_key(r, w);
        }
        s.insert(k);
    }
    s
}
fn mask(r: &mut R, w: usize) -> Vec<u8> {
    let k = w.div_ceil(8);
    let mut m = vec![0u8; k];
    let bits = 1 + r.b(w.min(22) as u64) as usize;
    let kind = r.b(3);
    let start = r.b(w as u64) as usize;
    for i in 0..bits {
        let p = match kind {
            0 => (start + i) % w,
            1 => r.b(w as u64) as usize,
            _ => (start + 2 * i) % w,
        };
        m[k - 1 - p / 8] |= 1 << (p % 8);
    }
    m
}
fn count(k: &[u8]) -> Count {
    Count::from_be_bytes(Domain::new(k.len() * 8).unwrap(), k).unwrap()
}
fn main() {
    let rounds: u64 = std::env::args().nth(1).unwrap().parse().unwrap();
    let seed: u64 = std::env::args().nth(2).unwrap().parse().unwrap();
    let mut r = R(seed | 1);
    println!("seed {seed} rounds {rounds}");
    let widths = [
        1, 3, 7, 8, 9, 12, 13, 16, 17, 20, 24, 25, 31, 32, 32, 32, 33, 40, 47, 48, 56, 63, 64, 64,
        65, 72, 96, 127, 128, 129, 200, 256, 512, 1000, 1024,
    ];
    for it in 1..=rounds {
        let w = widths[r.b(widths.len() as u64) as usize];
        let tm = rnd_key(&mut r, w);
        let ma = mask(&mut r, w);
        let mb = if r.b(3) == 0 {
            ma.clone()
        } else {
            mask(&mut r, w)
        };
        let tb = if r.b(5) == 0 {
            rnd_key(&mut r, w)
        } else {
            tm.clone()
        };
        let sz = [0, 1, 2, 3, 20, 300, 3000];
        let na = sz[r.b(7) as usize];
        let nb = sz[r.b(7) as usize];
        let ea = [0, 0, 3, 10, 100][r.b(5) as usize];
        let eb = [0, 0, 3, 10, 100][r.b(5) as usize];
        let mut a = family(&mut r, w, &tm, &ma, na, ea);
        let mut b = family(&mut r, w, &tb, &mb, nb, eb);
        if r.b(2) == 0 {
            let v: Vec<_> = a
                .iter()
                .filter(|k| k[0] % 2 == 0 || k[k.len() - 1] % 3 == 0)
                .take(500)
                .cloned()
                .collect();
            b.extend(v);
        }
        // clip
        let mut d = Domain::new(w).unwrap();
        if r.b(3) == 0 {
            let mx = a.iter().chain(b.iter()).max().cloned();
            if let Some(m) = mx
                && let Ok(s) = d.address(&m).unwrap().successor_bytes()
            {
                d = Domain::with_len(w, Count::from_be_bytes(d, &s).unwrap()).unwrap();
                if r.b(2) == 0 {
                    a.retain(|k| k < &m);
                }
            }
        }
        let raw = |s: &BTreeSet<Vec<u8>>| s.iter().flatten().copied().collect::<Vec<u8>>();
        let build = |r: &mut R, s: &BTreeSet<Vec<u8>>| {
            let ls = [
                None,
                Some(Layout::Packed),
                Some(Layout::Projected),
                Some(Layout::MaskedList),
                Some(Layout::Dense),
                Some(Layout::MaskedExceptions),
                Some(Layout::DenseExceptions),
            ];
            let f = ls[r.b(7) as usize];
            let o = Options {
                force: f,
                max_bytes: 1 << 26,
                ..Default::default()
            };
            match AdaptiveSet::try_import(d, raw(s), o) {
                Ok((x, rep)) => {
                    assert!(rep.peak_bytes <= 1 << 26);
                    x
                }
                Err(e) => {
                    assert!(f.is_some());
                    assert_eq!(e.input, raw(s));
                    AdaptiveSet::from_sorted(d, e.input).unwrap()
                }
            }
        };
        let x = build(&mut r, &a);
        let y = build(&mut r, &b);
        let common = a.intersection(&b).count() as u64;
        let c: Count = common.into();
        let ctx = || {
            format!(
                "it {it} w {w} {:?} {:?} {} {}",
                x.layout(),
                y.layout(),
                a.len(),
                b.len()
            )
        };
        assert_eq!(x.overlap(&y).unwrap(), c, "{}", ctx());
        assert_eq!(y.overlap(&x).unwrap(), c, "{}", ctx());
        let sa = Set::from_sorted_bytes(d, raw(&a)).unwrap();
        let sb = Set::from_sorted_bytes(d, raw(&b)).unwrap();
        assert_eq!(x.intersection_count(&sb).unwrap(), c, "{}", ctx());
        assert_eq!(sa.intersection_count(&y).unwrap(), c, "{}", ctx());
        assert_eq!(sa.intersection_count(&sb).unwrap(), c, "{}", ctx());
        assert_eq!(
            x.intersection_count(&sb.complement()).unwrap(),
            (a.len() as u64 - common).into(),
            "{}",
            ctx()
        );
        assert_eq!(x.to_sorted_bytes(usize::MAX).unwrap(), raw(&a), "{}", ctx());
        assert!(x.iter().eq(a.iter().cloned()));
        let av: Vec<_> = a.iter().cloned().collect();
        for q in 0..12 {
            let k = if q % 3 == 0 && !av.is_empty() {
                av[r.b(av.len() as u64) as usize].clone()
            } else if q % 3 == 1 && !b.is_empty() {
                b.iter().next().unwrap().clone()
            } else {
                let z = rnd_key(&mut r, w);
                z.iter()
                    .zip(&ma)
                    .zip(&tm)
                    .map(|((z, m), t)| if q % 2 == 0 { *z } else { (z & m) | (t & !m) })
                    .collect()
            };
            if d.address(&k).is_err() {
                continue;
            }
            assert_eq!(x.contains_bytes(&k).unwrap(), a.contains(&k), "{}", ctx());
            let p = av.partition_point(|z| z < &k);
            assert_eq!(x.rank_bytes(&k).unwrap(), (p as u64).into(), "{}", ctx());
            assert!(
                x.members_from(count(&k))
                    .unwrap()
                    .take(5)
                    .eq(av[p..].iter().take(5).cloned()),
                "{}",
                ctx()
            );
            assert_eq!(x.select(p as u64), av.get(p).cloned(), "{}", ctx());
            if !av.is_empty() {
                let i = r.b(av.len() as u64);
                assert_eq!(x.select(i), Some(av[i as usize].clone()), "{}", ctx());
            }
        }
        if w == 32 && d == Domain::new(32).unwrap() {
            let u = |s: &BTreeSet<Vec<u8>>| {
                s.iter()
                    .map(|k| u32::from_be_bytes(k[..].try_into().unwrap()))
                    .collect::<Vec<_>>()
            };
            let p = x.prepare32().unwrap();
            let q = y.prepare32().unwrap();
            let q2 = Prepared32::new(&u(&b)).unwrap();
            assert_eq!(p.intersection_count(&q) as u64, common, "{}", ctx());
            assert_eq!(q2.intersection_count(&p) as u64, common);
            for k in u(&a).iter().take(50) {
                assert!(p.contains(*k));
                assert_eq!(
                    p.contains(k ^ 1),
                    a.contains((k ^ 1).to_be_bytes().as_slice())
                )
            }
        }
        // algebra with orders
        if a.len() <= 300 && b.len() <= 300 {
            let mut ord: Vec<usize> = (0..w).collect();
            for i in (1..w).rev() {
                ord.swap(i, r.b(i as u64 + 1) as usize)
            }
            let mk = |r: &mut R, s: &BTreeSet<Vec<u8>>| {
                let v: Vec<_> = s.iter().collect();
                match r.b(4) {
                    0 => Set::diagram(d, &v, Order::Natural),
                    1 => Set::diagram(d, &v, Order::Custom(&ord)),
                    2 if w % 2 == 0 => Set::diagram(d, &v, Order::Paired),
                    _ => Set::packed(d, &v),
                }
                .unwrap()
            };
            let mut p = mk(&mut r, &a);
            let q = mk(&mut r, &b);
            let mut am = a.clone();
            for k in b.iter().take(3) {
                p.toggle(k).unwrap();
                if !am.remove(k) {
                    am.insert(k.clone());
                }
            }
            assert_eq!(
                p.intersection_count(&q).unwrap(),
                (am.intersection(&b).count() as u64).into(),
                "{}",
                ctx()
            );
            let u = p.union(&q).unwrap();
            assert!(
                u.collect_members(d.all(), 10000)
                    .unwrap()
                    .into_iter()
                    .eq(am.union(&b).cloned()),
                "{}",
                ctx()
            );
            let rule = Set::symbolic(
                d,
                [Rule::OddParity, Rule::Bit(r.b(w as u64) as usize)][r.b(2) as usize],
                [Order::Natural, Order::Custom(&ord)][r.b(2) as usize],
            )
            .unwrap();
            let z = rule.symmetric_difference(&p).unwrap();
            let back = z.symmetric_difference(&rule);
            if let Ok(back) = back {
                assert_eq!(back.cardinality(), &(am.len() as u64).into(), "{}", ctx());
                let i = z.intersection(&p).unwrap();
                let exp = am
                    .iter()
                    .filter(|k| !rule.contains_bytes(k).unwrap())
                    .count() as u64;
                assert_eq!(i.cardinality(), &exp.into(), "{}", ctx());
                let rk = z.count_below(d.length()).unwrap();
                assert_eq!(&rk, z.cardinality());
                if let Some(k) = z.select(r.b(5000)) {
                    let rr = z.rank_bytes(&k).unwrap();
                    assert_eq!(z.select(rr), Some(k));
                }
                let enc = snapshot::encode(&z, Default::default()).unwrap();
                let dec = snapshot::decode(&enc, Default::default()).unwrap();
                assert_eq!(snapshot::encode(&dec, Default::default()).unwrap(), enc);
                assert_eq!(
                    dec.symmetric_difference(&z).unwrap().cardinality(),
                    &0.into()
                );
                // mutate with fixed crc: never panics, canonical re-encode compare
                for _ in 0..20 {
                    let mut m = enc.clone();
                    let e = m.len() - 4;
                    for _ in 0..1 + r.b(3) {
                        let i = r.b(e as u64) as usize;
                        m[i] ^= 1 << r.b(8);
                    }
                    let crc = crc32fast::hash(&m[..e]).to_be_bytes();
                    m[e..].copy_from_slice(&crc);
                    if let Ok(s) = snapshot::decode(&m, Default::default()) {
                        let _ = s.select(0);
                        let _ = s.count_below(0);
                        assert!(s.cardinality() <= &s.domain().length());
                        if let Some(k) = s.select(1) {
                            assert_eq!(s.rank_bytes(&k).unwrap(), 1.into())
                        }
                        let e2 = snapshot::encode(&s, Default::default()).unwrap();
                        if e2 != m {
                            let s2 = snapshot::decode(&e2, Default::default()).unwrap();
                            assert_eq!(s2.cardinality(), s.cardinality());
                        }
                    }
                }
            }
        }
    }
    println!("ok {rounds}");
}
