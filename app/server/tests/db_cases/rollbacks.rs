//! The rollback scripts, read from their folder: a new migration needs no change in the tests that
//! step a database back past it.
use sqlx::AssertSqlSafe;

/// The scripts that undo every migration after `version`, the newest first.
pub fn scripts_after(version: u32) -> Vec<String> {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/rollback");
    let mut found: Vec<(u32, std::path::PathBuf)> = std::fs::read_dir(folder)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter_map(|path| {
            let name = path.file_name()?.to_str()?;
            Some((name.split_once('_')?.0.parse().ok()?, path))
        })
        .filter(|(at, _)| *at > version)
        .collect();
    found.sort_unstable_by(|a, b| b.cmp(a));
    found
        .iter()
        .map(|(_, path)| std::fs::read_to_string(path).unwrap())
        .collect()
}

/// All of them as one text to run: the database is at `version` afterwards.
pub fn back_to(version: u32) -> AssertSqlSafe<String> {
    AssertSqlSafe(scripts_after(version).concat())
}
