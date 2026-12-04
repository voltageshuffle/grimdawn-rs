//! `effects/portalenvmapped*.ssh`: the Shattered Realm portal's starfield
//! (`endlessdungeon_portal01a.msh`, `envmapTexture` a cube map).
//!
//! DirectX11 programs (`effects/portalenvmapped.ssh`),
//! technique `emissiveStyle` (sort 6500): the VS reflects the eye ray about the
//! world normal, R = I − 2(I·N)N with I = normalize(position − cameraOrigin);
//! `emmisivePS`: rgb = cube(normalize(R)).rgb · base.rgb, a = base.a; blend
//! SrcAlpha / InvSrcAlpha, cull back. PORT: drawn in the main view only (not the glow view).
use super::material::PassStates;
use crate::prelude::*;

#[derive(Debug, Clone)]
pub struct EnvmapMaterial {
    pub base: Handle<Image>,
    pub envmap: Handle<Image>,
    pub states: PassStates,
}
