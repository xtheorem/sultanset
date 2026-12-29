"""Matched comparisons for full 32-bit unsigned domains. No downloads."""
import argparse
import csv
import hashlib
import io
import json
import os
from pathlib import Path
import random
import secrets
from statistics import median
import subprocess
import sys
import tempfile
import unicodedata as ud
import zipfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]

CORPUS = {
    'census-income': 'dee51384493553b393d0fb50d0d6db9d41c7292dbc54b6a34fd3cfd5413a2326',
    'census1881': '68f4dc3a7cea6821d9cd844e027f313b5c0089c2252a3b689c0f6949e5d3c9a3',
}

def real(root, name, i):
    archive = (root / (name + '.zip')).read_bytes()
    assert hashlib.sha256(archive).hexdigest() == CORPUS[name]
    with zipfile.ZipFile(io.BytesIO(archive)) as z:
        return [list(map(int, z.read(f'{name}.csv{j}.txt').strip().split(b',')))
                for j in (2*i, 2*i+1)]


def fixtures(folder, start, stop):
    for name in CORPUS:
        for i in range(start, stop):
            a, b = real(folder, name, i)
            yield name, i, a, b
    if start == 0:
        # Deterministic negative controls, spanning one or many prefixes.
        for i, (a,b) in enumerate([
            ([], [0]), ([1], [1]), ([0, 2**32-1], [2**32-1]),
            (range(65536), range(30000,100000)),
            (range(0,65536,2),range(1,65536,2)),
            (range(0,2**32,65536),range(1,2**32,65536)),
            (range(0,2**32,65536),range(0,2**32,131072)),
            (range(0,2**20,7),range(0,2**20,13)),
            (range(0,2**20,257),range(0,2**20,263)),
            (range(2**32-65536,2**32),range(2**32-4096,2**32)),
        ]):
            yield 'controls', i, list(a), list(b)


