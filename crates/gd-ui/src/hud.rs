//! The in-game HUD (`UIPlayerHud`, loader `Grim Dawn.exe` `UIPlayerHud::Load`, draw
//! `UIPlayerHud::Render`).
//!
//! `standardHUD` (an `Options` bool, the classic bar HUD): `UIPlayerHud::Load`: the loader reads the
//! bool and loads `hud_mastertable.dbr` (true) or `hud_orbmastertable.dbr` (false, the default) as the
//! HUD's table; both name the same fields, so every layout read goes through [`master`] and the same
//! widgets draw either. The tables differ in the records behind the fields (the classic bar HUD's
//! `records/ui/hud/*`, the orb's `records/ui/hud/orbhud/*`; the status icons' record, `hudPlayerStatusIcons`),
//! in `hudStatusArea*` / `hudRegionArea*` / `hudFacadeArea*`, and in the fields only one has: the orb's
//! `hudMenuFolderButton` / `hudMenuFolderBitmap` / `playerLevelUp{Attribute,Skill}Button` (classic HUD:
//! no menu folder, the level-up indicator is `playerPortraitLevelUpIndicator{Bitmap,Button}`) and the
//! classic's `hudHealthBarOverlayBitmap` / `hudManaBarOverlayBitmap` (shared record). `UIPlayerHud::Render` draws
//! the teleport / weapon swap buttons before the status manager (classic) or after `hudSlotsText` (orb);
//! `OptionsWindow::Apply` (options apply) reloads the HUD when the bool changed. Table fields the two share
//! unchanged (the Crucible / Shattered Realm windows, the hot slot select window, the loot filter
//! window) are read from [`MASTER`].
//!
//! Two anchor windows: `hudToolbar` (T, the skill bar) and
//! `hudPortraitAndStatsSummary` (P, orbs and the top panel). P is placed
//! directly above T (`P.y = T.y − P.h`) whatever its own `windowDefaultY`.
//! Child positions are `round(record pos × scale)` added to their anchor.
//!
//! While the skills, devotion, trade, stack, potions, options or game menu window is open every hot slot is disabled
//! ([`HotSlotsGate`]): its icon is dimmed ([`hot_slot_dim`]) and the hot slot, potion and evade keys do nothing.
//!
//! PORT: `showFPS` (a port-only option, the engine has no FPS display) draws a smoothed FPS counter in the
//! top-left corner ([`fps_overlay`]); the frame limiter is `grimdawn::fps_limit` (`maxFPS`).
use super::window::Rebuild;
use super::{HudValues, Ui};
use crate::prelude::*;
use anvil_ecs::system::SystemParam;
use gd_formats::options::Opt;
use gd_formats::ui::{BarGraph, Rect as URect, TextBox, Widget, WindowDef};
use gd_game_core::data::GameData;
use gd_ui_kit::MASTER;

const AREA_NAME: &str = "records/ui/mapaerial/map_regionnamedisplaycompass.dbr";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stat {
    Health,
    HealthGain,
    Constitution,
    Energy,
    EnergyReserved,
    Experience,
    /// The Shattered Realm's floor progress (`HudValues::endless_progress`).
    EndlessProgress,
    /// Always full (the endless HUD's orb: `SetValue(1, 0, 1)`).
    Full,
}

impl Stat {
    fn ratio(self, v: &HudValues, vit: &super::HudVitals) -> f32 {
        let r = match self {
            Stat::Health => super::overhead::life_int(vit.health) as f32 / vit.health_max.max(1.0),
            Stat::Energy => vit.energy / vit.energy_max.max(1.0),
            Stat::EnergyReserved => vit.energy_reserved / vit.energy_max.max(1.0),
            Stat::Experience => v.experience,
            Stat::EndlessProgress => v.endless_progress,
            Stat::Full => 1.0,
            // `UIPlayerHud::Update`: the bar gets (int)current and (int)limit.
            Stat::Constitution => {
                vit.constitution.trunc() / (vit.constitution_max.trunc()).max(1.0)
            }
            Stat::HealthGain => vit.health_gain,
        };
        r.clamp(0.0, 1.0)
    }
}

#[derive(Component)]
pub struct BarFill {
    pub bar: BarGraph,
    pub stat: Stat,
    pub rect: URect,
    pub full_size: UVec2,
    pub cap: Option<(Entity, UVec2)>,
    pub inv: f32,
    pub scale: f32,
}

/// A HUD hit area ([`HudLayout`]): the skill slots first (evade, the potions, the ten hot slots, the two mouse
/// skills: [`SKILL_SLOTS`], the order the hotbar draws and cools them in), then the buttons, bars and background
/// strips. The slot names are fields of the HUD master table (for the strips, keys of [`HudLayout`] only).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum HudSlot {
    Evade,
    PriPotion,
    SecPotion,
    Hot1,
    Hot2,
    Hot3,
    Hot4,
    Hot5,
    Hot6,
    Hot7,
    Hot8,
    Hot9,
    Hot10,
    PriSkill,
    SecSkill,
    MenuOptions,
    MiniMap,
    Achievements,
    Faction,
    Character,
    Skills,
    Party,
    Quest,
    Teleport,
    ActiveTeleport,
    WeaponSwap,
    Compass,
    LootFilter,
    /// `hotSlotSelectUpButton`.
    RowSelect,
    MenuFolder,
    ManaBar,
    HealthBar,
    ExperienceBar,
    /// The classic HUD's hidden level-up indicator button ([`level_up_button_rect`]).
    LevelUp,
    LevelUpAttribute,
    LevelUpSkill,
    MenuFolderBackground,
    Toolbar,
    Status,
    Facade,
    Region,
}

/// How many skill slots there are: the slots `0..SKILL_SLOTS` of [`HudSlot`].
pub const SKILL_SLOTS: usize = 15;

impl HudSlot {
    const COUNT: usize = Self::Region as usize + 1;

    #[cfg(feature = "dev")]
    const ALL: [HudSlot; Self::COUNT] = {
        let mut all = [HudSlot::Evade; Self::COUNT];
        let mut i = 0;
        while i < Self::COUNT {
            // SAFETY: the variants are the dense `repr(u8)` values `0..COUNT`.
            all[i] = unsafe { core::mem::transmute::<u8, HudSlot>(i as u8) };
            i += 1;
        }
        all
    };

    /// The skill slots, in [`HudSlot`] order.
    pub const SKILL: [HudSlot; SKILL_SLOTS] = [
        Self::Evade,
        Self::PriPotion,
        Self::SecPotion,
        Self::Hot1,
        Self::Hot2,
        Self::Hot3,
        Self::Hot4,
        Self::Hot5,
        Self::Hot6,
        Self::Hot7,
        Self::Hot8,
        Self::Hot9,
        Self::Hot10,
        Self::PriSkill,
        Self::SecSkill,
    ];

    /// The ten hot slots; `HOT[i]` is hot slot `i + 1`.
    pub const HOT: [HudSlot; 10] = [
        Self::Hot1,
        Self::Hot2,
        Self::Hot3,
        Self::Hot4,
        Self::Hot5,
        Self::Hot6,
        Self::Hot7,
        Self::Hot8,
        Self::Hot9,
        Self::Hot10,
    ];

    /// The button slots with a hit rect at the toolbar origin: the rollover's buttons, the classic HUD's menu
    /// buttons, the row select button and the orb HUD's menu folder button.
    const BUTTONS: [HudSlot; 15] = [
        Self::MenuOptions,
        Self::MiniMap,
        Self::Achievements,
        Self::Faction,
        Self::Character,
        Self::Skills,
        Self::Party,
        Self::Quest,
        Self::Teleport,
        Self::ActiveTeleport,
        Self::WeaponSwap,
        Self::Compass,
        Self::LootFilter,
        Self::RowSelect,
        Self::MenuFolder,
    ];

    /// The orb HUD's menu folder buttons, drawn in this order.
    pub const FOLDER_BUTTONS: [HudSlot; 7] = [
        Self::MiniMap,
        Self::Achievements,
        Self::Faction,
        Self::Quest,
        Self::Character,
        Self::Skills,
        Self::Party,
    ];

    /// The orb HUD's level-up buttons ('+': attribute, skill points to spend), at the portrait origin.
    pub const LEVEL_UP_BUTTONS: [HudSlot; 2] = [Self::LevelUpAttribute, Self::LevelUpSkill];

    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// Whether the slot is one of the classic HUD's menu buttons whose rollover shows only with a shown folder.
    pub const fn is_menu_button(self) -> bool {
        matches!(
            self,
            Self::Character
                | Self::Achievements
                | Self::Skills
                | Self::Quest
                | Self::MiniMap
                | Self::Faction
        )
    }

    /// The HUD master table field (or, for the strips, the [`HudLayout`] key).
    pub const fn field(self) -> &'static str {
        match self {
            Self::Evade => "hudEvadeButton",
            Self::PriPotion => "hudPriPotionButton",
            Self::SecPotion => "hudSecPotionButton",
            Self::Hot1 => "hudHotSlot1",
            Self::Hot2 => "hudHotSlot2",
            Self::Hot3 => "hudHotSlot3",
            Self::Hot4 => "hudHotSlot4",
            Self::Hot5 => "hudHotSlot5",
            Self::Hot6 => "hudHotSlot6",
            Self::Hot7 => "hudHotSlot7",
            Self::Hot8 => "hudHotSlot8",
            Self::Hot9 => "hudHotSlot9",
            Self::Hot10 => "hudHotSlot10",
            Self::PriSkill => "hudPriSkillButton",
            Self::SecSkill => "hudSecSkillButton",
            Self::MenuOptions => "hudMenuOptionsButton",
            Self::MiniMap => "hudMiniMapButton",
            Self::Achievements => "hudAchievementsButton",
            Self::Faction => "hudFactionButton",
            Self::Character => "hudCharacterButton",
            Self::Skills => "hudSkillsButton",
            Self::Party => "hudPartyButton",
            Self::Quest => "hudQuestButton",
            Self::Teleport => "hudTeleportButton",
            Self::ActiveTeleport => "hudActiveTeleportButton",
            Self::WeaponSwap => "hudButtonWeaponSwap",
            Self::Compass => "hudCompassButton",
            Self::LootFilter => "hudLootFilterButton",
            Self::RowSelect => "hotSlotSelectUpButton",
            Self::MenuFolder => "hudMenuFolderButton",
            Self::ManaBar => "hudManaBar",
            Self::HealthBar => "hudHealthBar",
            Self::ExperienceBar => "hudExperienceBar",
            Self::LevelUp => "playerPortraitLevelUpIndicatorButton",
            Self::LevelUpAttribute => "playerLevelUpAttributeButton",
            Self::LevelUpSkill => "playerLevelUpSkillButton",
            Self::MenuFolderBackground => "hudMenuFolderBitmap",
            Self::Toolbar => "hudToolbarArea",
            Self::Status => "hudStatusArea",
            Self::Facade => "hudFacadeArea",
            Self::Region => "hudRegionArea",
        }
    }

    /// The slot named `field` (the dev hooks name slots by field).
    #[cfg(feature = "dev")]
    pub fn of_field(field: &str) -> Option<HudSlot> {
        Self::ALL.into_iter().find(|s| s.field() == field)
    }
}

/// The screen rects (physical px) of the HUD's static hit areas, by [`HudSlot`]: buttons
/// ([`button_rect_at`]; the orb HUD's folder buttons at the folder origin, with the folder's
/// background), hot slots ([`slot_rect`]), the orbs and the experience bar ([`bar_rect`]), the level-up indicator
/// ([`level_up_button_rect`]) and the orb HUD's level-up buttons ([`HudSlot::LEVEL_UP_BUTTONS`]), and the background
/// strips (`UIPlayerHud::HandleMouseEvent`: the toolbar window and the status / facade / region strips, so a click on
/// the HUD art does not reach the world). [`build`] writes it; it changes with the HUD (window size, classic / orb
/// table), and a slot the table lacks has no rect.
#[derive(Resource)]
pub struct HudLayout([Option<URect>; HudSlot::COUNT]);

impl Default for HudLayout {
    fn default() -> Self {
        Self([None; HudSlot::COUNT])
    }
}

impl HudLayout {
    #[inline]
    pub fn rect(&self, slot: HudSlot) -> Option<URect> {
        self.0[slot.index()]
    }

