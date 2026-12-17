//! Spending attribute and skill points ([`SpendAttribute`] / [`RaiseSkill`]): the rules and their effects
//! on the loadout, unspent points and the profile.
//!
//! Skills window undo (`UISkillPane::OnButtonClick` / `Undo` / `OnHide`): every point spent in the window is
//! recorded per pane (mastery tree) and per skill ([`SkillUndo`], `SkillUndoEntry.delta`). A pane's button
//! is enabled while its record is non-empty (`UISkillPane.undoPending`); its undo ([`UndoSkillPoints`])
//! reverts every level recorded in that pane, returns those points and empties that record alone
//! (all-or-nothing, not a stack). It re-checks no requirement; nothing can be orphaned because a skill only
//! requires its own tree's mastery bar. Hiding the window ([`CommitSkillUndo`]) clears every record. Skill
//! points only.
//! In reclamation mode a click refunds a point instead: the record keeps it as a negative entry and counts
//! the refunds (`UISkillPane.refundCount`); undo levels those skills back up, takes the points again and
//! pays the price back (`UseReclamationPoints(-refunds)`). The `StopSkill` call when a level falls to 0 (a
//! no-op on the base `Skill`) is not mirrored.
//!
//! Attribute reset ([`ResetAttributes`], Tonic of Reshaping; `CharacterBio::ResetAttributePoints`): each
//! attribute's base goes back to its initial value and the points spent return to unspent. Refused unless
//! some point is spent (`HasModifierPointsInUse`). The points spent are [`Loadout::allocated`], the save's
//! included, so earlier sessions' points are refunded too.
use crate::inventory::{init_inventory, sync_equipment};
use crate::prelude::*;
use gd_game_core::data::GameData;
use gd_game_core::inventory::InventorySet;
use gd_game_core::player::{Loadout, Player, ProfileDirty};
use gd_game_core::progress::PlayerProgress;

pub struct PointsPlugin;

impl Plugin for PointsPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<SpendAttribute>()
            .add_message::<ResetAttributes>()
            .add_message::<RaiseSkill>()
            .add_message::<UndoSkillPoints>()
            .add_message::<CommitSkillUndo>()
            .init_default::<SkillUndo>()
            .configure_sets(
                Update,
                PlayerRequests
                    .in_set(InventorySet)
                    .after(init_inventory)
                    .before(sync_equipment),
            )
            .add_systems(
                Update,
                point_requests
                    .in_set(PlayerRequests)
                    .run_if(resource_exists::<PlayerProgress>),
            );
    }
}

/// Attribute spending and reset, skill raises and skill point undo, in this order.
#[inline(never)]
fn point_requests(
    mut s: ParamSet<(
        (
            Commands,
            MessageReader<SpendAttribute>,
            ResMut<PlayerProgress>,
            Query<(Entity, &mut Loadout), With<Player>>,
        ),
        (
            Commands,
            MessageReader<ResetAttributes>,
            ResMut<PlayerProgress>,
            Query<(Entity, &mut Loadout), With<Player>>,
        ),
        (
            Commands,
            MessageReader<RaiseSkill>,
            Res<GameData>,
            ResMut<SkillUndo>,
            ResMut<PlayerProgress>,
            Query<(Entity, &mut Loadout), With<Player>>,
        ),
        (
            Commands,
            Res<GameData>,
            MessageReader<UndoSkillPoints>,
            MessageReader<CommitSkillUndo>,
            ResMut<SkillUndo>,
            ResMut<PlayerProgress>,
            Option<ResMut<crate::reclamation::SkillReclamation>>,
            Query<(Entity, &mut Loadout), With<Player>>,
        ),
    )>,
) {
    let (a0, a1, a2, a3) = s.p0();
    spend_attributes(a0, a1, a2, a3);
    let (a0, a1, a2, a3) = s.p1();
    reset_attributes(a0, a1, a2, a3);
    let (a0, a1, a2, a3, a4, a5) = s.p2();
    raise_skills(a0, a1, a2, a3, a4, a5);
    let (a0, a1, a2, a3, a4, a5, a6, a7) = s.p3();
    undo_skill_points(a0, a1, a2, a3, a4, a5, a6, a7);
}

