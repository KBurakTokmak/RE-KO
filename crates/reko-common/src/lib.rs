//! Shared types: game paths, packet defs, table schemas.

use std::path::{Path, PathBuf};

/// Env var pointing at the client install folder.
pub const GAME_DIR_ENV: &str = "REKO_GAME_DIR";

/// Ignored file holding the client folder chosen on first start.
pub const CLIENT_DIR_FILE: &str = "local-data/client-dir.txt";

fn read_saved(path: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(path).ok()?;
    let line = text.trim_start_matches('\u{feff}').lines().next()?.trim();
    (!line.is_empty()).then(|| PathBuf::from(line))
}

/// NPC quest scripts: `REKO_QUEST_SCRIPTS`, else the tracked `data/quest-scripts`
/// (current dir, then the repository root for `cargo test`). Empty when absent.
pub fn quest_scripts_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("REKO_QUEST_SCRIPTS").filter(|value| !value.is_empty()) {
        return PathBuf::from(dir);
    }
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    [PathBuf::from("."), repo_root]
        .iter()
        .map(|base| base.join("data/quest-scripts"))
        .find(|dir| dir.is_dir())
        .unwrap_or_default()
}

/// Client install dir: `REKO_GAME_DIR`, else the path saved in
/// `local-data/client-dir.txt` (current dir, then the repository root so
/// `cargo test` from a crate dir finds it), else an empty path so asset
/// loading fails and names the missing file.
pub fn game_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os(GAME_DIR_ENV).filter(|value| !value.is_empty()) {
        return PathBuf::from(dir);
    }
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    [PathBuf::from("."), repo_root]
        .iter()
        .find_map(|base| read_saved(&base.join(CLIENT_DIR_FILE)))
        .unwrap_or_default()
}