    pub fn covers(&self, p: Vec2) -> bool {
        self.0.iter().flatten().any(|r| super::contains(r, p))
    }

    /// `folder`: the menu folder's shown parts; its buttons and background are hit areas only while drawn
    /// (a closed folder leaves no dead strip left of the toolbar).
    fn of(ui: &mut Ui, folder: super::menufolder::FolderView) -> Self {
        let mut rects = Self::default().0;
        for s in HudSlot::BUTTONS {
            rects[s.index()] = super::rollover::button_rect(ui, s.field());
        }
        for s in HudSlot::SKILL {
            rects[s.index()] = slot_rect(ui, s.field());
        }
        for s in [HudSlot::ManaBar, HudSlot::HealthBar, HudSlot::ExperienceBar] {
            rects[s.index()] = bar_rect(ui, s.field());
        }
        rects[HudSlot::LevelUp.index()] = level_up_button_rect(ui);
        if !ui.classic_hud {
            for s in HudSlot::FOLDER_BUTTONS {
                rects[s.index()] = None;
            }
            if let Some(o) = super::menufolder::origin(ui) {
                if folder.buttons {
                    for s in HudSlot::FOLDER_BUTTONS {
                        rects[s.index()] = button_rect_at(ui, s.field(), o);
                    }
                }
                if folder.open {
                    rects[HudSlot::MenuFolderBackground.index()] =
                        super::menufolder::background_rect(ui, o);
                }
            }
            if let Some(po) = portrait_origin(ui) {
                for s in HudSlot::LEVEL_UP_BUTTONS {
                    rects[s.index()] = button_rect_at(ui, s.field(), po);
                }
            }
        }
        // Background hit areas (`UIPlayerHud::HandleMouseEvent`): the toolbar window and the portrait-origin strips.
        if let Some(m) = ui.record(ui.hud_master())
            && let Some(t) = m.str("hudToolbar").and_then(|p| ui.record(p))
        {
            rects[HudSlot::Toolbar.index()] =
                Some(WindowDef::from_record(t).screen_rect(ui.screen.x, ui.screen.y, ui.s));
        }
        if let Some(po) = portrait_origin(ui) {
            for (slot, x, y, w, h) in [
                (
                    HudSlot::Status,
                    "hudStatusAreaX",
                    "hudStatusAreaY",
                    "hudStatusAreaXSize",
                    "hudStatusAreaYSize",
                ),
                (
                    HudSlot::Facade,
                    "hudFacadeAreaX",
                    "hudFacadeAreaY",
                    "hudFacadeAreaXSize",
                    "hudFacadeAreaYSize",
                ),
                (
                    HudSlot::Region,
                    "hudRegionAreaX",
                    "hudRegionAreaY",
                    "hudRegionAreaXSize",
                    "hudRegionAreaYSize",
                ),
            ] {
                rects[slot.index()] = area_rect(ui, po, x, y, w, h);
            }
        }
        Self(rects)
    }
}

/// A HUD area strip's screen rect at `origin` from the master table's `x`/`y`/`XSize`/`YSize`
/// fields (`UIPlayerHud::Load`: the status / facade / region areas sit at the portrait
/// origin, scaled); none when the table lacks them or they are empty.
fn area_rect(ui: &Ui, origin: Vec2, x: &str, y: &str, w: &str, h: &str) -> Option<URect> {
    let m = ui.record(ui.hud_master())?;
    let f = |k: &str| m.f32(k).unwrap_or(0.0);
    let (wv, hv) = (f(w), f(h));
    if wv <= 0.0 || hv <= 0.0 {
        return None;
    }
    Some(URect::new(
        origin.x + ui.sc(f(x)),
        origin.y + ui.sc(f(y)),
        ui.sc(wv),
        ui.sc(hv),
    ))
}

/// `loot_button`: the loot filter button's state; `menu_down`: the factions and achievements
/// windows are open (their classic HUD buttons show the down bitmap).
pub fn build(
    ui: &mut Ui,
    values: &HudValues,
    loot_button: super::lootfilter::HudButton,
    menu_down: [bool; 2],
) {
    let layout = HudLayout::of(ui, values.menu_folder);
    ui.commands.insert_resource(layout);
    let Some(m) = ui.record(ui.hud_master()) else {
        return;
    };
    let field = |k: &str| m.str(k).map(str::to_string).unwrap_or_default();
    let (sw, sh) = (ui.screen.x, ui.screen.y);

    let toolbar = ui
        .record(&field("hudToolbar"))
        .map(WindowDef::from_record)
        .unwrap_or_default();
    let t = toolbar.screen_rect(sw, sh, ui.s);
    let portrait = ui
        .record(&field("hudPortraitAndStatsSummary"))
        .map(WindowDef::from_record)
        .unwrap_or_default();
    let mut p = portrait.screen_rect(sw, sh, ui.s);
    p.y = t.y - p.h;
    let (to, po) = (Vec2::new(t.x, t.y), Vec2::new(p.x, p.y));
    // The hot slots' key labels are the bound keys' names (`HotSlotButton::Update`), not literals.
    let label = |s: HudSlot| values.hotbar_labels.get(s.index()).map(String::as_str);

    ui.bitmap_field(&field("hudBaseBitmap"), to);
    minimap(
        ui,
        &values.area_tag,
        m.i32("floatingAreaNameY").unwrap_or(10) as f32,
    );
    bar_field(ui, &field("hudManaBar"), po, Stat::Energy);
    bar_field(ui, &field("hudManaReserveBar"), po, Stat::EnergyReserved);
    bar_field(ui, &field("hudHealthGainBar"), po, Stat::HealthGain);
    bar_field(ui, &field("hudHealthBar"), po, Stat::Health);
    bar_field(ui, &field("hudConstitutionBar"), po, Stat::Constitution);
    ui.bitmap_field(&field("hudHealthBarOverlayBitmap"), po);
    ui.bitmap_field(&field("hudManaBarOverlayBitmap"), po);
    bar_field(ui, &field("hudExperienceBar"), to, Stat::Experience);
    ui.bitmap_field(&field("hudTopBitmap"), po);
    if let Some(Widget::Text(tb)) = ui.widget(&field("hudCharLevelBox")) {
        level_box(ui, &tb, po, values.level);
    }
    // The classic HUD's level-up indicator (`UIPlayerHud::Render`: the bitmap, then its hidden button, over the
    // portrait; the orb HUD has the attribute / skill buttons below instead): only drawn additively in the
    // level-up pulse's colour while the indicator flag is set ([`pulse_hud`]), so the build spawns it hidden.
    if let Some(Widget::Bitmap { bitmap, x, y }) =
        ui.widget(&field("playerPortraitLevelUpIndicatorBitmap"))
    {
        pulse_glow(ui, &bitmap, x, y, po, Glow::Indicator);
    }
    // Level-up buttons (attribute / skill points to spend). `UIPlayerHud::Render`: over the plain button, the
    // same bitmap again in the level-up pulse's colour while the character / skills button pulse is on.
    if values.attribute_points > 0
        && let Some(Widget::Button {
            up: Some(up), x, y, ..
        }) = ui.widget(&field("playerLevelUpAttributeButton"))
    {
        state_button(
            ui,
            HudSlot::LevelUpAttribute,
            &field("playerLevelUpAttributeButton"),
            po,
            true,
            false,
        );
        pulse_glow(ui, &up, x, y, po, Glow::AttributeButton);
    }
    if values.skill_points > 0
        && let Some(Widget::Button {
            up: Some(up), x, y, ..
        }) = ui.widget(&field("playerLevelUpSkillButton"))
    {
        state_button(
            ui,
            HudSlot::LevelUpSkill,
            &field("playerLevelUpSkillButton"),
            po,
            true,
            false,
        );
        pulse_glow(ui, &up, x, y, po, Glow::SkillButton);
    }
    let (pri, sec, ev) = (
        field("hudPriPotionButton"),
        field("hudSecPotionButton"),
        field("hudEvadeButton"),
    );
    let (hp, ep, evade) = (
        slot_icon(
            ui,
            &pri,
            gd_game_core::casting::health_potion(),
            &values.skills,
        ),
        slot_icon(
            ui,
            &sec,
            gd_game_core::casting::energy_potion(),
            &values.skills,
        ),
        slot_icon(
            ui,
            &ev,
            gd_game_core::fixed_sym!(gd_game::evade::EVADE),
            &values.skills,
        ),
    );
    hot_slot(ui, &pri, to, label(HudSlot::PriPotion), hp.as_deref());
    hot_slot(ui, &sec, to, label(HudSlot::SecPotion), ep.as_deref());
    hot_slot(ui, &ev, to, label(HudSlot::Evade), evade.as_deref());
    if !ui.classic_hud {
        super::menufolder::draw_folder(ui, values.menu_folder, to);
        if let Some(r) = button_rect_at(ui, HudSlot::MenuFolder.field(), to)
            && let Some(brec) = ui.record(&field(HudSlot::MenuFolder.field()))
        {
            ui.record_button_sound(r, brec);
        }
    }
    for (i, s) in HudSlot::HOT.into_iter().enumerate() {
        let icon = values
            .hotbar
            .get(i + values.hotbar_row * gd_game_core::casting::SLOT_ROW2)
            .cloned()
            .flatten();
        hot_slot(ui, &field(s.field()), to, label(s), icon.as_deref());
    }
    let icon = |n: usize| values.hotbar.get(n).cloned().flatten();
    hot_slot(
        ui,
        &field("hudPriSkillButton"),
        to,
        label(HudSlot::PriSkill),
        icon(gd_game_core::casting::SLOT_LEFT).as_deref(),
    );
    hot_slot(
        ui,
        &field("hudSecSkillButton"),
        to,
        label(HudSlot::SecSkill),
        icon(gd_game_core::casting::SLOT_RIGHT).as_deref(),
    );
    ui.bitmap_field(&field("hudOverlayBitmap"), to);
    state_button(
        ui,
        HudSlot::RowSelect,
        &field("hotSlotSelectUpButton"),
        to,
        true,
        false,
    );
    // The row number (`hud_hotslotbarnumber.dbr`, a TextNumber in the HUD's `Localize("IntFormat", row % 2 + 1)`,
    // `UIPlayerHud::Update` / `UIPlayerHud::Load`, drawn right after the select button by `UIPlayerHud::Render`). The
    // record's `additiveBitmapName` glow sits behind the number, additive, around the laid-out text padded by
    // `additiveBitmapX/YPadding` (`GraphicsCanvas::RenderStyledRect` "additive" as the devotion art;
    // PORT: the padding-around-the-text geometry is the main menu name texture's, the TextNumber draw itself is not
    // decompiled).
    if let Some(tb) = ui
        .record("records/ui/hud/hud_hotslotbarnumber.dbr")
        .map(gd_formats::ui::TextBox::from_record)
    {
        let num = format!("{}", values.hotbar_row % 2 + 1);
        if let (Some((path, px, py)), Some(style)) = (tb.glow.clone(), tb.style.clone())
            && let Some((img, _)) = ui.image(&path)
        {
            let w = ui.text_width(&style, &num);
            let h = ui.line_height(&style);
            let (bx, by, bw, bh) = (
                to.x + ui.sc(tb.rect.x),
                to.y + ui.sc(tb.rect.y),
                ui.sc(tb.rect.w),
                ui.sc(tb.rect.h),
            );
            let tx = match tb.align_x {
                gd_formats::ui::TextAlign::Start => bx,
                gd_formats::ui::TextAlign::End => bx + bw - w,
                gd_formats::ui::TextAlign::Center => bx + (bw - w) * 0.5,
            };
            let ty = match tb.align_y {
                gd_formats::ui::TextAlign::Start => by,
                gd_formats::ui::TextAlign::End => by + bh - h,
                gd_formats::ui::TextAlign::Center => by + (bh - h) * 0.5,
            };
            let (px, py) = (ui.sc(px), ui.sc(py));
            super::additive::quad(
                ui,
                img,
                URect::new(
                    (tx - px).round(),
                    (ty - py).round(),
                    (w + 2.0 * px).round(),
                    (h + 2.0 * py).round(),
                ),
                Color::WHITE,
            );
        }
        ui.text(&tb, to, &num);
    }
    if let Some(t) = values.teleport {
        state_button(
            ui,
            teleport_slot(t),
            &field(teleport_slot(t).field()),
            to,
            !t.disabled,
            false,
        );
    }
    // Disabled until weapon set II was chosen once (`gd_game::weapon_sets`).
    state_button(
        ui,
        HudSlot::WeaponSwap,
        &field("hudButtonWeaponSwap"),
        to,
        values.weapon_swap,
        false,
    );
    state_button(
        ui,
        HudSlot::Compass,
        &field("hudCompassButton"),
        to,
        true,
        false,
    );
    use super::lootfilter::HudButton;
    state_button(
        ui,
        HudSlot::LootFilter,
        &field("hudLootFilterButton"),
        to,
        loot_button != HudButton::Disabled,
        loot_button == HudButton::Down,
    );
    // The menu buttons: the classic HUD's always on the toolbar, `UIPlayerHud::Render` draws them at the origin they
    // were loaded at (the toolbar's, `UIPlayerHud::Load`); the orb HUD's inside its opened folder, at the folder's
    // origin. Both draw the options button first, only while the options window is not up, then the
    // others only while the game menu is not up either ([`OptionsButton`]).
    if values.options_button.shown {
        state_button(
            ui,
            HudSlot::MenuOptions,
            &field("hudMenuOptionsButton"),
            to,
            true,
            values.options_button.down,
        );
    }
    if ui.classic_hud {
        if !values.options_button.down {
            menu_button_bitmaps(ui, &CLASSIC_MENU_BUTTONS, to, menu_down);
        }
    } else if values.menu_folder.buttons
        && let Some(o) = super::menufolder::origin(ui)
    {
        menu_button_bitmaps(ui, &HudSlot::FOLDER_BUTTONS, o, menu_down);
    }
    mode_label(ui, &field("hudGameModeText"), &values.mode_tags);
}