/// Where the player's point-spending requests are applied; their senders run before it.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct PlayerRequests;
anvil_ecs::system_sets!(PlayerRequests);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Attribute {
    Physique,
    Cunning,
    Spirit,
}

#[derive(Clone, Copy)]
pub struct SpendAttribute(pub Attribute);
anvil_ecs::messages!(SpendAttribute);

/// Refund every spent attribute point.
#[derive(Clone, Copy)]
pub struct ResetAttributes;
anvil_ecs::messages!(ResetAttributes);

/// `CharacterBio::HasModifierPointsInUse`.
pub fn attributes_spent(loadout: &Loadout) -> bool {
    loadout.allocated != Default::default()
}

#[derive(Clone)]
pub struct RaiseSkill {
    pub tree: String,
    pub skill: Sym,
}
anvil_ecs::messages!(RaiseSkill);

/// Undo the skill points spent in the pane of `tree` since the window opened.
#[derive(Clone)]
pub struct UndoSkillPoints {
    pub tree: String,
}
anvil_ecs::messages!(UndoSkillPoints);

#[derive(Clone, Copy)]
pub struct CommitSkillUndo;
anvil_ecs::messages!(CommitSkillUndo);

/// One pane's changes: (skill, levels: spent > 0, refunded < 0) in order of first change, and the refunds
/// made (`UISkillPane.refundCount`).
#[derive(Default, Clone)]
pub struct PaneUndo {
    pub tree: String,
    pub levels: Vec<(Sym, i32)>,
    pub refunds: u32,
}

#[derive(Default, Clone)]
pub struct SkillUndo {
    pub panes: Vec<PaneUndo>,
}
anvil_ecs::resources!(SkillUndo);

impl SkillUndo {
    fn pane(&mut self, tree: &str) -> &mut PaneUndo {
        let i = match self
            .panes
            .iter()
            .position(|p| p.tree.eq_ignore_ascii_case(tree))
        {
            Some(i) => i,
            None => {
                self.panes.push(PaneUndo {
                    tree: tree.to_owned(),
                    ..default()
                });
                self.panes.len() - 1
            }
        };
        &mut self.panes[i]
    }

    /// The trees whose pane's undo button is enabled.
    pub fn pending(&self) -> Vec<String> {
        self.panes
            .iter()
            .filter(|p| !p.levels.is_empty())
            .map(|p| p.tree.clone())
            .collect()
    }

    pub fn record(&mut self, tree: &str, skill: Sym, delta: i32) {
        let levels = &mut self.pane(tree).levels;
        match levels.iter_mut().find(|(s, _)| *s == skill) {
            Some(e) => e.1 += delta,
            None => levels.push((skill, delta)),
        }
    }

    pub fn refund(&mut self, tree: &str) {
        self.pane(tree).refunds += 1;
    }
}

fn spend_attributes(
    mut commands: Commands,
    mut msgs: MessageReader<SpendAttribute>,
    mut pr: ResMut<PlayerProgress>,
    mut players: Query<(Entity, &mut Loadout), With<Player>>,
) {
    let Some((player, mut loadout)) = players.single_mut() else {
        msgs.clear();
        return;
    };
    for SpendAttribute(which) in msgs.read() {
        if pr.progress.attribute_points <= 0 {
            continue;
        }
        pr.progress.attribute_points -= 1;
        match which {
            Attribute::Physique => loadout.allocated.physique += 1,
            Attribute::Cunning => loadout.allocated.cunning += 1,
            Attribute::Spirit => loadout.allocated.spirit += 1,
        }
        info!(
            "attribute point spent (",
            pr.progress.attribute_points, " left)"
        );
        commands.entity(player).put(ProfileDirty);
    }
}

