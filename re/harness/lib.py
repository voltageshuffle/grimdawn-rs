"""Spec-author helpers over the tables `real_saves::export_tables` writes to `<work>/db` (docs/parity.md)."""
import re, os
import config


def _load_items():
    """`items.tsv`: name, class, name tag, `key=v1,v2;...` (non-zero values). {name: (class, tag, {key: text})}."""
    rows = {}
    for line in open(os.path.join(config.DB, 'items.tsv'), encoding='utf-8'):
        name, klass, tag, fields = line.rstrip('\n').split('\t', 3)
        rows[name] = (klass, tag, dict(kv.split('=', 1) for kv in fields.split(';') if '=' in kv))
    return rows


ROWS = _load_items()
SK = [l.rstrip('\n').split('\t') for l in open(os.path.join(config.DB, 'skills.tsv'), encoding='utf-8')]


def f(name, key, default=0.0):
    c, t, d = ROWS[name]
    try:
        return float(d.get(key, default))
    except ValueError:
        return default


def has(name, key):
    return key in ROWS[name][2] or key + 'Min' in ROWS[name][2]


def val(name, key):
    """Value of a stat key (Max of a Min/Max pair counts; plain otherwise)."""
    d = ROWS[name][2]
    for k in (key, key + 'Max', key + 'Min'):
        if k in d:
            try:
                return float(d[k].split(',')[0])
            except ValueError:
                pass
    return 0.0


def cls(name):
    return ROWS[name][0]


def req(name):
    d = ROWS[name][2]
    g = lambda k: int(float(d.get(k, 0)))
    return g('levelRequirement'), g('strengthRequirement'), g('dexterityRequirement'), g('intelligenceRequirement')


def affixes(kind):
    """kind: prefix | suffix | relicbonus."""
    sub = {'prefix': 'lootaffixes/prefix/', 'suffix': 'lootaffixes/suffix/', 'relicbonus': 'lootaffixes/completionrelics/'}[kind]
    return [n for n in ROWS if sub in n and ROWS[n][0] == 'LootRandomizer']


def best(names, key, n=1, maxlevel=100, nokeys=()):
    """The n records with the biggest value of `key`, level requirement <= maxlevel, none of `nokeys` present."""
    c = [x for x in names if val(x, key) != 0 and req(x)[0] <= maxlevel and not any(has(x, k) for k in nokeys)]
    c.sort(key=lambda x: (-abs(val(x, key)), x))
    return c[:n]


def items(klass, plain=True, maxlevel=100, prefix='records/items/gear'):
    out = []
    for n, (c, t, d) in ROWS.items():
        if c == klass and n.startswith(prefix) and req(n)[0] <= maxlevel:
            if plain and d.get('itemClassification') != 'Common':
                continue
            out.append(n)
    return sorted(out)


class Spec:
    def __init__(self):
        self.saves = []

    def save(self, sid, level, phys=50, cun=50, spi=50, note=''):
        self.cur = dict(id=sid, level=level, a=(phys, cun, spi), eq=[], sk=[], dev=[], note=note, diff=2)
        self.saves.append(self.cur)
        return self.cur

    def eq(self, slot, base, pre='-', suf='-', comp='-', aug='-', bonus='-', seed=1):
        if base is None:
            return
        assert slot in ('head amulet chest legs feet hands ring1 ring2 waist shoulders medal relic weapon1 weapon2'.split()), slot
        for r in (base, pre, suf, comp, aug, bonus):
            assert r == '-' or r in ROWS, r
        self.cur['eq'].append((slot, base, pre, suf, comp, aug, bonus, seed))

    def skill(self, rec, level):
        self.cur['sk'].append((rec, level))

    def dev(self, rec):
        self.cur['dev'].append(rec)

    def text(self):
        out = []
        for s in self.saves:
            out.append('SAVE\t%s\t%d\t%s\t%s\t%s' % ((s['id'], s['level']) + tuple(str(x) for x in s['a'])))
            for e in s['eq']:
                out.append('EQ\t' + '\t'.join(str(x) for x in e))
            for r, l in s['sk']:
                out.append('SK\t%s\t%d' % (r, l))
            for d in s['dev']:
                out.append('DEV\t' + d)
            out.append('DIFF\t%d' % s['diff'])
        return '\n'.join(out) + '\n'


