#!/usr/bin/env python3
"""Builds `<work>/spec.txt`, the real-game check saves `real_saves::generate` builds (docs/parity.md)."""
import os, random
import config
from lib import (BODY, ROWS, SK, SLOT_CLASS, Spec, affixes, assign, best_valued, cls, f, fixed, items, plain, req,
                 stat_keys, val)

S = Spec()


def wpn(klass, speed):
    c = [n for n in items(klass) if abs(f(n, 'characterBaseAttackSpeed') - speed) < 1e-6 and req(n)[0] == 0]
    assert c, (klass, speed)
    c.sort(key=lambda n: (sum(req(n)[1:]), n))
    return c[0]


# ---- P00: canary: the smallest possible character --------------------------------------------------------------
S.save('P00_canary_L1', 1, 50, 50, 50, 'level 1, 50/50/50, nothing equipped, Normal difficulty')
S.cur['diff'] = 0

# ---- P01: attributes / level scaling, unarmed ------------------------------------------------------------------
S.save('P01_attrs_L100', 100, 674, 450, 250, 'level 100, physique 674 cunning 450 spirit 250, nothing equipped')

S.save('P01b_attrs_L100_elite', 100, 674, 450, 250, 'same character as P01 on Elite difficulty (resistance penalty row by row)')
S.cur['diff'] = 1
S.save('P01c_L50_normal', 50, 242, 146, 90, 'level 50, 242/146/90, Normal difficulty, nothing equipped')
S.cur['diff'] = 0

# ---- P02..P05: plain weapons: attack speed and weapon damage by weapon class --------------------------------------------
A = (-1, -1, -1)  # auto: what the items need
S.save('P02_weapons_1h_shield_focus', 100, *A, '1h sword + shield')
S.eq('weapon1', wpn('WeaponMelee_Sword', 0.01))
S.eq('weapon2', items('WeaponArmor_Shield')[0])

S.save('P03_weapons_dualwield', 100, *A, 'dagger + dagger')
S.eq('weapon1', wpn('WeaponMelee_Dagger', -0.02))
S.eq('weapon2', wpn('WeaponMelee_Dagger', -0.02))
S.skill('records/skills/playerclass04/_classtraining_class04.dbr', 1)
S.skill('records/skills/playerclass04/wpattack0.dbr', 1)

S.save('P04_weapons_ranged', 100, *A, 'pistol + pistol')
S.eq('weapon1', wpn('WeaponHunting_Ranged1h', -0.05))
S.eq('weapon2', wpn('WeaponHunting_Ranged1h', -0.12))
S.skill('records/skills/playerclass07/_classtraining_class07.dbr', 1)
S.skill('records/skills/playerclass07/passive01.dbr', 1)

S.save('P05_weapons_2h', 100, *A, '2h sword')
S.eq('weapon1', wpn('WeaponMelee_Sword2h', -0.16))


def hands(slot_main='weapon1', slot_off='weapon2', main=None, off=None):
    S.eq(slot_main, main or wpn('WeaponMelee_Sword', 0.01))
    if off:
        S.eq(slot_off, off)


def body(keys, slots=BODY, maxkeys=6, used=None, kinds=('Rare', 'Epic', 'Legendary')):
    got = assign(keys, slots=slots, maxkeys=maxkeys, used=used, kinds=kinds)
    for sl, (b, p, s_) in got.items():
        S.eq(sl, b, p, s_)
    return got


# ---- P06: character-page rows (speeds, crit, regen, healing, experience, light, cooldown / energy cost) -------------------
S.save('P06_character_rows', 100, *A, 'speeds, crit damage, healing, regen, absorption, experience, cooldown / cost reduction')
used = set()
body(['characterAttackSpeedModifier', 'characterSpellCastSpeedModifier', 'characterRunSpeedModifier',
      'characterTotalSpeedModifier', 'offensiveCritDamageModifier', 'characterHealIncreasePercent',
      'characterLifeRegen', 'characterManaRegen', 'skillCooldownReduction', 'skillManaCostReduction',
      'characterEnergyAbsorptionPercent'], maxkeys=9, used=used)
