# Known differences from Grim Dawn

This list covers known differences from the original PC game, not every unverified case. The port follows the original gameplay rules where known, but does not aim for pixel-identical rendering.

## Gameplay and display

- **Targeting and movement:** Mouse picking uses character bounds rather than the original mesh test. Grenades do not bounce physically, projectiles do not collide with each other, and a piercing projectile hits one target per hit roll rather than every target on its step. Crowd movement and some AI and animation timings can differ.
- **Loot:** Chests and breakables roll their loot when opened or broken, using the player level at that moment. The original rolls chests when touched and breakables at level load.
- **Death:** The gravestone is placed on the corpse rather than behind the player.
- **Character sheet:** The DPS figure does not add the per-use damage of learned secondary skills (in stock data only Judgment would contribute).
- **Nemesis and Dread:** The Dread spawns in a random direction around the player rather than at a point found around the killed monster.

## Modded records

- A non-weapon record's ungated `offensivePierceRatio` is not read: base physical damage from all sources uses the weapon's ratio.
- Buff-triggered skills do not fire for `Skill_BuffOther` / `Skill_ChargedBuffOther` buffs. Stock data casts these only from monsters and pets.

## Out of scope

Multiplayer, gamepad support, voice chat, Steam achievements, and cloud saves are not supported.