# ---------------------------------------------------------------------------------------------------------------
STAT_RE = re.compile(r'^(offensive|defensive|character|retaliation|skillCooldown|skillMana|skillProjectile|skillCombo|augment|racial|conversion|blockAbsorption|petBonus)')
SKIP_RE = re.compile(r'(Tag|Sound|Effect|Name\d*|Sound3D|SoundWater|SkillLevel\d*|MasteryLevel\d*|Chance)$')
SLOT_CLASS = {
    'head': 'ArmorProtective_Head', 'chest': 'ArmorProtective_Chest', 'legs': 'ArmorProtective_Legs',
    'feet': 'ArmorProtective_Feet', 'hands': 'ArmorProtective_Hands', 'waist': 'ArmorProtective_Waist',
    'shoulders': 'ArmorProtective_Shoulders', 'amulet': 'ArmorJewelry_Amulet', 'ring1': 'ArmorJewelry_Ring',
    'ring2': 'ArmorJewelry_Ring', 'medal': 'ArmorJewelry_Medal',
}
BODY = ['head', 'chest', 'legs', 'feet', 'hands', 'waist', 'shoulders', 'amulet', 'ring1', 'ring2', 'medal']


def stat_keys(name):
    out = set()
    for k in ROWS[name][2]:
        b = re.sub(r'(Min|Max)$', '', k) if k not in ('characterAttackSpeedMaxModifier', 'characterRunSpeedMaxModifier', 'characterSpellCastSpeedMaxModifier') else k
        if STAT_RE.match(b) and not SKIP_RE.search(b) and b not in ('conversionInType', 'conversionOutType', 'conversionPercentage'):
            out.add(b)
    return out


def fixed(klass, key=None, maxlevel=100, kinds=('Rare', 'Epic', 'Legendary'), prefix='records/items/gear'):
    """Fixed-stat items of a class, purest first (fewest stat keys), then biggest value of `key`."""
    out = []
    for n, (c, t, d) in ROWS.items():
        if c != klass or not n.startswith(prefix) or d.get('itemClassification') not in kinds:
            continue
        if req(n)[0] > maxlevel or any(k.startswith('lootRandomizer') for k in d):
            continue
        if key and val(n, key) == 0:
            continue
        out.append(n)
    out.sort(key=lambda n: (len(stat_keys(n)), -abs(val(n, key)) if key else 0, n))
    return out


def best_valued(klass, key, maxlevel=100, kinds=('Rare', 'Epic', 'Legendary'), maxkeys=99):
    c = [n for n in fixed(klass, key, maxlevel, kinds) if len(stat_keys(n)) <= maxkeys]
    c.sort(key=lambda n: (-abs(val(n, key)), len(stat_keys(n)), n))
    return c


def assign(keys, slots=BODY, maxkeys=4, used=None, kinds=('Rare', 'Epic', 'Legendary')):
    """Greedy: for every key the free slot whose best item has the biggest value. Returns {slot: (base, prefix, suffix)}.
    Falls back to wider item pools, finally to an affix on a plain base item (random-roll dependent: reported)."""
    used = set() if used is None else used
    got = {}
    ALL = ('Common', 'Magical', 'Rare', 'Epic', 'Legendary')
    for key in keys:
        best_c = None
        for mk, kd in ((maxkeys, kinds), (40, kinds), (40, ALL)):
            for sl in slots:
                if sl in got:
                    continue
                for n in best_valued(SLOT_CLASS[sl], key, kinds=kd, maxkeys=mk):
                    if n in used:
                        continue
                    v = abs(val(n, key))
                    if best_c is None or v > best_c[0]:
                        best_c = (v, sl, (n, '-', '-'))
                    break
            if best_c:
                break
        if not best_c:
            for kind in ('prefix', 'suffix'):
                for a in best(affixes(kind), key, 3):
                    for sl in slots:
                        if sl not in got:
                            best_c = (abs(val(a, key)), sl, (plain(SLOT_CLASS[sl]), a if kind == 'prefix' else '-', a if kind == 'suffix' else '-'))
                            break
                    if best_c:
                        break
                if best_c:
                    print('   affix fallback for', key, best_c[1])
                    break
        if best_c:
            got[best_c[1]] = best_c[2]
            used.add(best_c[2][0])
        else:
            print('   no item for', key)
    return got


def plain(klass, slot_hint=None, lvl=100):
    """Highest-armour plain (Common) armour piece of a class with the lowest requirements."""
    c = [n for n in items(klass) if req(n)[0] <= lvl]
    c.sort(key=lambda n: (-f(n, 'defensiveProtection'), n))
    return c[0]


