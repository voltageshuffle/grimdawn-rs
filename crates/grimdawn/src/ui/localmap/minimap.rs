use super::*;

/// The root of the minimap's node tree: the map quad, the frame, the [`MiniQuad`] pool and the [`MiniLabel`].
pub(super) const MINI_ROOT: RootTag = RootTag("minimap");

/// Pool node `n` of the minimap: it draws the frame's `n`-th [`Quad`] (the icons in draw order, then the north
/// marker) and is `Display::None` while the frame has fewer.
pub(super) struct MiniQuad(usize);
anvil_ecs::components!(MiniQuad);

/// The holder of the hovered icon's name on the minimap: the name its lines were built for and their width (px).
pub(super) struct MiniLabel {
    name: String,
    width: f32,
}
anvil_ecs::components!(MiniLabel);

pub(super) struct Quad {
    image: Handle<Image>,
    rect: URect,
    angle: f32,
    alpha: f32,
}

impl Quad {
    /// `size` px centred on `c`, its corner on a whole pixel (as [`icon_node`]).
    fn centred(image: Handle<Image>, c: Vec2, size: Vec2, angle: f32, alpha: f32) -> Self {
        Self {
            image,
            rect: URect::new(
                (c.x - size.x * 0.5).round(),
                (c.y - size.y * 0.5).round(),
                size.x,
                size.y,
            ),
            angle,
            alpha,
        }
    }

    fn color(&self) -> Color {
        Color::WHITE.with_alpha(self.alpha)
    }

    fn turn(&self) -> UiTransform {
        UiTransform::from_rotation(self.angle)
    }
}

anvil_ecs::system_param! {
pub(super) struct MiniNodes<'w, 's> {
    roots: Roots<'w, 's>,
    quads: Query<
        'w,
        's,
        (
            &'static MiniQuad,
            &'static mut Node,
            &'static mut ImageNode,
            &'static mut UiTransform,
        ),
    >,
    labels: Query<'w, 's, (Entity, &'static MiniLabel, &'static mut Node), Without<MiniQuad>>,
}
}

/// What the minimap's tree was built for: the window (px), the physical → logical factor's bits, the map image,
/// the bits of the two alphas ([`map_alphas`]), the compass mode, the HUD style and the UI scale's bits.
pub(super) type MiniLayout = (UVec2, u32, AssetId<Image>, [u32; 2], u8, bool, u32);

