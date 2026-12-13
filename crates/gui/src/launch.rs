//! What the app was asked to do on start: Explorer menu verbs, a `.burno` file, or paths.
//! Also the argv a second instance forwards to the running one.

use serde::Serialize;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Image types the "Burn image" verb is offered for.
pub const IMAGE_EXTS: &[&str] = &["iso", "img", "cue", "nrg", "mds", "ccd"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "paths", rename_all = "lowercase")]
pub enum Launch {
    /// Plain start.
    None,
    /// Open a `.burno` project.
    Project(PathBuf),
    /// Add files and folders to the data project.
    Data(Vec<PathBuf>),
    /// Burn this image.
    Image(PathBuf),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Startup {
    /// `--register-explorer`: write the Explorer menu entries and exit.
    Register,
    /// `--unregister-explorer`: remove them and exit.
    Unregister,
    Run(Launch),
}

fn ext(p: &Path) -> String {
    p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

/// Parse argv (without the program name). Relative paths are joined to `cwd`.
pub fn parse(args: &[OsString], cwd: &Path) -> Startup {
    let mut mode = "";
    let mut paths = Vec::new();
    for a in args {
        match a.to_str() {
            Some("--register-explorer") => return Startup::Register,
            Some("--unregister-explorer") => return Startup::Unregister,
            Some("--add") => mode = "add",
            Some("--image") => mode = "image",
            Some(s) if s.starts_with("--") => {} // unknown flags are ignored, never treated as paths
            _ => paths.push(cwd.join(a)),
        }
    }
    if paths.is_empty() {
        return Startup::Run(Launch::None);
    }
    let one = paths.len() == 1;
    let launch = match mode {
        "image" => Launch::Image(paths.swap_remove(0)),
        "add" => Launch::Data(paths),
        _ if one && ext(&paths[0]) == "burno" => Launch::Project(paths.swap_remove(0)),
        _ if one && IMAGE_EXTS.contains(&ext(&paths[0]).as_str()) => Launch::Image(paths.swap_remove(0)),
        _ => Launch::Data(paths),
    };
    Startup::Run(launch)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(v: &[&str]) -> Startup {
        let a: Vec<OsString> = v.iter().map(OsString::from).collect();
        parse(&a, Path::new("/home/u"))
    }

    #[test]
    fn verbs_and_paths() {
        assert_eq!(p(&[]), Startup::Run(Launch::None));
        assert_eq!(p(&["--register-explorer"]), Startup::Register);
        assert_eq!(p(&["--unregister-explorer"]), Startup::Unregister);
        assert_eq!(
            p(&["--add", "a.txt", "/x/dir"]),
            Startup::Run(Launch::Data(vec!["/home/u/a.txt".into(), "/x/dir".into()]))
        );
        assert_eq!(p(&["--image", "d.iso"]), Startup::Run(Launch::Image("/home/u/d.iso".into())));
        assert_eq!(p(&["/p/My.BURNO"]), Startup::Run(Launch::Project("/p/My.BURNO".into())));
        assert_eq!(p(&["/p/x.CUE"]), Startup::Run(Launch::Image("/p/x.CUE".into())));
        assert_eq!(
            p(&["/p/a.iso", "/p/b.iso"]),
            Startup::Run(Launch::Data(vec!["/p/a.iso".into(), "/p/b.iso".into()]))
        );
        assert_eq!(p(&["--weird", "f"]), Startup::Run(Launch::Data(vec!["/home/u/f".into()])));
        let j = serde_json::to_string(&Launch::Image("/a.iso".into())).unwrap();
        assert_eq!(j, r#"{"kind":"image","paths":"/a.iso"}"#);
        assert_eq!(serde_json::to_string(&Launch::None).unwrap(), r#"{"kind":"none"}"#);
    }
}
