//! Mounts the install as the [`GameData`] resource at startup.
use crate::prelude::*;
use gd_game_core::data::GameData;

/// Mounts the install at `root` (resolved once by the binary) as the [`GameData`] resource.
pub struct DataPlugin {
    pub root: String,
}

impl Plugin for DataPlugin {
    fn build(&self, app: &mut App) {
        let root = &self.root;
        #[cfg(feature = "dev")]
        let t = anvil_platform::time::Instant::now();
        // A missing or corrupt install ends the process.
        let data = GameData::open(root).or_abort();
        #[cfg(feature = "dev")]
        if app
            .world()
            .get_resource::<gd_game_core::hooks::Hooks>()
            .is_some_and(|h| h.session.survival.is_some())
            && let Err(e) = data.set_mod(Some(gd_formats::vfs::SURVIVAL_MOD))
        {
            error!("GD_SURVIVAL: the Crucible does not mount: ", e);
        }
        #[cfg(feature = "dev")]
        info!(
            "mounted ",
            data.vfs.paths().count(),
            " files, ",
            data.db.len(),
            " records from ",
            root,
            " in ",
            Fixed(t.elapsed().as_secs_f64() * 1e3, 1),
            " ms"
        );
        app.insert_resource(data);
    }
}