hands(main=wpn('WeaponMelee_Sword', 0.01))

# ---- P07: elemental / physical / DoT resistances incl. the cap (80 + max resist) -----------------------------------------
S.save('P07_resists_caps', 100, *A, 'resistances: several items past the 80% cap, max-resist items, all-resist items')
body(['defensiveFire'] * 3 + ['defensiveCold'] * 2 + ['defensiveLightning', 'defensivePoison', 'defensivePierce',
      'defensiveBleeding', 'defensiveLife', 'defensiveAether', 'defensiveChaos', 'defensivePhysical',
      'defensiveElementalResistance', 'defensiveFireMaxResist', 'defensiveAllMaxResist', 'defensiveColdMaxResist'], maxkeys=9)
hands()

# ---- P08: crowd-control / leech / slow / reflect resistances ---------------------------------------------------------------
S.save('P08_resists_cc', 100, *A, 'stun, freeze, petrify, disruption, trap, leech, slow, reflect resistances')
body(['defensiveStun'] * 2 + ['defensiveFreeze'] * 2 + ['defensivePetrify', 'defensiveDisruption', 'defensiveTrap',
      'defensiveSlowLifeLeach', 'defensiveSlowManaLeach', 'defensiveTotalSpeedResistance',
      'defensiveTotalSpeedResistance', 'defensivePercentReflectionResistance'], maxkeys=9)
hands()

# ---- P09: armour / absorption / DA / block / dodge / deflect ----------------------------------------------------------------
S.save('P09_defense', 100, *A, 'armour, armour modifiers, DA, block (shield), dodge, deflect, absorption')
body(['characterDefensiveAbility', 'characterDefensiveAbilityModifier', 'characterDodgePercent',
      'characterDeflectProjectile', 'defensiveProtectionModifier', 'defensiveAbsorptionModifier'],
     slots=['amulet', 'ring1', 'ring2', 'medal', 'head', 'chest'], maxkeys=9)
for sl in ['legs', 'feet', 'hands', 'waist', 'shoulders']:
    S.eq(sl, plain(SLOT_CLASS[sl]))
S.eq('weapon1', wpn('WeaponMelee_Sword', 0.01))
S.eq('weapon2', best_valued('WeaponArmor_Shield', 'defensiveBlockModifier', maxkeys=8)[0])

# ---- P10: retaliation ------------------------------------------------------------------------------------------------------
S.save('P10_retaliation', 100, *A, 'retaliation damage (flat and %): all types')
body(['retaliationPhysical', 'retaliationFire', 'retaliationCold', 'retaliationLightning', 'retaliationPoison',
      'retaliationLife', 'retaliationAether', 'retaliationTotalDamageModifier', 'retaliationPhysicalModifier',
      'retaliationFireModifier', 'retaliationSlowAttackSpeed'], maxkeys=9)
hands()

# ---- P11: flat damage + modifiers (physical / pierce / elemental / vitality / aether / chaos) -----------------------------
# Attributes pinned to the values the real game derives from the items' requirements.
S.save('P11_damage_hit', 100, 1042, 186, 386, 'flat hit damage and % modifiers of every hit type (weapon + accessories)')
body(['offensiveBonusPhysical', 'offensivePierce', 'offensiveFire', 'offensiveCold', 'offensiveLightning',
      'offensivePoison', 'offensiveLife', 'offensiveAether', 'offensiveChaos', 'offensivePhysicalModifier',
      'offensivePierceModifier'], maxkeys=9)
hands()
S.save('P12_damage_mods', 100, *A, '% modifiers: fire/cold/lightning/acid/vitality/aether/chaos/elemental/total, crit, life steal')
body(['offensiveFireModifier', 'offensiveColdModifier', 'offensiveLightningModifier', 'offensivePoisonModifier',
      'offensiveLifeModifier', 'offensiveAetherModifier', 'offensiveChaosModifier', 'offensiveElementalModifier',
      'offensiveTotalDamageModifier', 'offensiveLifeLeech', 'offensivePercentCurrentLife'], maxkeys=9)