def challenge(seed):
    # Fixed property intersections, independent of the census records.
    if ud.unidata_version != "15.1.0":
        raise RuntimeError("use Python 3.13 with Unicode 15.1.0")
    props = {key: [] for key in "L M N P S Lu Ll Nd rtl wide dec comb".split()}
    for n in range(0x110000):
        ch = chr(n)
        cat = ud.category(ch)
        if cat[0] in props:
            props[cat[0]].append(n)
        if cat in props:
            props[cat].append(n)
        if ud.bidirectional(ch) in ("R", "AL"):
            props["rtl"].append(n)
        if cat != "Cn" and ud.east_asian_width(ch) in ("W", "F"):
            props["wide"].append(n)
        if ud.decomposition(ch):
            props["dec"].append(n)
        if ud.combining(ch):
            props["comb"].append(n)
    for i, pair in enumerate(("L wide", "Lu Ll", "Ll dec", "N Nd", "M comb",
                              "P rtl", "S wide", "L rtl", "L dec", "Nd wide")):
        left, right = pair.split()
        yield "unicode", i, props[left], props[right]

    rng = random.Random(seed)
    for i, step in enumerate((7, 13, 63, 64, 65, 128, 192, 251, 257, 509)):
        # Same rough spacing as regular inputs, independent local jitter.
        def jitter(s):
            return [x + rng.randrange(s) for x in range(0, 2**20 - s, s)]
        yield "jitter", i, jitter(step), jitter(step + 6)
    for i, bits in enumerate((16, 17, 18, 19, 20, 22, 24, 26, 28, 32)):
        universe = range(2**bits)
        left = rng.sample(universe, 8192)
        right = rng.sample(universe, 8192)
        yield "scatter", i, sorted(left), sorted(set(right + left[:512]))
    for i, s in enumerate((1, 2, 5, 7, 32, 63, 64, 65, 257, 513)):
        left = list(range(13, 2**18, s))
        right = left.copy()
        del right[len(right)//2]
        yield "punctured", i, left, right


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument('output', type=Path)
    ap.add_argument('--start', type=int, default=0)
    ap.add_argument('--stop', type=int, default=20)
    ap.add_argument('--native', action='store_true')
    ap.add_argument('--simd', action='store_true', help='enable runtime CPU dispatch')
    ap.add_argument('--i686', action='store_true', help='32-bit MSVC build on Windows')
    ap.add_argument('--challenge', action='store_true')
    ap.add_argument('--seed', type=int)
    ap.add_argument('--source', type=Path, default=ROOT)
    args = ap.parse_args()
    if not __debug__ or args.output.exists() or not 0 <= args.start < args.stop <= 100:
        ap.error('use assertions, a fresh output and a valid pair interval')
    if any(k.endswith('RUSTFLAGS') or k.startswith(('CC_', 'CFLAGS_')) or
           k in ('RUSTC_WRAPPER', 'RUSTC_WORKSPACE_WRAPPER', 'ROARING_ARCH',
                 'CC', 'CFLAGS', 'CL', '_CL_', 'TARGET_CC', 'TARGET_CFLAGS')
           for k in os.environ):
        ap.error('clear inherited compiler flags and wrappers')
    if args.seed is not None and not args.challenge:
        ap.error('--seed requires --challenge')
    if args.challenge and (args.start != 0 or args.stop != 20):
        ap.error('pair intervals apply to census runs only')
    if args.i686 and (os.name != 'nt' or args.native):
        ap.error('--i686 requires portable Windows mode')
    args.output.parent.mkdir(parents=True, exist_ok=True)
    profile = 'native' if args.native else 'portable'
    env = os.environ.copy()
    if args.native:
        env['RUSTFLAGS'] = '-Ctarget-cpu=native'
    flags = []
    if args.i686:
        profile = 'i686-pc-windows-msvc'
        flags = ['--target', profile]
    build_dir = profile
    if args.simd:
        flags += ['--features', 'simd']
        build_dir += '-simd'
    target = args.source.resolve() / 'target/m81' / build_dir
    subprocess.run(['cargo','build','--locked','--offline','--release','-j2',
                    '--bin','prepared32-trial',*flags,
                    '--target-dir',target], cwd=args.source/'experiments/prepared32', env=env, check=True)
    if args.i686:
        target = target / profile
    profile = build_dir
    exe = target / 'release' / ('prepared32-trial.exe' if os.name == 'nt' else 'prepared32-trial')
    if args.challenge:
        seed = args.seed if args.seed is not None else secrets.randbits(64)
        with args.output.with_suffix('.json').open('x') as meta:
            print(json.dumps(dict(seed=str(seed), python=sys.version.split()[0],
                                  unicode=ud.unidata_version)), file=meta)
        cases = challenge(seed)
    else:
        cases = fixtures(ROOT/'target/real-020', args.start, args.stop)
    with tempfile.TemporaryDirectory() as work, args.output.open('x', newline='') as out:
        writer = csv.writer(out,lineterminator='\n')
        writer.writerow('profile family pair n m common sha256 a_bytes b_bytes adaptive_a adaptive_b c_payload runs_payload arm median_ns'.split()
                        + [f'ns{i}' for i in range(11)])
        for family, i, a, b in cases:
            digest = hashlib.sha256()
            for name, keys in [('a',a),('b',b)]:
                assert sorted(set(keys)) == keys
                buf = b''.join(x.to_bytes(4,'big') for x in keys)
                digest.update(buf)
                (Path(work)/name).write_bytes(buf)
            expected = len(set(a).intersection(b))
            rows = subprocess.check_output([exe,str(expected)],cwd=work,text=True).splitlines()
            assert len(rows)==13
            for row in rows[1:]:
                label,*samples = row.split()
                assert len(samples)==11
                writer.writerow([profile,family,i,len(a),len(b),expected,digest.hexdigest(),*rows[0].split(),
                                 label,median(map(float,samples)),*samples])
            out.flush()


if __name__ == '__main__':
    main()