/// The HUD's options button (`hudMenuOptionsButton`, both tables). `Grim Dawn.exe`: the draw `UIPlayerHud::Render`
/// draws it only while the options window is not up; the HUD's window listener `UIPlayerHud::OnWindowEvent` sets its
/// down flag (`ButtonStatic.down`) when the game menu or the options window shows and clears it when they hide, so it
/// shows the down bitmap while the game menu is up (hover / press otherwise, as every HUD button: [`button_states`]).
/// The orb toolbar art has the button's socket with a plain grey gear; the button is drawn over it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OptionsButton {
    pub shown: bool,
    pub down: bool,
}

/// Draws the menu buttons `fields` at `origin`. `UIPlayerHud::Render`: a pulsing button (character, skills; the
/// journal's and group's pulses never start in the exe) is drawn only additively in its pulse's colour, instead of its
/// plain bitmap ([`pulse_hud`]).
fn menu_button_bitmaps(ui: &mut Ui, slots: &[HudSlot], origin: Vec2, menu_down: [bool; 2]) {
    let Some(m) = ui.record(ui.hud_master()) else {
        return;
    };
    let field = |k: &str| m.str(k).map(str::to_string).unwrap_or_default();
    for &f in slots {
        let rec = field(f.field());
        // `UIPlayerHud::HandleMouseEvent`: the group button takes mouse events only with networking (never here), so it
        // is drawn in its plain up bitmap and neither hovers, presses, sounds nor shows a rollover (nothing sets its
        // disabled flag, so its `bitmapNameDisabled` never shows).
        if f == HudSlot::Party {
            if let Some(Widget::Button {
                up: Some(up), x, y, ..
            }) = ui.widget(&rec)
            {
                ui.bitmap(&up, x, y, origin);
            }
            continue;
        }
        // `UIPlayerHud::OnWindowEvent` / `UIPlayerHud::OnToolbarButton`: the faction button
        // (`UIPlayerHud.factionButton`
        // down flag) is down while the factions window is visible, the achievements button
        // (`UIPlayerHud.achievementsButton`) while the achievements window is.
        let toggled =
            (f == HudSlot::Faction && menu_down[0]) || (f == HudSlot::Achievements && menu_down[1]);
        let pulse = match f {
            HudSlot::Character => Some(Glow::CharacterMenu),
            HudSlot::Skills => Some(Glow::SkillsMenu),
            _ => None,
        };
        if let Some(g) = pulse {
            if let Some(Widget::Button {
                up: Some(up), x, y, ..
            }) = ui.widget(&rec)
                && let Some((e, _)) = state_button(ui, f, &rec, origin, true, false)
            {
                ui.commands.entity(e).put(PlainOfGlow(g));
                pulse_glow(ui, &up, x, y, origin, g);
            }
        } else {
            state_button(ui, f, &rec, origin, true, toggled);
        }
    }
}

/// `ColorPulse` (Engine.dll), `LoadFromDatabase`, `Update`, `IsPulsing`
/// `Reset`, `SyncToColorPulse`. A leg lasts `pulseTime` ms and blends A to B
/// (rising, the constructor's direction) or B to A; the end of a rising leg counts a cycle. At the start of the rising
/// leg after `numberOfCycles` (default -1: never) the leg blends A to the `defaultPulseColor*` instead (default
/// red -1: no such leg, the count steps once more and the A to B legs go on). `IsPulsing`: cycles 0 → false,
/// negative → true, else done cycles ≤ the count. The colour is kept between updates (zero before the first).
/// The start delay (`ColorPulse.startDelay`) is never set for the HUD's pulses and is not modelled.
#[derive(Clone, Debug, PartialEq)]
pub struct ColorPulse {
    pulse: f32,
    left: f32,
    rising: bool,
    cycles: i32,
    max_cycles: i32,
    a: [f32; 4],
    b: [f32; 4],
    default: [f32; 4],
    color: [f32; 4],
}

impl ColorPulse {
    pub fn from_record(r: &gd_formats::arz::Record) -> Self {
        let num = |k: &str, d: f32| r.f32(k).or_else(|| r.i32(k).map(|v| v as f32)).unwrap_or(d);
        let rgba =
            |p: &str, d: f32| ["Red", "Green", "Blue", "Alpha"].map(|c| num(&format!("{p}{c}"), d));
        let pulse = num("pulseTime", 0.0);
        Self {
            pulse,
            left: pulse,
            rising: true,
            cycles: 0,
            max_cycles: num("numberOfCycles", -1.0) as i32,
            a: rgba("pulseColorA", 0.0),
            b: rgba("pulseColorB", 0.0),
            default: rgba("defaultPulseColor", -1.0),
            color: [0.0; 4],
        }
    }

    pub fn update(&mut self, dt: f32) -> [f32; 4] {
        self.left -= dt;
        let mut t = if self.pulse != 0.0 {
            (self.left / self.pulse).clamp(0.0, 1.0)
        } else {
            0.0
        };
        if self.rising {
            t = 1.0 - t;
        }
        let lerp = |a: [f32; 4], b: [f32; 4]| -> [f32; 4] {
            core::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
        };
        if self.cycles != self.max_cycles || !self.rising {
            self.color = lerp(self.a, self.b);
        } else if self.default[0] >= 0.0 {
            self.color = lerp(self.a, self.default);
        } else {
            self.cycles += 1;
        }
        if self.left <= 0.0 {
            self.left = self.pulse;
            if self.rising {
                self.cycles += 1;
            }
            self.rising = !self.rising;
        }
        self.color
    }

    pub fn is_pulsing(&self) -> bool {
        self.max_cycles != 0 && (self.max_cycles < 0 || self.cycles <= self.max_cycles)
    }

    pub fn reset(&mut self) {
        self.left = self.pulse;
        self.cycles = 0;
    }

    pub fn sync_to(&mut self, other: &ColorPulse) {
        self.left = if other.left >= 0.0 {
            other.left.min(self.pulse)
        } else {
            0.0
        };
        if self.cycles > 0 {
            self.cycles -= 1;
        }
        self.rising = other.rising;
    }