hands()
S.save('P13_damage_dot', 100, 1042, 186, 378, 'damage-over-time: flat DoT, DoT modifiers and duration modifiers of every DoT type')
body(['offensiveSlowBleeding', 'offensiveSlowPhysical', 'offensiveSlowFire', 'offensiveSlowCold',
      'offensiveSlowLightning', 'offensiveSlowPoison', 'offensiveSlowLife', 'offensiveSlowBleedingModifier',
      'offensiveSlowFireDurationModifier', 'offensiveSlowPoisonModifier', 'offensiveSlowPhysicalDurationModifier'],
     maxkeys=9)
hands()


# ---- P14: conversions (weapon + gear) ------------------------------------------------------------------------------------
def conv(klass, i, o, any_in=False):
    c = [n for n in ROWS if cls(n) == klass and ROWS[n][2].get('conversionInType') == i and ROWS[n][2].get('conversionOutType') == o
         and ROWS[n][2].get('itemClassification') in ('Rare', 'Epic', 'Legendary') and n.startswith('records/items/gear')
         and req(n)[0] <= 100 and not any(k.startswith('lootRandomizer') for k in ROWS[n][2])]
    c.sort(key=lambda n: (len(stat_keys(n)), n))
    if not c:
        print('   no conversion item', klass, i, o)
        return None
    return c[0]


S.save('P14_conversions', 100, 410, 50, 378, 'damage conversions: weapon + gear, chained / overlapping, with matching % modifiers')
S.eq('weapon1', conv('WeaponMelee_Axe', 'Physical', 'Fire'))
S.eq('head', conv('ArmorProtective_Head', 'Fire', 'Cold'))
S.eq('chest', conv('ArmorProtective_Chest', 'Lightning', 'Cold'))
S.eq('amulet', conv('ArmorJewelry_Amulet', 'Cold', 'Lightning'))
S.eq('ring1', conv('ArmorJewelry_Ring', 'Physical', 'Life'))
def convany(klass, i=None):
    c = [n for n in ROWS if cls(n) == klass and ROWS[n][2].get('conversionInType') and (i is None or ROWS[n][2]['conversionInType'] == i)
         and ROWS[n][2].get('itemClassification') in ('Rare', 'Epic', 'Legendary') and n.startswith('records/items/gear')
         and req(n)[0] <= 100 and not any(k.startswith('lootRandomizer') for k in ROWS[n][2])]
    c.sort(key=lambda n: (len(stat_keys(n)), n))
    return c[0] if c else None


S.eq('ring1', convany('ArmorJewelry_Ring'))
S.eq('medal', convany('ArmorJewelry_Medal'))

# ---- P11b: chance-gated modifiers ----------------------------------------------------------------------------------------
S.save('P11b_chance_gated', 100, *A, 'items whose damage / modifier fires only with a chance (flat bonus physical, pierce, fire, aether ... chance)')
body(['offensiveBonusPhysicalChance', 'offensivePierceChance', 'offensiveFireChance', 'offensivePierceModifierChance',
      'offensiveFireModifierChance', 'offensiveAetherModifierChance', 'offensiveSlowFireChance', 'offensiveFreezeChance'], maxkeys=12)
hands()

# ---- P15: requirements: everything attached / attributes one step (8) below the highest need ---------------------------
def req_items():
    S.eq('head', plain('ArmorProtective_Head'))
    S.eq('chest', plain('ArmorProtective_Chest'))
    S.eq('legs', plain('ArmorProtective_Legs'))
    S.eq('amulet', fixed('ArmorJewelry_Amulet', None, maxlevel=60)[3])
    S.eq('ring1', fixed('ArmorJewelry_Ring', None, maxlevel=70)[5])
    S.eq('weapon1', wpn('WeaponMelee_Axe', -0.1))
    S.eq('weapon2', items('WeaponArmor_Shield')[10])


