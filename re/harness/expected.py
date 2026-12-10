#!/usr/bin/env python3
"""Writes the real-game parity cases (docs/parity.md) to `<work>/expected_cases.tsv`.

Per case (save id): the character from the spec (level, difficulty, attributes as generated, items, skills,
devotions) and the real game's values from its reading: every sheet row of `field_map.json` that our sheet for the
save (`<work>/out`) has (text without spaces), and the exact attributes / life / energy / OA / DA. Rows where our
sheet differs are still written with the game's value (and listed): the test then fails on them until the rules
are fixed. Rows that depend on attack animation timing (DPS, attacks per second) are left out. Then run the
`real_saves::expected` tool on it.

  python3 expected.py [ids...]     (default: CASES)
"""
import json, os, sys
import config
import hookcompare as hc

# Small characters that together cover attributes, weapons (dual wield, ranged), resistances, chance-gated damage,
# class passives and rolled items.
CASES = ['P01_attrs_L100', 'P03_weapons_dualwield', 'P04_weapons_ranged', 'P08_resists_cc', 'P11b_chance_gated',
         'P16a_class_passives', 'P18_random_rolls']
ANIMATION_ROWS = {'DPSNumber'}


def specs():
    out, cur = {}, None
    for line in open(config.SPEC):
        f = line.rstrip('\n').split('\t')
        if f[0] == 'SAVE':
            cur = out[f[1]] = {'level': int(f[2]), 'diff': 2, 'eq': [], 'sk': [], 'dev': []}
        elif f[0] == 'EQ':
            cur['eq'].append(f[1:9])
        elif f[0] == 'SK':
            cur['sk'].append((f[1], int(f[2])))
        elif f[0] == 'DEV':
            cur['dev'].append(f[1])
        elif f[0] == 'DIFF':
            cur['diff'] = int(f[1])
    return out


def main(ids):
    sp = specs()
    fmap = json.load(open(hc.MAP))
    lines = []
    for sid in ids:
        s = sp[sid]
        ours = json.load(open(os.path.join(config.OUT, f'{sid}.json')))
        reading = json.load(open(os.path.join(config.REAL, f'{sid}.json')))
        game = hc.game_rows(reading)
        a = ours['attrs']
        lines.append('\t'.join(map(str, ['CASE', sid, s['level'], s['diff'], a[0], a[1], a[2]])))
        lines += ['\t'.join(['ITEM'] + e) for e in s['eq']]
        lines += [f'SKILL\t{n}\t{l}' for n, l in s['sk']] + [f'SKILL\t{d}\t1' for d in s['dev']]
        rows = 0
        for field, key in sorted(fmap.items()):
            if field in ANIMATION_ROWS or 'PerSec' in field or key not in game or field not in ours['A']:
                continue
            g = hc.norm(game[key])
            if g != hc.norm(ours['A'][field]):
                print(f'{sid} {field}: ours {ours["A"][field]!r}, game {g!r} (pinned: the test fails until fixed)')
            lines.append(f'EXPECT\t{field}\t{g}')
            rows += 1
        raw = reading['raw']
        for name, h in [('physique', raw['attr'][1]), ('cunning', raw['attr'][2]), ('spirit', raw['attr'][3]),
                        ('life', raw['attr'][4]), ('energy', raw['attr'][5]), ('oa', raw['oa']), ('da', raw['da'])]:
            lines.append(f'EXACT\t{name}\t{hc.f32(h)!r}')
        print(sid, 'rows', rows)
    out = os.path.join(config.WORK, 'expected_cases.tsv')
    open(out, 'w').write('\n'.join(lines) + '\n')
    print('wrote', out)


if __name__ == '__main__':
    main(sys.argv[1:] or CASES)
