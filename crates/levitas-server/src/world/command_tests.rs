//! Commands from the line to what comes of them, run in a flat world.

use super::*;

/// A flat world with the chunks around the origin loaded: grass at y = -61.
pub(super) fn world(name: &str) -> World {
    let dir = std::env::temp_dir().join(format!("levitas-cmd-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut w = World::new(dir).expect("temp world");
    for x in -2..=2 {
        for z in -2..=2 {
            w.ensure_chunk(x, z);
        }
    }
    w
}