S.save('P15a_requirements_met', 100, *A, 'items worn exactly at the attribute level they require: all stay attached')
req_items()
S.save('P15b_requirements_short', 100, -2, -2, -2, 'attributes one step (8) below the highest requirement: the items needing more detach')
req_items()



# ---- P16: class masteries, passives at max level, then + skill items (past the max level) ------------------------------------
PASS = {1: [6, 7, 8, 9, 10, 30, 33], 5: [6, 7, 8, 9]}


def class_skills(levels=None):
    S.skill('records/skills/playerclass01/_classtraining_class01.dbr', 50)
    S.skill('records/skills/playerclass05/_classtraining_class05.dbr', 32)
    for r in SK:
        if int(r[0]) in PASS and int(r[1]) in PASS[int(r[0])]:
            S.skill(r[2], int(float(r[5])) if levels is None else levels)


S.save('P16a_class_passives', 100, 300, 200, 300, 'Soldier (mastery 50) + Arcanist (mastery 32): all their passives at max level, no items')
class_skills()
hands(main=wpn('WeaponMelee_Sword', 0.01))
S.save('P16b_class_plus_skills', 100, -1, -1, -1, 'same skills + items: +1 to all skills, +mastery level, +skill level items (levels past max)')
class_skills()
used = set()


def mastery_item(k, klass):
    c = [n for n in ROWS if cls(n) == klass and ROWS[n][2].get('augmentMasteryName1', '').endswith('_classtraining_class%02d.dbr' % k)
         and ROWS[n][2].get('itemClassification') in ('Rare', 'Epic', 'Legendary') and n.startswith('records/items/gear')
         and req(n)[0] <= 100 and not any(x.startswith('lootRandomizer') for x in ROWS[n][2])]
    c.sort(key=lambda n: (len(stat_keys(n)), -val(n, 'augmentMasteryLevel1'), n))
    return c[0] if c else None


S.eq('amulet', mastery_item(1, 'ArmorJewelry_Amulet'))
S.eq('medal', mastery_item(5, 'ArmorJewelry_Medal'))
S.eq('ring1', mastery_item(1, 'ArmorJewelry_Ring'))
for sl, key in (('head', 'augmentAllLevel'), ('chest', 'augmentAllLevel'), ('ring2', 'augmentAllLevel'), ('waist', 'augmentAllLevel')):
    c = best_valued(SLOT_CLASS[sl], key, maxkeys=12, kinds=('Rare', 'Epic', 'Legendary'))
    if c:
        S.eq(sl, c[0])
hands(main=wpn('WeaponMelee_Sword', 0.01))

# ---- P17: devotions (55 points) -----------------------------------------------------------------------------------------
dv = [l.rstrip('\n').split('\t') for l in open(os.path.join(config.DB, 'devotions.tsv'), encoding='utf-8')]
S.save('P17_devotions', 100, 50, 50, 50, 'classless, 11 constellations / 55 devotion points (stat stars only matter)')
for ci in (1, 3, 4, 7, 9, 12, 24, 27, 35, 36, 41):
    for r in dv:
        if int(r[0]) == ci:
            S.dev(r[4])

# ---- P18: random-roll items (affixes, components, augments, seeds incl. edge seeds) --------------------------------------
R = random.Random(20261209)


def simple(names, maxkeys=2, lvl=100):
    return [n for n in names if req(n)[0] <= lvl and 1 <= len(stat_keys(n)) <= maxkeys and not any(k.startswith('conversion') for k in ROWS[n][2])]