    pub fn color(&self) -> Color {
        let [r, g, b, a] = self.color;
        Color::srgba(r, g, b, a)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glow {
    /// The classic HUD's `playerPortraitLevelUpIndicatorBitmap` (indicator flag, level-up pulse).
    Indicator,
    /// The orb HUD's `playerLevelUpAttributeButton` (character flag, level-up pulse).
    AttributeButton,
    /// The orb HUD's `playerLevelUpSkillButton` (skills flag, level-up pulse).
    SkillButton,
    /// The classic `hudCharacterButton` (character flag, its own `hudWindowButtonColorPulse`).
    CharacterMenu,
    /// The classic `hudSkillsButton` (skills flag, its own `hudWindowButtonColorPulse`).
    SkillsMenu,
}

#[derive(Component)]
pub struct GlowNode {
    glow: Glow,
    image: Handle<Image>,
}

/// The plain bitmap a [`Glow`] replaces while it pulses (the classic menu buttons).
#[derive(Component)]
pub struct PlainOfGlow(Glow);

fn pulse_glow(ui: &mut Ui, bitmap: &str, x: f32, y: f32, origin: Vec2, glow: Glow) {
    let Some((image, size)) = ui.image(bitmap) else {
        return;
    };
    let r = URect::new(
        origin.x + ui.sc(x),
        origin.y + ui.sc(y),
        ui.sc(size.x as f32),
        ui.sc(size.y as f32),
    );
    let e = super::additive::quad(ui, image.clone(), r, Color::NONE);
    ui.commands
        .entity(e)
        .insert((Visibility::Hidden, GlowNode { glow, image }));
}

/// The HUD's pulse state (`UIPlayerHud.levelUpPulse`, the window-button pulses `UIPlayerHud.journalPulse`,
/// `UIPlayerHud.groupPulse`, `UIPlayerHud.characterPulse`, `UIPlayerHud.skillsPulse` with their `HudButtonPulse.on`
/// flags; the indicator flag `UIPlayerHud.levelUpIndicatorOn`).
#[derive(Default)]
pub struct HudPulses {
    level_up: Option<ColorPulse>,
    buttons: [Option<ColorPulse>; 2],
    on: [bool; 2],
    open: (bool, bool),
    loaded: bool,
}

/// The classic HUD's level-up indicator flag (`UIPlayerHud.levelUpIndicatorOn`): set by the points-gained events,
/// cleared when the character or skills window opens ([`pulse_hud`]); while it is set the indicator pulses and a click
/// on it opens the skills window ([`menu_buttons`]).
#[derive(Resource, Default)]
pub struct LevelUpIndicator(pub bool);

/// Starts, advances and shows the HUD pulses (`Grim Dawn.exe`):
/// - `UIPlayerHud::Load` loads `playerPortraitLevelUpIndicatorColorPulse` and four `hudWindowButtonColorPulse` copies
///   once (kept over a `standardHUD` reload); `UIPlayerHud::Update` advances the level-up pulse every frame (it never
///   resets, so it runs from the HUD's load and its `numberOfCycles` 10 only costs a frame: it keeps pulsing) and a
///   button pulse while its flag is on (off again once it stops pulsing: never, the record has no count).
/// - Game events (registered in `UIPlayerHud::UIPlayerHud`; senders in Game.dll, listed in the `gd_game::progress`
///   module doc): 48 (`Character::ReceiveExperience` after a level-up) starts the character pulse
///   (`UIPlayerHud::OnExperienceLevelUp`); 49 (skill points gained) the skills pulse and the indicator
///   (`UIPlayerHud::OnSkillPointsGained`); 50 (attribute points gained) the character pulse and
///   the indicator (`UIPlayerHud::OnAttributePointsGained`). A pulse that starts is reset and then synced to the first
///   running one (journal, group, character, skills order; `UIPlayerHud::SyncPulse`).
/// - Opening the character window (`UIPlayerHud::ShowCharacterWindow`) clears the character pulse and the indicator;
///   the skills window (`UIPlayerHud::ShowSkillsWindow`) the skills pulse and the indicator.
/// - `UIPlayerHud::Render` draws the glows with the "additive" style (`RenderStyledRect`) in the pulse's colour.
///
/// The events are [`gd_game_core::progress::LeveledUp`] (48) and [`gd_game_core::progress::PointsGained`] (49 / 50); a frame's
/// starts all reset their pulse, so their order does not change the phase.
#[allow(clippy::too_many_arguments, reason = "flat ECS/draw params")]
#[inline(never)]
pub fn pulse_hud(
    mut commands: Commands,
    time: Res<Time>,
    data: Res<GameData>,
    panels: Res<super::UiPanels>,
    (mut leveled, mut gained): (
        MessageReader<gd_game_core::progress::LeveledUp>,
        MessageReader<gd_game_core::progress::PointsGained>,
    ),
    mut fresh: gd_game_core::session::NewSession,
    (mut state, mut indicator): (Local<HudPulses>, ResMut<LevelUpIndicator>),
    mut glows: Query<(
        Entity,
        &GlowNode,
        &mut Visibility,
        Option<&anvil_gfx::ui::pass::UiMaterialQuad>,
    )>,
    mut plains: Query<(&PlainOfGlow, &mut Visibility), Without<GlowNode>>,
) {
    if fresh.begun() {
        *state = HudPulses::default();
        indicator.0 = false;
    }
    let load = |field: &str| {
        data.db
            .get(MASTER)
            .and_then(|m| m.str(field).map(str::to_owned))
            .and_then(|p| data.db.get(&p))
            .map(ColorPulse::from_record)
    };
    if !state.loaded {
        state.loaded = true;
        state.level_up = load("playerPortraitLevelUpIndicatorColorPulse");
        state.buttons = [
            load("hudWindowButtonColorPulse"),
            load("hudWindowButtonColorPulse"),
        ];
    }
    let start = |state: &mut HudPulses, i: usize| {
        if !state.on[i] {
            let other = 1 - i;
            let running = (state.on[other])
                .then(|| state.buttons[other].clone())
                .flatten()
                .filter(ColorPulse::is_pulsing);
            if let Some(p) = state.buttons[i].as_mut() {
                p.reset();
                if let Some(o) = running {
                    p.sync_to(&o);
                }
            }
        }
        state.on[i] = true;
    };
    if leveled.read().count() > 0 {
        start(&mut state, 0);
    }
    for g in gained.read() {
        if g.skill {
            start(&mut state, 1);
            indicator.0 = true;
        }
        if g.attribute {
            start(&mut state, 0);
            indicator.0 = true;
        }
    }
    if panels.character && !state.open.0 {
        state.on[0] = false;
        indicator.0 = false;
    }
    if panels.skills && !state.open.1 {
        state.on[1] = false;
        indicator.0 = false;
    }
    state.open = (panels.character, panels.skills);
    let dt = time.delta_secs() * 1000.0;
    let level_up = state.level_up.as_mut().map(|p| {
        p.update(dt);
        p.color()
    });
    let mut button = [None, None];
    for i in 0..2 {
        if !state.on[i] {
            continue;
        }
        let Some(p) = state.buttons[i].as_mut() else {
            continue;
        };
        if p.is_pulsing() {
            p.update(dt);
            button[i] = Some(p.color());
        } else {
            state.on[i] = false;
        }
    }
    let color = |g: Glow| match g {
        Glow::Indicator => level_up.filter(|_| indicator.0),
        Glow::AttributeButton => level_up.filter(|_| state.on[0]),
        Glow::SkillButton => level_up.filter(|_| state.on[1]),
        Glow::CharacterMenu => button[0],
        Glow::SkillsMenu => button[1],
    };
    for (e, g, mut vis, shown) in &mut glows {
        let Some(c) = color(g.glow) else {
            vis.set_if_neq(Visibility::Hidden);
            continue;
        };
        vis.set_if_neq(Visibility::Inherited);
        if shown.is_none_or(|m| m.color != c) {
            commands
                .entity(e)
                .try_put(anvil_gfx::ui::pass::UiMaterialQuad {
                    image: g.image.clone(),
                    color: c,
                    uv: Rect::new(0.0, 0.0, 1.0, 1.0),
                    kind: anvil_gfx::ui::pass::QuadKind::Additive,
                    mask: None,
                    mask_rect: Rect::default(),
                });
        }
    }
    for (p, mut vis) in &mut plains {
        vis.set_if_neq(if color(p.0).is_some() {
            Visibility::Hidden
        } else {
            Visibility::Inherited
        });
    }
}

/// A low health / energy bar's flash (`UIPlayerHud.lifePulse` with its ratio `UIPlayerHud.lifeFlashRatio` and flag
/// `UIPlayerHud.lifeFlashOn`, the energy pulse `UIPlayerHud.energyPulse` with `UIPlayerHud.energyFlashRatio` /
/// `UIPlayerHud.energyFlashOn`).
#[derive(Clone, Debug)]
pub struct BarFlash {
    pulse: ColorPulse,
    at: f32,
    on: bool,
}

impl BarFlash {
    fn step(&mut self, ratio: f32, dt: f32) -> Option<Color> {
        let low = ratio <= self.at;
        if low && !self.on {
            self.pulse.reset();
        }
        self.on = low;
        (low && self.pulse.is_pulsing()).then(|| {
            self.pulse.update(dt);
            self.pulse.color()
        })
    }
}

/// The health and energy bars flash while low. `Grim Dawn.exe`: the HUD loader `UIPlayerHud::Load` reads
/// `hudHealthBarColorPulse` / `hudHealthBarStartFlashingAtRatio` and `hudManaBarColorPulse` /
/// `hudManaBarStartFlashingAtRatio` (stock: `hud_playerstatusbarcolorpulse.dbr`, grey 0.5 ↔ white every 500 ms, no
/// cycle count; 0.3 and 0.2); the update `UIPlayerHud::Update` sets each bar's flag while its current / max ratio is at
/// or below the ratio, resetting the pulse when the flag turns on; the draw `UIPlayerHud::Render` draws a flagged bar
/// whose pulse `IsPulsing` through the bar's coloured render with the pulse's colour (the fill tinted by it here), else
/// plainly. The fields are the same in both HUD tables (read from [`MASTER`]).
pub fn flash_bars(
    time: Res<Time>,
    data: Res<GameData>,
    vitals: Res<super::HudVitals>,
    mut fresh: gd_game_core::session::NewSession,
    mut state: Local<Option<[Option<BarFlash>; 2]>>,
    mut bars: Query<(&BarFill, &mut ImageNode)>,
) {
    if fresh.begun() {
        *state = None;
    }
    let flashes = state.get_or_insert_with(|| {
        let master = data.db.get(MASTER);
        let load = |pulse: &str, ratio: &str| {
            let m = master.as_ref()?;
            let r = data.db.get(m.str(pulse)?)?;
            Some(BarFlash {
                pulse: ColorPulse::from_record(r),
                at: m.f32(ratio)?,
                on: false,
            })
        };
        [
            load("hudHealthBarColorPulse", "hudHealthBarStartFlashingAtRatio"),
            load("hudManaBarColorPulse", "hudManaBarStartFlashingAtRatio"),
        ]
    });
    let dt = time.delta_secs() * 1000.0;
    let ratios = [
        vitals.health / vitals.health_max.max(1.0),
        vitals.energy / vitals.energy_max.max(1.0),
    ];
    let tints: [Color; 2] = core::array::from_fn(|i| {
        flashes[i]
            .as_mut()
            .and_then(|f| f.step(ratios[i], dt))
            .unwrap_or(Color::WHITE)
    });
    for (b, mut img) in &mut bars {
        let i = match b.stat {
            Stat::Health => 0,
            Stat::Energy => 1,
            _ => continue,
        };
        if img.color != tints[i] {
            img.color = tints[i];
        }
    }
}

/// The classic HUD's menu buttons after the options button, drawn in this order.
const CLASSIC_MENU_BUTTONS: [HudSlot; 7] = [
    HudSlot::MiniMap,
    HudSlot::Achievements,
    HudSlot::Faction,
    HudSlot::Character,
    HudSlot::Skills,
    HudSlot::Party,
    HudSlot::Quest,
];

/// The game-mode label at the upper left (`hudGameModeText`,
/// `hud_modelabel.dbr`): its tags (`Mode::label_tags_in`) localised and joined
/// with spaces (`UIPlayerHud::GetGameModeText`), at the record's position × scale
/// (`TextString` load `TextString::Load` rounds it), left / top.
fn mode_label(ui: &mut Ui, rec: &str, tags: &[&str]) {
    let Some(r) = ui.record(rec) else { return };
    let text = tags
        .iter()
        .filter(|t| !t.is_empty())
        .map(|t| ui.fonts.tag(t).to_owned())
        .collect::<Vec<_>>()
        .join(" ");
    let (Some(style), false) = (r.str("style").map(str::to_owned), text.is_empty()) else {
        return;
    };
    let tb = TextBox::from_record(r);
    let at = Vec2::new(ui.sc(tb.rect.x), ui.sc(tb.rect.y));
    ui.text_line(&style, at, &text, 1.0);
}

/// The local time as `GetTimeFormatA` writes it for the default (en-US)
/// locale: "h:mm:ss AM".
fn local_time() -> Option<String> {
    // SAFETY: `libc::tm` is a plain C struct of integers; all-zero bytes are a valid value, and
    // `localtime_r` / `localtime_s` below overwrite every field before any is read.
    let mut tm: libc::tm = unsafe { core::mem::zeroed() };
    // SAFETY: `time` accepts a null pointer, in which case it only returns the calendar time
    // without storing through it.
    let now = unsafe { libc::time(core::ptr::null_mut()) };
    // SAFETY: `localtime_r` fills `tm` from `now`; both are valid locals.
    #[cfg(unix)]
    if unsafe { libc::localtime_r(&now, &mut tm) }.is_null() {
        return None;
    }
    // SAFETY: `localtime_s` (the CRT's form, arguments swapped) fills `tm` from `now`; both are valid locals.
    #[cfg(windows)]
    if unsafe { libc::localtime_s(&mut tm, &now) } != 0 {
        return None;
    }
    let h = tm.tm_hour % 12;
    Some(format!(
        "{}:{:02}:{:02} {}",
        if h == 0 { 12 } else { h },
        tm.tm_min,
        tm.tm_sec,
        if tm.tm_hour < 12 { "AM" } else { "PM" }
    ))
}

const CLOCK_ROOT: RootTag = RootTag("clock");

#[inline(never)]
pub fn clock_and_fps(
    mut assets: gd_ui_kit::UiAssets,
    a: (
        gd_game_core::session::NewSession,
        Commands,
        Res<Window>,
        Res<GameData>,
        Res<gd_game_core::options::GameOptions>,
        Res<HudValues>,
        Roots,
        Res<RealTime>,
        Local<Rebuild<(UVec2, Option<i64>, bool, bool)>>,
        Local<(i64, Option<String>)>,
    ),
    b: (
        gd_game_core::session::NewSession,
        Commands,
        Res<Window>,
        Res<GameData>,
        Res<gd_game_core::options::GameOptions>,
        Roots,
        Res<RealTime>,
        Query<(Entity, &mut gd_ui_kit::LiveText), With<FpsText>>,
        Local<Rebuild<(UVec2, bool, u64)>>,
        Local<f32>,
        Local<i64>,
    ),
) {
    clock(
        a.0,
        a.1,
        a.2,
        a.3,
        a.4,
        a.5,
        a.6,
        a.7,
        a.8,
        a.9,
        &mut assets,
    );
    fps_overlay(
        b.0,
        b.1,
        b.2,
        b.3,
        b.4,
        b.5,
        b.6,
        b.7,
        b.8,
        b.9,
        b.10,
        &mut assets,
    );
}

/// "Display Time" (`showTime`, an `Options` bool): the HUD draws
/// `hudClockText` (`hud_clocklabel.dbr`, `style_clock_mono`) with
/// `LocalizationManager::GetFormattedTime` (Engine.dll:
/// `GetLocalTime` + `GetTimeFormatA` with the user locale's format) each
/// frame (`UIPlayerHud::Render`); without a game-mode label it takes the
/// label's place (`UIPlayerHud::GetGameModeText`). PORT: the en-US format; the HUD's other
/// widgets do not move down for it (`UIPlayerHud::Update` offsets one by its height).
#[allow(clippy::too_many_arguments, reason = "flat ECS/draw params")]
pub fn clock(
    mut fresh: gd_game_core::session::NewSession,
    mut commands: Commands,
    window: Res<Window>,
    data: Res<GameData>,
    options: Res<gd_game_core::options::GameOptions>,
    values: Res<HudValues>,
    roots: Roots,
    real: Res<RealTime>,
    // (size, the shown second or None when off, labelled, classic HUD).
    mut built: Local<Rebuild<(UVec2, Option<i64>, bool, bool)>>,
    // (the last second read, its text).
    mut tick: Local<(i64, Option<String>)>,
    assets: &mut gd_ui_kit::UiAssets,
) {
    if fresh.begun() {
        built.reset();
        *tick = (-1, None);
    }
    let win = &*window;
    let size = win.physical_size();
    let shown = options.flag(Opt::ShowTime);
    let sec = real.elapsed_secs() as i64;
    if shown && sec != tick.0 {
        tick.0 = sec;
        tick.1 = local_time();
    }
    let labelled = !values.mode_tags[0].is_empty();
    let sig = (
        size,
        shown.then_some(tick.0),
        labelled,
        assets.classic_hud(),
    );
    if size.x == 0 || !built.changed(sig) {
        return;
    }
    roots.despawn(&mut commands, CLOCK_ROOT);
    let Some(text) = tick.1.as_deref().filter(|_| shown) else {
        return;
    };
    let root = super::spawn_hud_overlay(&mut commands, CLOCK_ROOT, &mut assets.seq);
    let mut ui = assets.ui(
        &mut commands,
        &data,
        root,
        assets.scale(size),
        1.0 / win.scale_factor(),
        Vec2::new(size.x as f32, size.y as f32),
    );
    let Some(m) = ui.record(ui.hud_master()) else {
        return;
    };
    let field = |k: &str| m.str(k).unwrap_or("").to_string();
    let (Some(r), Some(label)) = (
        ui.record(&field("hudClockText")),
        ui.record(&field("hudGameModeText")),
    ) else {
        return;
    };
    let Some(style) = r.str("style").map(str::to_owned) else {
        return;
    };
    let tb = TextBox::from_record(if labelled { r } else { label });
    let at = Vec2::new(ui.sc(tb.rect.x), ui.sc(tb.rect.y));
    ui.text_line(&style, at, text, 1.0);
}

const FPS_ROOT: RootTag = RootTag("fps");

#[derive(Component)]
pub struct FpsText;

/// PORT: "Show FPS" (`showFPS`, a port-only option): a live FPS counter in the top-left corner, in the
/// clock's mono style. The rate is an exponential moving average of `RealTime` deltas (0.5 s time
/// constant); the text redraws at most 4 times a second.
#[allow(clippy::too_many_arguments, reason = "flat ECS/draw params")]
pub fn fps_overlay(
    mut fresh: gd_game_core::session::NewSession,
    mut commands: Commands,
    window: Res<Window>,
    data: Res<GameData>,
    options: Res<gd_game_core::options::GameOptions>,
    roots: Roots,
    real: Res<RealTime>,
    mut texts: Query<(Entity, &mut gd_ui_kit::LiveText), With<FpsText>>,
    mut built: Local<Rebuild<(UVec2, bool, u64)>>,
    mut ema: Local<f32>,
    mut tick: Local<i64>,
    assets: &mut gd_ui_kit::UiAssets,
) {
    if fresh.begun() {
        built.reset();
        *ema = 0.0;
        *tick = -1;
    }
    let dt = real.delta_secs();
    if dt > 0.0 {
        let inst = 1.0 / dt;
        let a = 1.0 - (-dt / 0.5).exp();
        *ema = if *ema == 0.0 {
            inst
        } else {
            *ema + (inst - *ema) * a
        };
    }
    let win = &*window;
    let size = win.physical_size();
    if size.x == 0 {
        return;
    }
    let shown = options.flag(Opt::ShowFPS);
    let bucket = (real.elapsed_secs() * 4.0) as i64;
    if built.changed((size, shown, assets.fonts.generation)) {
        roots.despawn(&mut commands, FPS_ROOT);
        if shown {
            let root = super::spawn_hud_overlay(&mut commands, FPS_ROOT, &mut assets.seq);
            let mut ui = assets.ui(
                &mut commands,
                &data,
                root,
                assets.scale(size),
                1.0 / win.scale_factor(),
                Vec2::new(size.x as f32, size.y as f32),
            );
            // The clock's mono style (`hudClockText`), so the digits do not jitter.
            let Some(m) = ui.record(ui.hud_master()) else {
                return;
            };
            let clock = m.str("hudClockText").unwrap_or("").to_string();
            let Some(style) = ui
                .record(&clock)
                .and_then(|r| r.str("style").map(str::to_owned))
            else {
                return;
            };
            let text = format!("{:.0} FPS", *ema);
            let e = ui.live_text(
                gd_ui_kit::TextAt::Line {
                    style,
                    at: Vec2::new(ui.sc(12.0), ui.sc(8.0)),
                    centre: false,
                    tint: Color::WHITE,
                },
                &text,
            );
            commands.entity(e).put(FpsText);
            *tick = bucket;
        }
        return;
    }
    if !shown || bucket == *tick {
        return;
    }
    *tick = bucket;
    if let Some((e, mut t)) = texts.single_mut() {
        t.set(e, &format!("{:.0} FPS", *ema), &mut commands, &data, assets);
    }
}

pub fn teleport_slot(t: gd_game::riftgates::PortalButton) -> HudSlot {
    if t.active {
        HudSlot::ActiveTeleport
    } else {
        HudSlot::Teleport
    }
}

pub fn teleport_rect(ui: &mut Ui, t: gd_game::riftgates::PortalButton) -> Option<URect> {
    let to = toolbar_origin(ui)?;
    let rec = ui
        .record(ui.hud_master())?
        .str(teleport_slot(t).field())?
        .to_string();
    let Widget::Button {
        up: Some(up), x, y, ..
    } = ui.widget(&rec)?
    else {
        return None;
    };
    let (_, sz) = ui.image(&up)?;
    Some(URect::new(
        to.x + ui.sc(x),
        to.y + ui.sc(y),
        ui.sc(sz.x as f32),
        ui.sc(sz.y as f32),
    ))
}

#[inline(never)]
pub fn hud_input(
    a: (
        Res<Window>,
        Res<HudLayout>,
        ResMut<crate::state::inventory::UiCapture>,
    ),
    b: (
        Res<HudLayout>,
        Res<ButtonInput<MouseButton>>,
        Res<ButtonInput<KeyCode>>,
        Res<Window>,
        (
            Res<gd_game::conversation::Conversation>,
            Res<gd_game::riftgates::RiftgateMap>,
            Res<super::keys::KeyBindings>,
        ),
        Query<&gd_game_core::casting::Caster, With<gd_game_core::player::Player>>,
        ResMut<HotbarRow>,
        super::window::Windows,
        Res<LevelUpIndicator>,
        ResMut<super::menufolder::MenuFolder>,
        (
            MessageWriter<gd_game::weapon_sets::SwapWeapons>,
            MessageWriter<gd_game::compass::ToggleCompass>,
            MessageWriter<gd_game::hotbar::ShowSkillSet>,
        ),
        (
            Query<(&super::widgets::ButtonSound, &ChildOf, &InheritedVisibility)>,
            super::widgets::RootZ,
        ),
    ),
    #[cfg(feature = "dev")] dev: ((
        Res<gd_game_core::hooks::Hooks>,
        Res<Time>,
        Local<usize>,
        Local<Option<Vec<f32>>>,
    ),),
) {
    capture(a.0, a.1, a.2);
    #[cfg(feature = "dev")]
    buttons(
        b.0, b.1, b.2, b.3, b.4, b.5, b.6, b.7, b.8, b.9, dev.0, b.10, b.11,
    );
    #[cfg(not(feature = "dev"))]
    buttons(b.0, b.1, b.2, b.3, b.4, b.5, b.6, b.7, b.8, b.9, b.10, b.11);
}

