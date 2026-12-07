# Known differences from Grim Dawn

This list covers known differences from the original PC game, not every unverified case. The port follows the original gameplay rules where known, but does not aim for pixel-identical rendering.

## Gameplay and display

- **Targeting and movement:** Mouse picking uses character bounds rather than the original mesh test. Projectile collision, bouncing, crowd movement, and some AI and animation timings can differ.
- **Triggered skills:** Some buff-triggered skills fire once per cast rather than once per affected character. The original's check for the skill granting a trigger is not modeled separately.
- **Character sheet:** A hand's damage breakdown may list damage types in a different order. The pet page reports bonuses, not the pet's base stats, as in the original; it does not apply potion potency to pet bonuses. No stock case requiring that scaling has been confirmed.
- **Shattered Realm:** Story-spawned monsters with no level context do not receive the dungeon-specific balance bonuses.

## Modded records

- Global damage-over-time attributes of the same type in one store can merge where the original keeps separate slots. The original also rolls the AND attributes before selecting an XOR attribute.
- Chance-gated physical damage does not retain its individual armor-piercing ratio.
- When multiple potion wrappers share a buff record, the port can select the wrong wrapper's potency.

## Out of scope

Multiplayer, gamepad support, voice chat, Steam achievements, and cloud saves are not supported.