PRE, SUF, BON = simple(affixes('prefix')), simple(affixes('suffix')), simple(affixes('relicbonus'), 3)
COMP = [n for n in ROWS if cls(n) == 'ItemRelic' and req(n)[0] <= 100 and n.startswith('records/items/materia')]
AUG = [n for n in ROWS if cls(n) == 'ItemEnchantment' and req(n)[0] <= 100 and n.startswith('records/items/enchants')]
S.save('P18_random_rolls', 100, 1042, 450, 450, 'random affixes / components / augments with fixed seeds (0, 1, 2147483647, 4294967295, ...)')
seeds = [0, 1, 2147483647, 4294967295, 12345, 987654321, 31337, 7, 65535, 4660, 1000003]
for k, sl in enumerate(BODY):
    cl = SLOT_CLASS[sl]
    base = plain(cl)
    S.eq(sl, base, R.choice(PRE), R.choice(SUF), R.choice(COMP) if k % 2 == 0 else '-', R.choice(AUG) if k % 3 != 2 else '-', '-', seeds[k])
S.eq('weapon1', wpn('WeaponMelee_Sword2h', -0.16), R.choice(PRE), R.choice(SUF), '-', '-', '-', 424242)

# ---- X01/X02: fully random builds (fuzz): random class pair, gear with random rare/epic/legendary and affixed items, devotions --
def random_build(sid, seed, attrs):
    r = random.Random(seed)
    S.save(sid, 100, *attrs, 'random build (seed %d): random classes, gear, weapons, devotions' % seed)
    ca, cb = r.sample(range(1, 11), 2)
    for c, lv in ((ca, r.randint(10, 50)), (cb, r.randint(5, 40))):
        S.skill('records/skills/playerclass%02d/_classtraining_class%02d.dbr' % (c, c), lv)
        for row in SK:
            if int(row[0]) == c and row[3] in ('Skill_Passive', 'Skill_PassiveOnLifeBuffSelf', 'Skill_PassiveDualWieldWeapon') and r.random() < 0.7:
                S.skill(row[2], r.randint(1, int(float(row[5]))))
    for sl in BODY:
        pool = [n for n in fixed(SLOT_CLASS[sl], None, maxlevel=S.cur['level'], kinds=('Rare', 'Epic', 'Legendary'))]
        if r.random() < 0.35 or not pool:
            S.eq(sl, plain(SLOT_CLASS[sl], lvl=S.cur['level']), r.choice(PRE), r.choice(SUF), '-', '-', '-', r.randint(1, 2**31 - 1))
        else:
            S.eq(sl, r.choice(pool), '-', '-', r.choice(COMP) if r.random() < 0.3 else '-', r.choice(AUG) if r.random() < 0.4 else '-', '-', r.randint(1, 2**31 - 1))
    # The `None` slot is a roll nothing wears; it keeps every later roll of the seed (devotions) in place.
    for slot, klass in (('weapon1', 'WeaponMelee_Axe'), ('weapon2', 'WeaponArmor_Shield'), (None, 'WeaponHunting_Ranged2h')):
        pool = fixed(klass, None, maxlevel=S.cur['level'])
        pick = r.choice(pool) if pool else None
        if slot:
            S.eq(slot, pick or (wpn(klass, -0.1) if klass.startswith('WeaponMelee') else items(klass)[0]))
    cons = r.sample(sorted(set(int(x[0]) for x in dv)), 12)
    pts = 0
    for ci in cons:
        stars = [x for x in dv if int(x[0]) == ci]
        if pts + len(stars) > 55:
            continue
        pts += len(stars)
        for x in stars:
            S.dev(x[4])


# Attributes pinned to the values the real game derives from the items' requirements.
random_build('X01_random_a', 1001, (1042, 354, 306))
random_build('X02_random_b', 2002, (1042, 330, 370))