/// The HUD takes the cursor over any of its hit areas (`UIPlayerHud::HandleMouseEvent`: the toolbar window,
/// the status / facade / region strips, the orbs and the experience bar, the buttons and slots), so a
/// click on the HUD background does not fall through to a world move / attack. Runs before [`buttons`].
pub fn capture(
    window: Res<Window>,
    layout: Res<HudLayout>,
    mut capture: ResMut<crate::state::inventory::UiCapture>,
) {
    let win = &*window;
    if let Some(p) = super::cursor_px(win)
        && layout.covers(p)
    {
        capture.0 = true;
    }
}

/// The HUD's buttons, one system mapping a [`HudLayout`] field to its action (the engine's HUD button
/// listener, `UIPlayerHud::OnToolbarButton`). The press sounds and modal blocking are the registered
/// [`super::widgets::ButtonSound`] nodes': the frontmost registered rect under the cursor takes the press.
/// PORT: on press (the level-up indicator on release, event 1), like the engine's toolbar buttons.
#[allow(clippy::too_many_arguments, reason = "flat ECS/draw params")]
pub fn buttons(
    layout: Res<HudLayout>,
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    window: Res<Window>,
    (dialog, rift_map, bindings): (
        Res<gd_game::conversation::Conversation>,
        Res<gd_game::riftgates::RiftgateMap>,
        Res<super::keys::KeyBindings>,
    ),
    casters: Query<&gd_game_core::casting::Caster, With<gd_game_core::player::Player>>,
    mut row: ResMut<HotbarRow>,
    mut windows: super::window::Windows,
    indicator: Res<LevelUpIndicator>,
    mut folder: ResMut<super::menufolder::MenuFolder>,
    #[cfg(feature = "dev")] (hooks, time, mut fired, mut swap_hook): (
        Res<gd_game_core::hooks::Hooks>,
        Res<Time>,
        Local<usize>,
        Local<Option<Vec<f32>>>,
    ),
    (mut swap, mut compass, mut show_set): (
        MessageWriter<gd_game::weapon_sets::SwapWeapons>,
        MessageWriter<gd_game::compass::ToggleCompass>,
        MessageWriter<gd_game::hotbar::ShowSkillSet>,
    ),
    (button_sounds, gz): (
        Query<(&super::widgets::ButtonSound, &ChildOf, &InheritedVisibility)>,
        super::widgets::RootZ,
    ),
) {
    use super::window::Window;
    use gd_game::hotbar::ShowSkillSet;
    use gd_game::weapon_sets::SwapWeapons;
    let keys_free = dialog.view.is_none() && !rift_map.open;
    #[cfg(feature = "dev")]
    {
        let swap_hook = swap_hook.get_or_insert_with(|| hooks.ui.weapon_swap.clone());
        if let Some(i) = swap_hook.iter().position(|t| time.elapsed_secs() >= *t) {
            swap_hook.remove(i);
            info!("hook: weapon swap");
            swap.write(SwapWeapons { from_window: true });
        }
    }
    if bindings.just_pressed(super::keys::WEAPON_SWAP, &keys) && keys_free {
        swap.write(SwapWeapons { from_window: false });
    }
    // Quickbar Switch (43) / Show Alternate Hot Slot Set (62), `UIPlayerHud::HandleKey`: only while the
    // active skill set is 0 and the row below 2.
    let toggle = bindings.just_pressed(super::keys::QUICKBAR_SWITCH, &keys) && keys_free;
    let alternate = bindings.just_pressed(super::keys::SHOW_ALTERNATE_SET, &keys) && keys_free;
    if (toggle || alternate)
        && let Some(caster) = casters.single()
        && caster.set == 0
        && row.0 < 2
    {
        if toggle && caster.shown != 0 {
            row.0 = 0;
            show_set.write(ShowSkillSet::Reset);
        } else if toggle {
            row.0 = (row.0 + 1) % 2;
        } else {
            row.0 = 0;
            show_set.write(ShowSkillSet::Next);
        }
    }
    // A button field's action. The row-select button shares the quickbar rule (`UIPlayerHud::OnToolbarButton`,
    // `UIPlayerHud.rowSelectButton`).
    let mut press = |slot: HudSlot| match slot {
        HudSlot::WeaponSwap => {
            swap.write(SwapWeapons { from_window: false });
        }
        HudSlot::Compass => {
            compass.write(gd_game::compass::ToggleCompass);
        }
        HudSlot::RowSelect => {
            if let Some(caster) = casters.single()
                && caster.set == 0
                && row.0 < 2
            {
                let other_page = caster.shown != 0;
                if other_page || row.0 == 1 {
                    if !other_page {
                        row.0 = 0;
                    }
                    show_set.write(ShowSkillSet::Next);
                } else {
                    row.0 = 1;
                }
            }
        }
        HudSlot::Character => {
            windows.toggle(Window::Character);
            if windows.panels.character && windows.panels.tab == 0 {
                windows.panels.tab = 1;
            }
        }
        HudSlot::Skills => windows.toggle(Window::Skills),
        HudSlot::Quest => windows.toggle(Window::Journal),
        HudSlot::MiniMap if !rift_map.open => windows.toggle(Window::Map),
        HudSlot::Faction => windows.toggle(Window::Factions),
        HudSlot::Achievements => windows.toggle(Window::Achievements),
        HudSlot::LevelUpAttribute if !windows.panels.character => {
            windows.open(Window::Character);
            if windows.panels.tab == 0 {
                windows.panels.tab = 1;
            }
        }
        HudSlot::LevelUpSkill if !windows.panels.skills => windows.open(Window::Skills),
        HudSlot::MenuFolder => folder.open = !folder.open,
        HudSlot::LevelUp if indicator.0 => {
            windows.panels.devotion = false;
            windows.journal.open = false;
            windows.map.open = false;
            windows.open(Window::Skills);
        }
        _ => {}
    };
    #[cfg(feature = "dev")]
    while let Some((at, field)) = hooks.ui.hud_click.get(*fired)
        && time.elapsed_secs() >= *at
    {
        info!("hook: click {field}");
        if let Some(slot) = HudSlot::of_field(field) {
            press(slot);
        }
        *fired += 1;
    }
    let win = &*window;
    let Some(p) = super::cursor_px(win) else {
        return;
    };
    if indicator.0
        && let Some(r) = layout.rect(HudSlot::LevelUp)
        && super::contains(&r, p)
    {
        if mouse.just_released(MouseButton::Left) {
            press(HudSlot::LevelUp);
        }
        return;
    }
    if !mouse.just_pressed(MouseButton::Left) {
        return;
    }
    let Some(front) = super::widgets::frontmost(p, &button_sounds, &gz) else {
        return;
    };
    // Which action button it is: its [`HudLayout`] rect is the registered rect. A button only registers
    // a sound while it is drawn, so the draw's gates (folder open, points to spend) already hold.
    const ACTION_SLOTS: [HudSlot; 12] = [
        HudSlot::WeaponSwap,
        HudSlot::Compass,
        HudSlot::RowSelect,
        HudSlot::Character,
        HudSlot::Skills,
        HudSlot::Quest,
        HudSlot::MiniMap,
        HudSlot::Faction,
        HudSlot::Achievements,
        HudSlot::LevelUpAttribute,
        HudSlot::LevelUpSkill,
        HudSlot::MenuFolder,
    ];
    if let Some(slot) = ACTION_SLOTS
        .into_iter()
        .find(|s| layout.rect(*s) == Some(front.rect))
    {
        press(slot);
    }
}

