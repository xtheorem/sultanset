"""Compare two matched run.py outputs. Optionally summarize energy.ps1."""
import argparse
import csv
from statistics import median

from summary import read


def energy(path):
    runs = {}
    with open(path, encoding='utf-8-sig', newline='') as f:
        for row in csv.DictReader(f):
            turn = int(row['turn'])
            arm = row['arm']
            ns = int(row['ns'])
            elapsed = float(row['wall_us']) * 1000
            rounds = int(row['rounds'])
            joules = (int(row['end_pWh']) - int(row['start_pWh'])) * 3.6e-9
            if not (0 < ns <= elapsed and joules > 0 and rounds > 0) or (turn, arm) in runs:
                raise ValueError('bad worker or energy sample')
            runs[turn, arm] = rounds, ns / rounds / 1000, joules
    if set(runs) != {(i, a) for i in range(8) for a in ('prepared', 'croaring')}:
        raise ValueError('expected eight paired samples')
    if len({r[0] for r in runs.values()}) != 1:
        raise ValueError('unequal work')
    for arm in ['prepared', 'croaring']:
        rounds, times, costs = zip(*(runs[i, arm] for i in range(8)))
        print(arm, rounds[0], 'rounds of 80, median us per round', round(median(times), 3),
              'package J per batch (min, median, max)',
              *(round(f(costs), 2) for f in (min, median, max)))
    ratios = [runs[i, 'prepared'][2] / runs[i, 'croaring'][2] for i in range(8)]
    print('paired package ratios', *(round(r, 3) for r in ratios))


def compare(before, after):
    base, left = read(before)
    cases, right = read(after)
    if left.keys() != right.keys():
        raise ValueError('different cases')
    for k in cases:
        if any(left[k][field] != right[k][field]
               for field in ['n', 'm', 'common', 'sha256', 'adaptive_a', 'adaptive_b']):
            raise ValueError(f'different inputs or adaptive sizes for {k}')
    groups = sorted({k[0] for k in cases})
    if 'census-income' in groups:
        groups.append('both census')
    if 'jitter' in groups:
        # The first two pairs use bitmap blocks. Pair 1 alone can
        # reverse the overall ranking of the other nine pairs.
        groups.append('sparse jitter')
    for group in groups:
        keys = [k for k in cases if k[0] == group or
                (group == 'both census' and k[0].startswith('census')) or
                (group == 'sparse jitter' and k[0] == 'jitter' and 2 <= k[1] <= 9)]
        if not keys:
            raise ValueError(f'no pairs for {group}')

        def size(data):
            return sum(int(data[k][field]) for k in keys for field in ('a_bytes', 'b_bytes'))

        def time(data, arm):
            return sum(data[k][arm] for k in keys) / 1000

        print(group, len(keys), 'retained bytes', size(left), 'to', size(right))
        for data in (base, cases):
            print(' '.join(f'{a}={time(data, a):.3f}' for a in (
                'prepared', 'croaring', 'runs', 'roaring', 'adaptive', 'convert_count',
                'build_prepared', 'build_croaring')),
                'wins', sum(data[k]['prepared'] < data[k]['croaring'] for k in keys))
        saving = time(cases, 'adaptive') - time(cases, 'prepared')
        conversion = time(cases, 'convert_count') - time(cases, 'prepared')
        if saving > 0:
            print('estimated reuse threshold', round(conversion / saving, 2))


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('before')
    parser.add_argument('after')
    parser.add_argument('--energy')
    args = parser.parse_args()
    compare(args.before, args.after)
    if args.energy:
        energy(args.energy)
