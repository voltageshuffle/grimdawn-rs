"""Names the hook's sheet captures and compares them with our sheets (docs/parity.md).

Game rows: page 1 by fixed page-object offset, pages 2/3 by the label text stored 32 bytes before each value.
`field_map.json` maps each of our sheet fields to one game row key. `learn` rebuilds it from readings of saves known to
match: a field maps to the key whose text equals ours in every one (needed after a game update moves page 1 offsets).
`compare` lists, per save, every field whose game text differs from ours, plus the exact (`raw`) attribute checks.

  python3 hookcompare.py compare [ids...]     readings in <work>/real, our sheets in <work>/out (config.py)
  python3 hookcompare.py learn ids...         rewrites field_map.json
"""
import json, os, re, struct, sys
from collections import Counter, defaultdict
import config

NUM = re.compile(r'^[-+ 0-9.%,N/A^rb]*$')
MAP = os.path.join(config.HERE, 'field_map.json')  # our field -> 'p1@<offset>' / 'p<N>:<label>'


def norm(v):
    return str(v).replace(' ', '').strip()


def game_rows(d):
    """{key: text}; key = 'p1@<offset>' on page 1, 'p<page>:<label>' (first occurrence) on pages 2/3."""
    by = {(p, o): t for p, o, t in d['sheet']['text']}
    rows = {}
    for (p, o), t in sorted(by.items()):
        if p == 0:
            rows[f'p1@{o}'] = t
            continue
        lab = by.get((p, o - 32))
        if lab is not None and not NUM.match(lab) and NUM.match(t.replace('-', ' ')):
            rows.setdefault(f'p{p + 1}:{lab}', t)
    return rows


def f32(h):
    return struct.unpack('<f', struct.pack('<I', int(h, 16)))[0]


def learn(rdir, ids, ours_dir):
    agree, tot = defaultdict(Counter), Counter()
    for sid in ids:
        try:
            d = json.load(open(f'{rdir}/{sid}.json'))
            ours = json.load(open(f'{ours_dir}/{sid}.json'))['A']
        except FileNotFoundError:
            continue
        if 'sheet' not in d:
            continue
        rows = game_rows(d)
        inv = defaultdict(list)
        for k, t in rows.items():
            inv[norm(t)].append(k)
        for f, v in ours.items():
            tot[f] += 1
            for k in inv.get(norm(v), ()):
                agree[f][k] += 1
    m, unresolved = {}, []
    for f, n in tot.items():
        full = [k for k, c in agree[f].items() if c == n]
        if len(full) == 1:
            m[f] = full[0]
        else:
            unresolved.append((f, n, full[:6]))
    return m, unresolved


def compare(rdir, ours_dir, ids, m):
    report = {}
    for sid in ids:
        try:
            d = json.load(open(f'{rdir}/{sid}.json'))
            ours = json.load(open(f'{ours_dir}/{sid}.json'))
        except FileNotFoundError:
            continue
        if 'sheet' not in d:
            report[sid] = {'error': d.get('error')}
            continue
        rows, A = game_rows(d), ours['A']
        diffs = [(f, A[f], rows.get(k)) for f, k in m.items() if f in A and rows.get(k) is not None and norm(rows[k]) != norm(A[f])]
        unmapped = [f for f in A if f not in m]
        raw = d.get('raw') or {}
        exact = []
        vals = {}
        if raw.get('attr'):
            for f, i in (('StrengthNumber', 1), ('DexterityNumber', 2), ('IntelligenceNumber', 3), ('LifeNumber', 4), ('ManaNumber', 5)):
                vals[f] = f32(raw['attr'][i])
        for f, key in (('OffensiveAbilityNumber', 'oa'), ('DefensiveAbilityNumber', 'da')):
            if key in raw:
                vals[f] = f32(raw[key])
        for f, g in vals.items():
            if f in A:
                if int(g) != int(float(norm(A[f]).split('/')[0])):
                    exact.append((f, A[f], g))
        report[sid] = {'diffs': diffs, 'exact': exact, 'unmapped': unmapped}
    return report


if __name__ == '__main__':
    cmd, ids = sys.argv[1], sys.argv[2:]
    if cmd == 'learn':
        m, un = learn(config.REAL, ids, config.OUT)
        json.dump(m, open(MAP, 'w'), indent=1, sort_keys=True)
        print('mapped', len(m), 'unresolved', len(un))
        for u in un:
            print('  ', u)
    else:
        ids = ids or sorted(f[:-5] for f in os.listdir(config.REAL) if f.endswith('.json'))
        rep = compare(config.REAL, config.OUT, ids, json.load(open(MAP)))
        for sid, r in rep.items():
            if 'error' in r:
                print(sid, 'ERROR', r['error']); continue
            if r['diffs'] or r['exact']:
                print(sid, 'diffs', r['diffs'], 'exact', r['exact'])
        clean = sum(1 for r in rep.values() if not r.get('diffs') and not r.get('exact') and 'error' not in r)
        print('saves', len(rep), 'clean', clean)
        sys.exit(0 if clean == len(rep) else 1)
