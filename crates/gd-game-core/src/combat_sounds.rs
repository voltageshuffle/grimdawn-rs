//! The sound records of FX paks.

/// The sound an FX pak record plays as it starts: an `FxPak`'s
/// `activateSound`, a class-less `charfxpak.tpl` record's `startSound`.
pub fn fx_pak_sound(pak: &gd_formats::arz::Record) -> Option<&'static str> {
    let k = if pak.class == "FxPak" {
        "activateSound"
    } else {
        "startSound"
    };
    pak.str(k)
}