#[derive(Clone, PartialEq)]
pub(super) struct CompassGeometry {
    rect: URect,
    zoom: f32,
    /// The frame bitmap and whether it is centred on the map (else its top-left corner is the map's).
    frame: (&'static str, bool),
    /// The map is drawn in the HUD table's floating alphas ([`map_alphas`]); otherwise in 1.
    floating: bool,
}

/// The minimap per compass mode on a `w` px wide screen at UI scale `s`; `compass` is the top-left corner of the
/// HUD table's `hudCompass` window. `UIPlayerHud::ToggleCompass` (positions right-aligned: x = W − value),
/// `UIPlayerHud::Render` (frame per mode: 0 `hud_compasssmall`, 1 `hud_compasslarge`, 2 `hud_compassclosed`,
/// 3 `hud_compassfloating`, 4 `hud_compassfloatinglarge`, drawn at the map's corner; the two floating ones centred
/// on it by `UIMinimap::SetSize`) and `DetailMapWidget::Update` (zoom 30 in mode 4, else 20):
/// - mode 3: a 160·s px map at (W − (160·s + 20), 50·s), mode 4: 246·s px at (W − (246·s + 25), 50·s), both in
///   the floating alphas;
/// - with (X, Y) the window's corner, the five values 110, 160, 246, X + 5 and Y + 9 are each scaled by s (the
///   window's already-scaled corner is scaled again): mode 1 a 160·s map at (W − (s(X + 5) + 160·s), s(Y + 9));
///   mode 0 a 110·s map at (W − (s(X + 5) + 12 + 110·s), 50·s + s(Y + 9) − 8); both in alpha 1;
/// - mode 2: the map is closed (size 0; `hud_compassclosed.tex` is fully transparent): `None`.
pub(super) fn compass_geometry(mode: u8, w: f32, s: f32, compass: Vec2) -> Option<CompassGeometry> {
    let (x5, y9) = (s * (compass.x + 5.0), s * (compass.y + 9.0));
    let at = |x: f32, y: f32, side: f32| {
        let side = (side * s).round();
        URect::new((w - (x + side)).round(), y.round(), side, side)
    };
    Some(match mode {
        2 => return None,
        0 => CompassGeometry {
            rect: at(x5 + 12.0, (160.0 - 110.0) * s + y9 - 8.0, 110.0),
            zoom: 20.0,
            frame: ("ui/hud/hud_compasssmall.tex", false),
            floating: false,
        },
        1 => CompassGeometry {
            rect: at(x5, y9, 160.0),
            zoom: 20.0,
            frame: ("ui/hud/hud_compasslarge.tex", false),
            floating: false,
        },
        4 => CompassGeometry {
            rect: at(25.0, 50.0 * s, 246.0),
            zoom: 30.0,
            frame: ("ui/hud/hud_compassfloatinglarge.tex", true),
            floating: true,
        },
        // 3 (any other value is left unplaced by the engine; the button's next press makes it 2).
        _ => CompassGeometry {
            rect: at(20.0, 50.0 * s, 160.0),
            zoom: 20.0,
            frame: ("ui/hud/hud_compassfloating.tex", true),
            floating: true,
        },
    })
}

/// The top-left corner of the HUD table's `hudCompass` window ([`compass_geometry`]), (0, 0) without one.
pub(super) fn compass_window(
    data: &GameData,
    options: &gd_game_core::options::GameOptions,
    w: f32,
    h: f32,
    s: f32,
) -> Vec2 {
    let rec = data
        .db
        .get(gd_ui_kit::master(gd_ui_kit::classic(Some(options))))
        .and_then(|t| t.str("hudCompass").and_then(|p| data.db.get(p)));
    rec.map_or(Vec2::ZERO, |r| {
        let rc = WindowDef::from_record(r).screen_rect(w, h, s);
        Vec2::new(rc.x, rc.y)
    })
}

/// The HUD minimap in the compass mode's geometry ([`compass_geometry`]): the map image is composited again when
/// its view or the explored ground changed; the tree ([`MINI_ROOT`]) is built once per [`MiniLayout`].
#[allow(clippy::too_many_arguments)] // borrowed game state passed flat; a params struct would cost a copy
#[inline(never)]
pub(super) fn minimap(
    mut commands: Commands,
    window: Res<Window>,
    data: Res<GameData>,
    world: Option<Res<gd_game_core::save::MapLayout>>,
    fog: Option<Res<gd_game::fog::FogOfWar>>,
    rt: Option<NonSend<gd_game_core::story::StoryRuntime>>,
    (cams, player, mut src): Scene,
    pause: Res<gd_game_core::pause::GamePause>,
    mut nodes: MiniNodes,
    panels: Res<gd_ui::UiPanels>,
    mut tiles: ResMut<MapTiles>,
    mut assets: gd_ui_kit::UiAssets,
    (
        mut map,
        mut built,
        mut fresh,
        options,
        compass,
        mut icons,
        mut placed,
        mut quads,
        mut hover_name,
        mut hud_table,
    ): (
        Local<(Option<MapCache>, Option<(UVec2, AssetId<Image>)>)>,
        Local<Option<MiniLayout>>,
        gd_game_core::session::NewSession,
        Res<gd_game_core::options::GameOptions>,
        Option<Res<gd_game::compass::CompassMode>>,
        Local<Vec<MapIcon>>,
        Local<Vec<(Vec2, u32, f32)>>,
        Local<Vec<Quad>>,
        Local<String>,
        // The HUD table's compass corner ([`compass_window`]) and floating alphas ([`map_alphas`]) per
        // (HUD style, window, UI scale bits).
        Local<Option<((bool, UVec2, u32), Vec2, (f32, f32))>>,
    ),
) {
    if fresh.begun() {
        *map = Default::default();
        *built = None;
        *hud_table = None;
    }
    let mode = compass.map_or(gd_game::compass::NEW_CHARACTER_MODE, |c| c.0);
    let (win, Some(world), Some((cam_t, cam))) = (&*window, world, cams.single()) else {
        return;
    };
    let size = win.physical_size();
    if size.x == 0 {
        return;
    }
    let s = assets.scale(size);
    let (w, h) = (size.x as f32, size.y as f32);
    let table_key = (gd_ui_kit::classic(Some(&options)), size, s.to_bits());
    let (compass_at, alphas) = match &*hud_table {
        Some((k, at, al)) if *k == table_key => (*at, *al),
        _ => {
            let at = compass_window(&data, &options, w, h, s);
            let al = map_alphas(&data, &options);
            *hud_table = Some((table_key, at, al));
            (at, al)
        }
    };
    let geometry = compass_geometry(mode, w, s, compass_at);
    let Some(geometry) = geometry.filter(|_| !panels.devotion) else {
        nodes.roots.despawn(&mut commands, MINI_ROOT);
        *built = None;
        return;
    };
    let rect = geometry.rect;
    let side = rect.w;
    let a = map_axes(cam_t, &options);
    let centre = Vec2::new(cam.target.x, cam.target.z);
    let mpp = geometry.zoom * 3.0 / side;
    let view = view_of(centre, a, mpp, side, side);
    // The map image: cut from the cache when the view moved a whole pixel, or the cache or the image changed.
    let px = UVec2::splat(side as u32);
    let target = MapTiles::target(&mut tiles.mini, &mut assets.images, px);
    let story = rt.as_ref().map(|r| &r.story);
    let dungeon = story
        .as_ref()
        .and_then(|s| s.endless.dungeon.as_ref().map(|d| d.id));
    let (cache, cut) = &mut *map;
    let (o, drawn) = MapCache::update(
        cache,
        &mut MapSource {
            tiles: &mut tiles,
            map: &world.0,
            vfs: data.vfs,
            fog: fog.as_deref(),
            fog_new: fog.as_ref().is_some_and(|f| f.is_added()),
            minimap: true,
            endless: story.map(|s| &s.endless),
            dungeon,
        },
        &view,
        px,
        MAP_MARGIN,
    );
    if (drawn || *cut != Some((o, target.id())))
        && let Some(c) = cache.as_ref()
        && let Some(img) = assets.images.get_mut(&target)
    {
        *cut = Some((o, target.id()));
        let mut buf = img.data.take().unwrap_or_default();
        c.disc(o, px.x, &mut buf);
        img.data = Some(buf);
    }
    let shown = cache.as_ref().map_or(view, |c| c.shown(o));
    let pl = player
        .single()
        .map(|t| (t.translation, t.rotation * Vec3::Z));
    gather(
        &data,
        &assets.fonts,
        story,
        pl,
        &mut src,
        centre,
        geometry.zoom * 1.5 + GATHER_MARGIN,
        &mut icons,
    );
    let r = side * 0.5;
    placed.clear();
    for (n, i) in icons.iter().enumerate() {
        let sp = shown.screen([i.at.x, i.at.z]);
        let mut p = (Vec2::new(sp[0], sp[1]) - Vec2::splat(r)).round();
        if p.length() > r - 2.0 {
            if matches!(i.kind, 2 | 5 | 14) {
                continue;
            }
            p = p.normalize() * (r - 2.0);
        }
        let angle = i.facing.filter(|_| turns(i.kind)).map_or(0.0, |f| {
            let q = shown.screen([i.at.x + f.x, i.at.z + f.z]);
            angle_of(Vec2::new(q[0], q[1]) - Vec2::new(sp[0], sp[1]))
        });
        // A Custom quad's offset: px × widget width / 120 (`DetailMapWidget::RenderMinimapIcons`).
        let off = i.screen_offset(angle, side / 120.0);
        placed.push((p + off + Vec2::new(rect.x + r, rect.y + r), n as u32, angle));
    }
    placed.sort_by_key(|&(_, i, _)| icons[i as usize].kind != 14);
    let cursor = gd_ui_kit::cursor_px(win).filter(|_| !pause.menu);
    let isz = (16.0 * s).round();
    let hover = cursor.and_then(|c| {
        placed.iter().rev().find_map(|&(p, i, _)| {
            let i = &icons[i as usize];
            if i.kind == 14 || (c - p).length() >= isz * 0.5 {
                return None;
            }
            (!src.label(&i.name, &assets.fonts, story).is_empty()).then_some((p, i))
        })
    });
    let inv = 1.0 / win.scale_factor();
    let (map_a, marker_a) = if geometry.floating {
        alphas
    } else {
        (1.0, 1.0)
    };
    let layout: MiniLayout = (
        size,
        inv.to_bits(),
        target.id(),
        [map_a.to_bits(), marker_a.to_bits()],
        mode,
        assets.classic_hud(),
        s.to_bits(),
    );
    let mut live = nodes.roots.of(MINI_ROOT);
    let kept = match (live.next(), live.next()) {
        (Some(root), None) if built.as_ref() == Some(&layout) => Some(root),
        _ => None,
    };
    let root = match kept {
        Some(root) => root,
        None => {
            nodes.roots.despawn(&mut commands, MINI_ROOT);
            gd_ui_kit::spawn_hud_overlay(&mut commands, MINI_ROOT, &mut assets.seq)
        }
    };
    *built = Some(layout);
    let mut ui = assets.ui(&mut commands, &data, root, s, inv, size.as_vec2());
    hover_name.clear();
    let hover = hover.map(|(p, i)| {
        hover_name.push_str(&src.label(&i.name, ui.fonts, story));
        (p, hover_name.as_str())
    });
    if kept.is_none() {
        ui.quad_stretch(target, rect, Color::WHITE.with_alpha(map_a));
        let (frame, centred) = geometry.frame;
        if let Some((img, fs)) = ui.image(frame) {
            let (fw, fh) = (ui.sc(fs.x as f32), ui.sc(fs.y as f32));
            let (dx, dy) = if centred {
                (((rect.w - fw) * 0.5).trunc(), ((rect.h - fh) * 0.5).trunc())
            } else {
                (0.0, 0.0)
            };
            ui.quad(
                img,
                URect::new(rect.x + dx, rect.y + dy, fw, fh),
                None,
                Color::WHITE,
            );
        }
    }
    quads.clear();
    for &(p, i, angle) in placed.iter() {
        let i = &icons[i as usize];
        let Some((img, ts)) = icon_image(&mut ui, i, false, false) else {
            continue;
        };
        let sz = match i.kind {
            17 => Vec2::splat((22.0 * s).round()),
            14 => ts.as_vec2() * i.scale * side / 120.0,
            _ => Vec2::splat(isz),
        };
        quads.push(Quad::centred(img, p, sz, angle, map_a));
    }
    let n = Vec3::new(-1.0, 0.0, -1.0).normalize();
    let (c0, c1) = (
        view.screen([centre.x, centre.y]),
        view.screen([centre.x + n.x, centre.y + n.z]),
    );
    let dir = (Vec2::new(c1[0], c1[1]) - Vec2::new(c0[0], c0[1])).normalize_or_zero();
    if let Some((img, ns)) = ui.image("ui/mapaerial/mapsymbol_north.tex") {
        let sz = Vec2::new(ui.sc(ns.x as f32), ui.sc(ns.y as f32));
        let c = Vec2::new(rect.x + r, rect.y + r) + dir * r;
        quads.push(Quad::centred(img, c, sz, angle_of(dir), marker_a));
    }
    let mut pool = 0;
    if kept.is_some() {
        for (slot, mut node, mut image, mut turn) in &mut nodes.quads {
            pool = pool.max(slot.0 + 1);
            let Some(q) = quads.get(slot.0) else {
                if node.display != Display::None {
                    node.display = Display::None;
                }
                continue;
            };
            node.set_if_neq(ui.node(q.rect));
            if image.image != q.image {
                image.image = q.image.clone();
            }
            if image.color != q.color() {
                image.color = q.color();
            }
            turn.set_if_neq(q.turn());
        }
    }
    for (n, q) in quads.iter().enumerate().skip(pool) {
        let e = ui.quad_stretch(q.image.clone(), q.rect, q.color());
        ui.commands.entity(e).insert((MiniQuad(n), q.turn()));
    }
    let label_at = |p: Vec2, width: f32| {
        URect::new(
            (p.x - isz * 0.5 - width - 3.0).round(),
            (p.y - isz * 0.5 + 5.0).round(),
            size.x as f32,
            size.y as f32,
        )
    };
    let mut shown = false;
    for (e, label, mut node) in &mut nodes.labels {
        match hover.filter(|(_, name)| kept.is_some() && !shown && *name == label.name) {
            Some((p, _)) => {
                shown = true;
                node.set_if_neq(ui.node(label_at(p, label.width)));
            }
            None => {
                ui.commands.entity(e).try_despawn();
            }
        }
    }
    if let (false, Some((p, name))) = (shown, hover) {
        let width = name
            .lines()
            .map(|l| ui.text_width(NAME_STYLE, l))
            .fold(0.0, f32::max);
        let lh = ui.line_height(NAME_STYLE);
        let node = ui.node(label_at(p, width));
        let holder = ui
            .commands
            .spawn((
                MiniLabel {
                    name: name.to_owned(),
                    width,
                },
                node,
                ZIndex(1),
                UiSeq(ui.seq.tick()),
            ))
            .id();
        ui.commands.entity(root).add_child(holder);
        ui.root = holder;
        for (k, l) in name.lines().enumerate() {
            ui.text_line(NAME_STYLE, Vec2::new(0.0, (k as f32 * lh).round()), l, 1.0);
        }
    }
}