/// `CharacterBio::ResetAttributePoints`.
fn reset_attributes(
    mut commands: Commands,
    mut msgs: MessageReader<ResetAttributes>,
    mut pr: ResMut<PlayerProgress>,
    mut players: Query<(Entity, &mut Loadout), With<Player>>,
) {
    let Some((player, mut loadout)) = players.single_mut() else {
        msgs.clear();
        return;
    };
    for ResetAttributes in msgs.read() {
        let a = core::mem::take(&mut loadout.allocated);
        let n = a.physique + a.cunning + a.spirit;
        if n == 0 {
            continue;
        }
        pr.progress.attribute_points += n as i32;
        info!(
            "attributes reset: ",
            n, " points back (", pr.progress.attribute_points, " unspent)"
        );
        commands.entity(player).put(ProfileDirty);
    }
}

fn raise_skills(
    mut commands: Commands,
    mut msgs: MessageReader<RaiseSkill>,
    data: Res<GameData>,
    mut undo: ResMut<SkillUndo>,
    mut progress: ResMut<PlayerProgress>,
    mut players: Query<(Entity, &mut Loadout), With<Player>>,
) {
    let Some((player, mut loadout)) = players.single_mut() else {
        msgs.clear();
        return;
    };
    for RaiseSkill { tree, skill } in msgs.read() {
        if progress.progress.skill_points <= 0 {
            continue;
        }
        let level = progress.progress.level;
        let trees = data.skill_trees();
        let Some(t) = trees.tree(tree) else {
            info!("cannot raise ", skill, ": ", tree, " is no class tree");
            continue;
        };
        let new = loadout.skills.level(*skill) == 0;
        if let Err(why) = loadout.skills.try_raise(data.db, trees, t, *skill, level) {
            info!("cannot raise ", skill, ": ", why);
            continue;
        }
        // A newly learned toggle starts switched off (`Skill_BuffSelfToggled` constructor; only
        // `AutoActivateNow` sets it).
        if new
            && data
                .db
                .get_sym(*skill)
                .is_some_and(|r| gd_sim::skills::is_toggle(r.class))
        {
            loadout.skills.inactive.insert(*skill);
        }
        loadout.skills.touched();
        progress.progress.skill_points -= 1;
        undo.record(tree, *skill, 1);
        info!(
            "skill point spent: ",
            skill,
            " -> ",
            loadout.skills.level(*skill),
            " (",
            progress.progress.skill_points,
            " left)"
        );
        commands.entity(player).put(ProfileDirty);
    }
}

fn undo_skill_points(
    mut commands: Commands,
    data: Res<GameData>,
    mut undos: MessageReader<UndoSkillPoints>,
    mut commits: MessageReader<CommitSkillUndo>,
    mut undo: ResMut<SkillUndo>,
    mut progress: ResMut<PlayerProgress>,
    mut reclaim: Option<ResMut<crate::reclamation::SkillReclamation>>,
    mut players: Query<(Entity, &mut Loadout), With<Player>>,
) {
    let committed = commits.read().count() > 0;
    if let Some((player, mut loadout)) = players.single_mut() {
        for UndoSkillPoints { tree } in undos.read() {
            let Some(i) = undo
                .panes
                .iter()
                .position(|p| p.tree.eq_ignore_ascii_case(tree))
            else {
                continue;
            };
            let pane = undo.panes.swap_remove(i);
            for (skill, d) in pane.levels {
                if d > 0 {
                    loadout.skills.lower(skill, d as u32);
                } else {
                    loadout.skills.restore(skill, d.unsigned_abs());
                }
                progress.progress.skill_points += d;
            }
            if let Some(r) = reclaim.as_mut()
                && pane.refunds > 0
            {
                let n = pane.refunds.min(r.used);
                let back = gd_sim::reclamation::payback(data.db, r.used, n);
                r.used -= n;
                crate::loot::add_gold(&mut progress.gold, back as i64);
                info!(
                    "reclamation: undo ",
                    n, " refund(s), ", back, " iron bits back"
                );
            }
            commands.entity(player).put(ProfileDirty);
        }
    } else {
        undos.clear();
    }
    if committed {
        undo.panes.clear();
    }
}