/// The hotbar row shown (`UIPlayerHud.hotbarRow`: 0 or 1; 2 / 3 are the gamepad's), which the hot slot keys and the
/// hotbar use. `Grim Dawn.exe`: the key handler `InGameUI::HandleKeyEvent` reads the hot slot keys' row from it
/// (`InGameUI.shownHotbarRow`); it starts at 0 with the HUD and is not saved.
#[derive(Resource, Default)]
pub struct HotbarRow(pub usize);

/// A root node that Toggle UI leaves shown ([`toggle_ui`]): the game menu, the options window, the cursor, the
/// cinematic text, the credits and the dialog manager's prompt boxes (each in a root of its own).
#[derive(Component)]
pub struct KeepsShown;

/// A root node [`toggle_ui`] hid, with its display before.
#[derive(Component)]
pub struct ToggledOff(Display);

/// Toggle UI (action 60, default `]`) hides the HUD and the windows, and shows them again. `Grim Dawn.exe`:
/// the HUD key action `UIPlayerHud::HandleKeyAction` case 60 flips `UIPlayerHud.uiVisible` (1 from the constructor
/// `UIPlayerHud::UIPlayerHud`, read only by the draw); while it is 0 the HUD draw `UIPlayerHud::Render` skips
/// everything but the item spawn window (`UIPlayerHud.itemSpawnWindow`), the game
/// menu (`UIPlayerHud.gameMenuWindow`, `hudExitWindow`), the options window (`UIPlayerHud.optionsWindow`) and the
/// dialog manager's prompt boxes (`UIPlayerHud.dialogManager`).
/// Input is not gated: the hidden windows still take their keys and clicks. PORT: a hidden root gets
/// `Display::None`; the roots flagged [`KeepsShown`] stay; a prompt box is drawn in a [`KeepsShown`] root of its
/// own, so it stays while the window that asked hides. The flag lives for the session.
pub fn toggle_ui(
    mut commands: Commands,
    (keys, bindings, dialog, rift_map): (
        Res<ButtonInput<KeyCode>>,
        Res<super::keys::KeyBindings>,
        Res<gd_game::conversation::Conversation>,
        Res<gd_game::riftgates::RiftgateMap>,
    ),
    mut roots: Query<
        (Entity, &mut Node, Option<&ToggledOff>),
        (Without<ChildOf>, Without<KeepsShown>),
    >,
    mut hidden: Local<bool>,
    mut fresh: gd_game_core::session::NewSession,
) {
    if fresh.begun() {
        *hidden = false;
    }
    let mut flipped = false;
    if bindings.just_pressed(super::keys::TOGGLE_UI, &keys)
        && dialog.view.is_none()
        && !rift_map.open
    {
        *hidden = !*hidden;
        flipped = true;
    }
    if !*hidden && !flipped {
        return;
    }
    for (e, mut node, off) in &mut roots {
        if *hidden {
            if node.display == Display::None {
                continue;
            }
            if off.is_none() {
                commands.entity(e).try_put(ToggledOff(node.display));
            }
            node.display = Display::None;
        } else if let Some(off) = off {
            node.display = off.0;
            commands.entity(e).try_strip::<ToggledOff>();
        }
    }
}

/// The screen rect of the classic HUD's hidden level-up indicator button (a 60 x 60 button at the portrait
/// origin; the orb HUD's table has none).
pub fn level_up_button_rect(ui: &Ui) -> Option<URect> {
    let btn = ui
        .record(ui.hud_master())?
        .str(HudSlot::LevelUp.field())
        .and_then(|b| ui.record(b))?;
    let po = portrait_origin(ui)?;
    let f = |k: &str| btn.f32(k).unwrap_or(0.0);
    Some(URect::new(
        po.x + ui.sc(f("bitmapPositionX")),
        po.y + ui.sc(f("bitmapPositionY")),
        ui.sc(f("buttonXSize")),
        ui.sc(f("buttonYSize")),
    ))
}

pub fn button_rect_at(ui: &mut Ui, field: &str, origin: Vec2) -> Option<URect> {
    let rec = ui.record(ui.hud_master())?.str(field)?.to_string();
    let Widget::Button {
        up: Some(up), x, y, ..
    } = ui.widget(&rec)?
    else {
        return None;
    };
    let (_, sz) = ui.image(&up)?;
    Some(URect::new(
        origin.x + ui.sc(x),
        origin.y + ui.sc(y),
        ui.sc(sz.x as f32),
        ui.sc(sz.y as f32),
    ))
}

pub fn toolbar_origin(ui: &Ui) -> Option<Vec2> {
    let m = ui.record(ui.hud_master())?;
    let toolbar = ui
        .record(m.str("hudToolbar")?)
        .map(WindowDef::from_record)
        .unwrap_or_default();
    let t = toolbar.screen_rect(ui.screen.x, ui.screen.y, ui.s);
    Some(Vec2::new(t.x, t.y))
}

pub fn slot_rect(ui: &Ui, field: &str) -> Option<URect> {
    let to = toolbar_origin(ui)?;
    let rec = ui.record(ui.hud_master())?.str(field)?.to_string();
    let Widget::HotSlot { x, y, w, h, .. } = ui.widget(&rec)? else {
        return None;
    };
    let (w, h) = if w <= 0.0 || h <= 0.0 {
        (32.0, 32.0)
    } else {
        (w, h)
    };
    Some(URect::new(
        to.x + ui.sc(x),
        to.y + ui.sc(y),
        ui.sc(w),
        ui.sc(h),
    ))
}

/// Top-left of the `hudPortraitAndStatsSummary` anchor (screen px), placed
/// directly above the toolbar as in [`build`].
pub fn portrait_origin(ui: &Ui) -> Option<Vec2> {
    let m = ui.record(ui.hud_master())?;
    let toolbar = ui
        .record(m.str("hudToolbar")?)
        .map(WindowDef::from_record)
        .unwrap_or_default();
    let t = toolbar.screen_rect(ui.screen.x, ui.screen.y, ui.s);
    let portrait = ui
        .record(m.str("hudPortraitAndStatsSummary")?)
        .map(WindowDef::from_record)
        .unwrap_or_default();
    let mut p = portrait.screen_rect(ui.screen.x, ui.screen.y, ui.s);
    p.y = t.y - p.h;
    Some(Vec2::new(p.x, p.y))
}

/// A HUD button's state bitmaps ([`state_button`]); [`button_states`] shows one per cursor + press.
#[derive(Component)]
pub struct HudButton {
    slot: HudSlot,
    pub rect: URect,
    up: Handle<Image>,
    over: Option<Handle<Image>>,
    down: Option<Handle<Image>>,
    disabled: Option<Handle<Image>>,
    enabled: bool,
    toggled: bool,
}

/// Draws a HUD button with its four state bitmaps ([`HudButton`]) and registers its sounds + modal
/// blocking ([`super::widgets::ButtonSound`]). `ButtonStatic::Render`: the down
/// bitmap while the down flag is set, the disabled bitmap while disabled, `bitmapNameInFocus` while
/// hovered, else up. `enabled`: the button works; `toggled`: a toggle down while its window is open.
/// PORT: the loot filter button registers no sound here; the loot filter plays its own (the up sound on close too).
fn state_button(
    ui: &mut Ui,
    slot: HudSlot,
    rec: &str,
    origin: Vec2,
    enabled: bool,
    toggled: bool,
) -> Option<(Entity, URect)> {
    let Widget::Button {
        up: Some(up),
        over,
        down,
        disabled,
        x,
        y,
        ..
    } = ui.widget(rec)?
    else {
        return None;
    };
    let (up_h, size) = ui.image(&up)?;
    let load =
        |ui: &mut Ui, p: &Option<String>| p.as_deref().and_then(|p| ui.image(p)).map(|(h, _)| h);
    let over_h = load(ui, &over);
    let down_h = load(ui, &down);
    let dis_h = load(ui, &disabled);
    let r = URect::new(
        origin.x + ui.sc(x),
        origin.y + ui.sc(y),
        ui.sc(size.x as f32),
        ui.sc(size.y as f32),
    );
    let initial = if !enabled {
        dis_h.as_ref().unwrap_or(&up_h)
    } else if toggled {
        down_h.as_ref().or(over_h.as_ref()).unwrap_or(&up_h)
    } else {
        &up_h
    };
    let e = ui.quad(initial.clone(), r, None, Color::WHITE);
    ui.commands.entity(e).put(HudButton {
        slot,
        rect: r,
        up: up_h,
        over: over_h,
        down: down_h,
        disabled: dis_h,
        enabled,
        toggled,
    });
    if enabled
        && slot != HudSlot::LootFilter
        && let Some(brec) = ui.record(rec)
    {
        ui.record_button_sound(r, brec);
    }
    Some((e, r))
}