# ---- R001..R040: random level / difficulty / class pair / weapon setup / gear / devotions, auto attributes ----------------
WEAPON_SETUPS = [
    ('WeaponMelee_Sword', 'WeaponArmor_Shield'), ('WeaponMelee_Mace', 'WeaponArmor_Offhand'),
    ('WeaponMelee_Axe', 'WeaponMelee_Dagger'), ('WeaponMelee_Scepter', 'WeaponArmor_Offhand'),
    ('WeaponMelee_Sword2h', None), ('WeaponMelee_Axe2h', None), ('WeaponMelee_Mace2h', None),
    ('WeaponHunting_Ranged2h', None), ('WeaponHunting_Ranged1h', 'WeaponArmor_Offhand'),
    ('WeaponHunting_Ranged1h', 'WeaponHunting_Ranged1h'), ('WeaponMelee_Dagger', 'WeaponArmor_Shield'),
]
DUAL_SKILLS = [row[2] for row in SK if row[3] == 'Skill_PassiveDualWieldWeapon']


def lreq(name):
    row = ROWS.get(name)
    return int(float(row[2].get('levelRequirement', 0))) if row else 0


def random_build2(sid, seed):
    r = random.Random(seed)
    level = r.randint(30, 100)
    pre = [a for a in PRE if lreq(a) <= level]
    suf = [a for a in SUF if lreq(a) <= level]
    S.save(sid, level, -1, -1, -1, 'random build (seed %d)' % seed)
    S.cur['diff'] = r.randint(0, 2)
    ca, cb = r.sample(range(1, 11), 2)
    for c, lv in ((ca, r.randint(10, 50)), (cb, r.randint(5, 40))):
        S.skill('records/skills/playerclass%02d/_classtraining_class%02d.dbr' % (c, c), lv)
        for row in SK:
            if int(row[0]) == c and row[3] in ('Skill_Passive', 'Skill_PassiveOnLifeBuffSelf') and r.random() < 0.6:
                S.skill(row[2], r.randint(1, int(float(row[5]))))
    for sl in BODY:
        pool = [n for n in fixed(SLOT_CLASS[sl], None, maxlevel=level, kinds=('Rare', 'Epic', 'Legendary'))]
        if r.random() < 0.4 or not pool:
            S.eq(sl, plain(SLOT_CLASS[sl], lvl=level), r.choice(pre), r.choice(suf), '-', '-', '-', r.randint(1, 2**31 - 1))
        else:
            S.eq(sl, r.choice(pool), '-', '-', r.choice(COMP) if r.random() < 0.3 else '-', r.choice(AUG) if r.random() < 0.4 else '-', '-', r.randint(1, 2**31 - 1))
    # Two weapon setups are rolled and the first is worn: the second keeps every later roll of the seed (dual-wield
    # skill, devotions) in place.
    dual = False
    for worn in (True, False):
        main, off = r.choice(WEAPON_SETUPS)
        for slot, klass in zip(('weapon1', 'weapon2'), (main, off)):
            if klass is None:
                continue
            pool = fixed(klass, None, maxlevel=level)
            if pool and r.random() < 0.7:
                pick = (r.choice(pool), '-', '-', r.choice(COMP) if r.random() < 0.25 else '-', '-', '-', r.randint(1, 2**31 - 1))
            else:
                base = [b for b in items(klass) if lreq(b) <= level]
                pick = (r.choice(base), r.choice(pre), r.choice(suf), '-', '-', '-', r.randint(1, 2**31 - 1)) if base else None
            if worn and pick:
                S.eq(slot, *pick)
        if off is not None and not off.startswith('WeaponArmor'):
            dual = True
    if dual and DUAL_SKILLS:
        S.skill(r.choice(DUAL_SKILLS), 1)
    budget = r.choice([0, 15, 30, 55])
    cons = r.sample(sorted(set(int(x[0]) for x in dv)), 14)
    pts = 0
    for ci in cons:
        stars = [x for x in dv if int(x[0]) == ci]
        if pts + len(stars) > budget:
            continue
        pts += len(stars)
        for x in stars:
            S.dev(x[4])


for i in range(1, 41):
    random_build2('R%03d' % i, 7000 + i)

if __name__ == '__main__':
    open(config.SPEC, 'w').write(S.text() + open(os.path.join(config.HERE, 'final_builds.txt')).read())
    print(len(S.saves), 'saves')
