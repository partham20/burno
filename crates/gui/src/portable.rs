//! Portable mode: a file named `burno-portable` next to the executable keeps all app data in
//! `burno-data\` beside it, and turns off in-place updates (the installer would not match).

use std::path::{Path, PathBuf};

pub const MARKER: &str = "burno-portable";

/// The portable data folder, if `exe` runs in portable mode.
pub fn data_dir(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    dir.join(MARKER).is_file().then(|| dir.join("burno-data"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_switches_mode() {
        let d = std::env::temp_dir().join(format!("burno-portable-test-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let exe = d.join("burno-gui.exe");
        assert_eq!(data_dir(&exe), None);
        std::fs::write(d.join(MARKER), "").unwrap();
        assert_eq!(data_dir(&exe), Some(d.join("burno-data")));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