/// Shows each HUD button's state bitmap in place (`ButtonStatic::Render`): the
/// down bitmap while held over it (or toggled down), the disabled bitmap while unusable,
/// `bitmapNameInFocus` while hovered, else up. Under the game menu / options window no button hovers but the
/// options button ([`super::gamemenu::GameMenu::blocks_hud`]).
pub fn button_states(
    window: Res<Window>,
    buttons: Res<ButtonInput<MouseButton>>,
    (pause, menu): (
        Res<gd_game_core::pause::GamePause>,
        Res<super::gamemenu::GameMenu>,
    ),
    mut q: Query<(&HudButton, &mut ImageNode)>,
) {
    let p = super::cursor_px(&window);
    let pressed = buttons.pressed(MouseButton::Left);
    for (b, mut img) in &mut q {
        let hover =
            p.is_some_and(|p| super::contains(&b.rect, p)) && !menu.blocks_hud(&pause, b.slot);
        let h = if !b.enabled {
            b.disabled.as_ref().unwrap_or(&b.up)
        } else if b.toggled || (hover && pressed) {
            b.down.as_ref().or(b.over.as_ref()).unwrap_or(&b.up)
        } else if hover {
            b.over.as_ref().unwrap_or(&b.up)
        } else {
            &b.up
        };
        if img.image != *h {
            img.image = h.clone();
        }
    }
}

/// The hot slots' key labels by HUD master field: the bound key's name (`HotSlotButton::Update` reads
/// the action's primary, else secondary, key code and asks the input device for its name), the mouse
/// slots the `tagHUD_LeftMouse` / `tagHUD_RightMouse` tags. A rebind changes them (a layout change,
/// [`super::HudSig`]); [`view::collect`] publishes them.
pub fn slot_labels(
    bindings: &super::keys::KeyBindings,
    tags: &gd_formats::text::TagTable,
) -> [String; SKILL_SLOTS] {
    let bound = |action: u32| {
        let [p, s] = bindings.get(action);
        match if p != 0 { p } else { s } {
            0 => tags
                .get("tagKeybindUnassigned")
                .unwrap_or("tagKeybindUnassigned")
                .to_owned(),
            c => super::keys::key_name(c),
        }
    };
    core::array::from_fn(|i| match HudSlot::SKILL[i] {
        HudSlot::Evade => bound(super::keys::EVADE),
        HudSlot::PriPotion => bound(super::keys::DRINK_HEALTH),
        HudSlot::SecPotion => bound(super::keys::DRINK_ENERGY),
        HudSlot::PriSkill => tags.get("tagHUD_LeftMouse").unwrap_or("L").to_owned(),
        HudSlot::SecSkill => tags.get("tagHUD_RightMouse").unwrap_or("R").to_owned(),
        _ => bound(super::keys::HOT_SLOT_FIRST + (i - HudSlot::Hot1.index()) as u32),
    })
}

/// A hot slot's persistent state highlight (`HotSlotButton::Update` / `HotSlotOptionSkill::GetStatus`:
/// low energy → `highlightBlue`, wrong weapons → `highlightRed`, outside its form /
/// not learned → the dark rect). A running buff, toggle or aura shows no highlight of its own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SlotLook {
    #[default]
    None,
    Blue,
    Red,
    Dark,
}

/// A shown hot slot's state overlay ([`view::collect`] fills it, [`hot_slot_states`] draws it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HotSlotState {
    pub slot: HudSlot,
    pub look: SlotLook,
    /// Whether the slot can be activated now (the hover rect: green usable, red not).
    pub usable: bool,
    pub charges: Option<u32>,
}

const SLOT_STATE_ROOT: RootTag = RootTag("slot states");

#[derive(Component)]
pub struct SlotHighlight {
    slot: HudSlot,
    rect: URect,
    blue: Option<Handle<Image>>,
    red: Option<Handle<Image>>,
}

#[derive(Component)]
pub struct SlotRect {
    slot: HudSlot,
    rect: URect,
}

#[derive(Component)]
pub struct SlotCharge {
    slot: HudSlot,
    shown: Option<u32>,
}

/// A hot slot's icon quad, tinted by [`hot_slot_dim`].
#[derive(Component)]
pub struct SlotIcon;

/// The hot slots' disabled state. `UIPlayerHud::Update` disables every hot slot button
/// (`UIPlayerHud::SetHotSlotsDisabled`: the 40 skill slots, the potions, evade and the two mouse slots; also
/// `PlayerHotSlotCtrl`'s disable-hot-slots override) while any of the skills, devotion, trade (`hudMarketWindow`,
/// `hudFactionMarketWindow`, both enchanter windows, `hudCaravanWindow`, `hudTransmuterWindow`,
/// `hudItemAscensionWindow`), stack, potions, options or exit window is visible (or the `HandleKey` modifier flag
/// `UIPlayerHud.hotSlotKeyModifier`, set by one key action only: not ported); the character window does not. A
/// disabled button takes no key press (`HotSlotButton::Update` drops its pressed state while
/// `HotSlotButton.disabled` is set), so the hot slot, potion and evade keys do nothing then; it draws its up bitmap,
/// the slot's icon, tinted 0.6 (`ButtonStatic::Render`, `ButtonStatic::disabledTint`, [`hot_slot_dim`]). The mouse
/// buttons are not gated here: a click on one of those windows is the UI's already, and the world around them stays
/// clickable.
#[derive(SystemParam)]
pub struct HotSlotsGate<'w> {
    panels: Res<'w, super::UiPanels>,
    trade: Res<'w, crate::state::trade::Trade>,
    stack: Res<'w, super::stack::StackWindow>,
    potions: Res<'w, gd_game::cauldron::PotionWindow>,
    menu: Res<'w, super::gamemenu::GameMenu>,
    options: Res<'w, crate::state::options::OptionsWindow>,
}

impl HotSlotsGate<'_> {
    #[inline]
    pub fn disabled(&self) -> bool {
        self.panels.skills
            || self.panels.devotion
            || self.trade.open.is_some()
            || self.stack.open.is_some()
            || self.potions.open
            || self.menu.open
            || self.options.open
    }
}

/// Tints every hot slot icon by [`HotSlotsGate`].
pub fn hot_slot_dim(gate: HotSlotsGate, mut icons: Query<&mut ImageNode, With<SlotIcon>>) {
    let tint = if gate.disabled() {
        Color::srgb(0.6, 0.6, 0.6)
    } else {
        Color::WHITE
    };
    for mut img in &mut icons {
        if img.color != tint {
            img.color = tint;
        }
    }
}

/// The hot slots' state overlays (`HotSlotButton::Render` / `HotSlotButton::Update`): over the icon and the
/// cooldown wipe, one of the hover rect (green usable / red not), `highlightBlue`, `highlightRed` or
/// the dark rect, plus the charge count. Built per layout, animated in place from
/// [`super::HudVitals::hot_slots`]. The hover rect takes priority over the
/// persistent highlight (the draw's order). Under the game menu / options window no slot hovers
/// ([`super::gamemenu::GameMenu::blocks_hud`]).
#[allow(clippy::too_many_arguments, reason = "flat ECS/draw params")]
#[inline(never)]
pub fn hot_slot_states(
    mut fresh: gd_game_core::session::NewSession,
    mut commands: Commands,
    window: Res<Window>,
    data: Res<GameData>,
    vitals: Res<super::HudVitals>,
    layout: Res<HudLayout>,
    roots: gd_ui_kit::FrameRoots,
    frame: Res<anvil_app::frame::FrameCount>,
    mut last: Local<Option<(UVec2, bool, u32)>>,
    mut assets: gd_ui_kit::UiAssets,
    (pause, menu): (
        Res<gd_game_core::pause::GamePause>,
        Res<super::gamemenu::GameMenu>,
    ),
    (mut highlights, mut rects, mut charges, parents): (
        Query<(&SlotHighlight, &mut ImageNode, &mut Visibility)>,
        Query<(&SlotRect, &mut BackgroundColor, &mut Visibility), Without<SlotHighlight>>,
        Query<(Entity, &mut SlotCharge, &mut super::LiveText)>,
        Query<&ChildOf>,
    ),
) {
    if fresh.begun() {
        *last = None;
    }
    let win = &*window;
    let size = win.physical_size();
    if size.x == 0 || size.y == 0 {
        return;
    }
    let classic = assets.classic_hud();
    let scale = assets.scale(size).to_bits();
    let same = *last == Some((size, classic, scale));
    let kept = super::retire_roots(
        &mut commands,
        roots.of(SLOT_STATE_ROOT),
        frame.0,
        !same,
        false,
    );
    let cursor = super::cursor_px(win);
    let state = |slot: HudSlot| vitals.hot_slots.iter().find(|s| s.slot == slot);
    if same {
        for (h, mut img, mut vis) in &mut highlights {
            let hover = cursor.is_some_and(|p| super::contains(&h.rect, p))
                && !menu.blocks_hud(&pause, h.slot);
            let handle = match state(h.slot).map(|s| s.look) {
                Some(SlotLook::Blue) if !hover => h.blue.as_ref(),
                Some(SlotLook::Red) if !hover => h.red.as_ref(),
                _ => None,
            };
            if let Some(handle) = handle {
                if img.image != *handle {
                    img.image = handle.clone();
                }
                vis.set_if_neq(Visibility::Inherited);
            } else {
                vis.set_if_neq(Visibility::Hidden);
            }
        }
        for (r, mut bg, mut vis) in &mut rects {
            let s = state(r.slot);
            let hover = cursor.is_some_and(|p| super::contains(&r.rect, p))
                && !menu.blocks_hud(&pause, r.slot);
            let color = if hover {
                Some(if s.is_some_and(|s| s.usable) {
                    Color::srgba(0.0, 1.0, 0.0, 0.5)
                } else {
                    Color::srgba(1.0, 0.0, 0.0, 0.5)
                })
            } else if s.is_some_and(|s| s.look == SlotLook::Dark) {
                Some(Color::srgba(0.0, 0.0, 0.0, 0.75))
            } else {
                None
            };
            if let Some(color) = color {
                bg.set_if_neq(BackgroundColor(color));
                vis.set_if_neq(Visibility::Inherited);
            } else {
                vis.set_if_neq(Visibility::Hidden);
            }
        }
        for (e, mut c, mut live) in &mut charges {
            if kept != Some(parents.root_ancestor(e)) {
                continue;
            }
            let count = state(c.slot).and_then(|s| s.charges);
            if c.shown != count {
                c.shown = count;
                let text = count.map(|n| n.to_string()).unwrap_or_default();
                live.set(e, &text, &mut commands, &data, &mut assets);
            }
        }
        return;
    }
    *last = Some((size, classic, scale));
    let root = super::spawn_frame_root(&mut commands, SLOT_STATE_ROOT, frame.0, 1, &mut assets.seq);
    let mut ui = assets.ui(
        &mut commands,
        &data,
        root,
        assets.scale(size),
        1.0 / win.scale_factor(),
        size.as_vec2(),
    );
    let Some(m) = ui.record(ui.hud_master()) else {
        return;
    };
    for slot in HudSlot::SKILL {
        let Some(r) = layout.rect(slot) else {
            continue;
        };
        let Some(rec) = m.str(slot.field()).map(str::to_owned) else {
            continue;
        };
        let highlight = |ui: &mut Ui, key: &str| {
            ui.record(&rec)
                .and_then(|b| b.str(key).map(str::to_owned))
                .and_then(|p| ui.image(&p))
                .map(|(h, _)| h)
        };
        let blue = highlight(&mut ui, "highlightBlue");
        let red = highlight(&mut ui, "highlightRed");
        let e = ui
            .commands
            .spawn((
                ui.node(r),
                ImageNode::default(),
                Visibility::Hidden,
                SlotHighlight {
                    slot,
                    rect: r,
                    blue,
                    red,
                },
                UiSeq(ui.seq.tick()),
            ))
            .id();
        ui.commands.entity(ui.root).add_child(e);
        let e = ui
            .commands
            .spawn((
                ui.node(r),
                BackgroundColor(Color::NONE),
                Visibility::Hidden,
                SlotRect { slot, rect: r },
                UiSeq(ui.seq.tick()),
            ))
            .id();
        ui.commands.entity(ui.root).add_child(e);
        if let Some(Widget::HotSlot { text: tb, .. }) = ui.widget(&rec) {
            let at = super::TextAt::Box {
                tb,
                origin: Vec2::new(r.x, r.y),
            };
            let e = ui.live_text(at, "");
            ui.commands.entity(e).put(SlotCharge { slot, shown: None });
        }
    }
}

/// A skill's icon for a hot slot record: `isCircular` slots (the evade and
/// potion buttons in stock data) show the skill's `skillUpRoundBitmapName`
/// (`HotSlotButton::Update`: `HotSlotButton.circular` picks the option's
/// `GetRoundBitmapNameUp` over `GetBitmapNameUp`;
/// `HotSlotOptionPotionSkill` inherits the skill's round name), the others
/// `skillUpBitmapName`. PORT: the plain icon if a skill has no round one.
fn slot_icon(ui: &Ui, rec: &str, skill: Sym, book: &gd_sim::skills::SkillBook) -> Option<String> {
    let round = matches!(ui.widget(rec), Some(Widget::HotSlot { circular: true, .. }));
    let r = ui.data.db.get(skill.as_str())?;
    // `HotSlotOptionPotionSkill::GetBitmapNameUp` (the non-round name,
    // `HotSlotButton::Update`): a `Skill_ChargePotion`'s own bitmap (`UpdatePotionBitmap`'s combo
    // bitmap) when it has one, else the skill's.
    let combo = (!round)
        .then(|| potion_bitmap(ui.data.db, skill, book))
        .flatten()
        .map(|b| b.texture)
        .filter(|t| !t.is_empty());
    combo.or_else(|| {
        round
            .then(|| r.str("skillUpRoundBitmapName"))
            .flatten()
            .or(r.str("skillUpBitmapName"))
            .map(str::to_owned)
    })
}

/// A potion slot's combo bitmap, mask and mask offsets (`Skill_ChargePotion::GetPotionBitmap` /
/// `GetPotionMask` / `GetMaskTopOffset` / `GetMaskBottomOffset`,
/// `HotSlotOptionPotionSkill::GetBitmapMask`, `GetMaskTopOffset`).
pub fn potion_bitmap(
    db: &gd_formats::vfs::Database,
    skill: Sym,
    book: &gd_sim::skills::SkillBook,
) -> Option<gd_sim::potions::PotionBitmap> {
    let tree = gd_sim::potions::trees(db)
        .into_iter()
        .find(|t| t.potion == Some(skill))?;
    gd_sim::potions::potion_bitmap(db, book, &tree)
}

fn hot_slot(ui: &mut Ui, rec: &str, origin: Vec2, label: Option<&str>, icon: Option<&str>) {
    let Some(Widget::HotSlot {
        x,
        y,
        w,
        h,
        key_text,
        ..
    }) = ui.widget(rec)
    else {
        return;
    };
    let (w, h) = if w <= 0.0 || h <= 0.0 {
        (32.0, 32.0)
    } else {
        (w, h)
    };
    if let Some((img, _)) = icon.and_then(|i| ui.image(i)) {
        let r = URect::new(origin.x + ui.sc(x), origin.y + ui.sc(y), ui.sc(w), ui.sc(h));
        let e = ui.quad(img, r, None, Color::WHITE);
        ui.commands.entity(e).put(SlotIcon);
    }
    if let Some(label) = label {
        key_label(ui, rec, origin, label, key_text);
    }
}

pub fn key_label(ui: &mut Ui, rec: &str, origin: Vec2, label: &str, key_text: Option<String>) {
    let Some(Widget::HotSlot {
        x,
        y,
        key_text: own,
        ..
    }) = ui.widget(rec)
    else {
        return;
    };
    let Some(kt) = key_text.or(own) else { return };
    let Some(Widget::HotSlot { text: tb, .. }) = ui.widget(&kt) else {
        return;
    };
    let o = origin + Vec2::new(ui.sc(x), ui.sc(y));
    ui.text(&tb, o, label);
}

fn level_box(ui: &mut Ui, tb: &TextBox, origin: Vec2, level: u32) {
    ui.text(tb, origin, &level.to_string());
}

pub fn bar_field(ui: &mut Ui, rec: &str, origin: Vec2, stat: Stat) {
    let Some(Widget::BarGraph(bar)) = ui.widget(rec) else {
        return;
    };
    let empty = bar.empty.as_deref().and_then(|p| ui.image(p));
    let Some((full, full_size)) = bar.full.as_deref().and_then(|p| ui.image(p)) else {
        return;
    };
    let rect = bar_widget_rect(ui, &bar, origin, empty.as_ref().map(|e| e.1), full_size);
    if bar.render_background
        && let Some((h, _)) = &empty
    {
        ui.quad(h.clone(), rect, None, Color::WHITE);
    }
    let fill = ui.quad(
        full,
        rect,
        Some(URect::new(0.0, 0.0, 1.0, 1.0)),
        Color::WHITE,
    );
    // The cap is masked by the empty bitmap (none without one, `StatusBar::Render`).
    let cap = match (bar.cap.as_deref().and_then(|p| ui.image(p)), &empty) {
        (Some((h, size)), Some((mask, _))) => {
            Some((super::masked::quad(ui, h, mask.clone(), rect, rect), size))
        }
        _ => None,
    };
    // Health / energy orbs: "current/max" over the orb in the bar's
    // `FontStyle` (updated per frame by `orb_texts`).
    if matches!(stat, Stat::Health | Stat::Energy)
        && let Some(style) = bar.font_style.clone()
    {
        let e = ui
            .commands
            .spawn((
                ui.node(rect),
                ImageNode::default(),
                Visibility::Hidden,
                OrbText {
                    stat,
                    style,
                    rect,
                    shown: None,
                    scale: ui.s,
                    inv: ui.inv,
                },
                UiSeq(ui.seq.tick()),
            ))
            .id();
        ui.commands.entity(ui.root).add_child(e);
    }
    let comp = BarFill {
        bar,
        stat,
        rect,
        full_size,
        cap,
        inv: ui.inv,
        scale: ui.s,
    };
    ui.commands.entity(fill).put(comp);
}

fn bar_widget_rect(
    ui: &Ui,
    bar: &BarGraph,
    origin: Vec2,
    empty: Option<UVec2>,
    full: UVec2,
) -> URect {
    let (bw, bh) = bar.base_size(empty.map(|e| (e.x, e.y)), Some((full.x, full.y)));
    URect::new(
        origin.x + ui.sc(bar.x),
        origin.y + ui.sc(bar.y),
        ui.sc(bw),
        ui.sc(bh),
    )
}

/// portrait anchor, `hudExperienceBar` at the toolbar), as [`build`] draws it.
pub fn bar_rect(ui: &mut Ui, field: &str) -> Option<URect> {
    let origin = if field == "hudExperienceBar" {
        toolbar_origin(ui)?
    } else {
        portrait_origin(ui)?
    };
    let rec = ui.record(ui.hud_master())?.str(field)?.to_string();
    let Widget::BarGraph(bar) = ui.widget(&rec)? else {
        return None;
    };
    let empty = bar.empty.as_deref().and_then(|p| ui.image(p)).map(|e| e.1);
    let full = bar.full.as_deref().and_then(|p| ui.image(p))?.1;
    Some(bar_widget_rect(ui, &bar, origin, empty, full))
}

/// The floating minimap's area name (`UIPlayerHud::ToggleCompass`
/// mode 3; the map, its frame and icons are `localmap.rs`).
///
/// The label is the minimap's `TextString` (record
/// `map_regionnamedisplaycompass.dbr` loaded by `DetailMapWidget::Load`; text =
/// `Engine::GetAreaNameTag` localised, `DetailMapWidget::Update`): in mode 3 it is
/// moved to x = W − (width + 20), y = the HUD master's `floatingAreaNameY`
/// (unscaled), and its alignment set to right / top (`TextString.alignH` = 1, `TextString.alignV` = 0), so
/// the name ends 20 px from the right edge, above the map. Width =
/// round(`textBoxXSize` × scale) (`TextString::Load`).
fn minimap(ui: &mut Ui, area_tag: &str, name_y: f32) {
    if area_tag.is_empty() {
        return;
    }
    let Some(r) = ui.record(AREA_NAME) else {
        return;
    };
    let Some(style) = r.str("style").map(str::to_owned) else {
        return;
    };
    let name = ui.fonts.tag(area_tag).to_owned();
    let w = ui.text_width(&style, &name);
    ui.text_line(
        &style,
        Vec2::new(ui.screen.x - 20.0 - w, name_y),
        &name,
        1.0,
    );
}

pub fn animate_bars(
    time: Res<Time>,
    (values, vitals): (Res<HudValues>, Res<super::HudVitals>),
    mut bars: Query<(&BarFill, &mut Node, &mut ImageNode, &mut Visibility)>,
    mut caps: Query<(&mut Node, &mut Visibility), Without<BarFill>>,
) {
    for (b, mut node, mut img, mut vis) in &mut bars {
        let ratio = b.stat.ratio(&values, &vitals);
        let frame = b
            .bar
            .anim
            .map_or(0, |a| (time.elapsed_secs() * a.fps) as u32);
        let src = b.bar.fill_src(b.full_size.x, b.full_size.y, ratio, frame);
        let dst = b.bar.fill_dst(b.rect, ratio);
        vis.set_if_neq(if ratio > 0.0 {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
        super::set_node_rect(&mut node, dst, b.inv);
        super::set_image_src(&mut img, src);
        // Cap (`StatusBar::Render`): the cap bitmap's height (vertical;
        // its width horizontal) centred on the fill edge, across the whole
        // widget, masked by the empty bitmap over the widget rect, so it stays inside the orb at any level.
        if let Some((ce, csize)) = b.cap
            && let Ok((mut cn, mut cv)) = caps.get_mut(ce)
        {
            cv.set_if_neq(if ratio > 0.0 && ratio < 1.0 {
                Visibility::Inherited
            } else {
                Visibility::Hidden
            });
            let (cw, ch) = (
                (csize.x as f32 * b.scale).round(),
                (csize.y as f32 * b.scale).round(),
            );
            let cap = if b.bar.vertical {
                let edge = if b.bar.reverse { dst.y + dst.h } else { dst.y };
                URect::new(b.rect.x, edge - ch * 0.5, b.rect.w, ch)
            } else {
                let edge = if b.bar.reverse { dst.x } else { dst.x + dst.w };
                URect::new(edge - cw * 0.5, b.rect.y, cw, b.rect.h)
            };
            super::set_node_rect(&mut cn, cap, b.inv);
        }
    }
}

#[derive(Component)]
pub struct OrbText {
    stat: Stat,
    style: String,
    rect: URect,
    shown: Option<(i64, i64)>,
    scale: f32,
    inv: f32,
}

pub fn orb_texts(
    values: Res<super::HudVitals>,
    data: Res<GameData>,
    mut fonts: ResMut<super::text::FontCache>,
    mut images: ResMut<Assets<Image>>,
    mut q: Query<(&mut OrbText, &mut Node, &mut ImageNode, &mut Visibility)>,
) {
    for (mut o, mut node, mut img, mut vis) in &mut q {
        let (cur, max) = match o.stat {
            Stat::Health => (values.health, values.health_max),
            _ => (values.energy, values.energy_max),
        };
        // `GetCurrentLifeInt` for health, `GetCurrentMana` (≥ 0) for energy; the total truncated
        // (GrimDawn.exe `CharacterWindow::UpdatePage1`).
        let numbers = (
            if o.stat == Stat::Health {
                super::overhead::life_int(cur)
            } else {
                cur.max(0.0) as i64
            },
            max as i64,
        );
        if o.shown == Some(numbers) {
            continue;
        }
        o.shown = Some(numbers);
        let text = format!("{}/{}", numbers.0, numbers.1);
        let Some(mut style) = fonts.style(&data, &o.style) else {
            continue;
        };
        // PORT: the orb numbers are white in the real HUD (the style's red / green is not used).
        style.color0 = [1.0; 3];
        style.color1 = [1.0; 3];
        let Some(font) = fonts.font(&data, style.font) else {
            continue;
        };
        let size = style.scaled_size(o.scale);
        let Some(ti) = fonts.rasterize_cached(&mut images, font, &style, size, &text) else {
            continue;
        };
        let x = o.rect.x + (o.rect.w - ti.layout.width as f32) * 0.5 + ti.offset.x;
        let y = o.rect.y + (o.rect.h - ti.layout.height as f32) * 0.5 + ti.offset.y;
        super::set_node_rect(
            &mut node,
            URect::new(x.round(), y.round(), ti.size.x as f32, ti.size.y as f32),
            o.inv,
        );
        img.image = ti.image.clone();
        vis.set_if_neq(Visibility::Inherited);
    }
}
