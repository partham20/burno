//! `.burno` project files and the `burno` command lines they turn into.
//!
//! A project holds what goes on the disc (data files, audio tracks or an image) and how to burn
//! it. Every burn the GUI starts is the same command line the CLI would run; [`Project::args`]
//! builds it and the GUI shows it, so a project can be repeated from a script.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Current file format version.
pub const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProjectFile {
    pub burno: u32,
    pub project: Project,
    #[serde(default)]
    pub burn: BurnSettings,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Project {
    Data(DataProject),
    Audio(AudioProject),
    Image(ImageProject),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DataProject {
    pub label: Option<String>,
    pub paths: Vec<PathBuf>,
    /// UDF revision ("1.02", "2.01", "2.50", "2.60"); `None` = ISO 9660 + Joliet only.
    pub udf: Option<String>,
    pub no_joliet: bool,
    /// "dvd" or "bd".
    pub video: Option<String>,
    pub boot: Option<String>,
    pub efi: Option<String>,
    pub keep_folder: bool,
    /// Leave the disc appendable.
    pub multisession: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioProject {
    pub tracks: Vec<PathBuf>,
    /// Seconds of silence between tracks.
    pub gap: f64,
    pub cd_text: bool,
    pub title: Option<String>,
    pub performer: Option<String>,
    pub mcn: Option<String>,
}

impl DataProject {
    /// File system options shared by `burn` and `mkiso`.
    pub fn fs_args(&self) -> Vec<String> {
        let mut a = Vec::new();
        if let Some(l) = self.label.as_ref().filter(|l| !l.is_empty()) {
            a.extend(["--label".into(), l.clone()]);
        }
        if let Some(u) = &self.udf {
            a.extend(["--udf".into(), u.clone()]);
        }
        if self.no_joliet {
            a.push("--no-joliet".into());
        }
        if let Some(v) = &self.video {
            a.extend(["--video".into(), v.clone()]);
        }
        if let Some(b) = self.boot.as_ref().filter(|x| !x.is_empty()) {
            a.extend(["--boot".into(), b.clone()]);
        }
        if let Some(e) = self.efi.as_ref().filter(|x| !x.is_empty()) {
            a.extend(["--efi".into(), e.clone()]);
        }
        if self.keep_folder {
            a.push("--keep-folder".into());
        }
        a
    }

    /// `burno mkiso` arguments writing this project to `out`.
    pub fn mkiso_args(&self, out: &Path) -> Result<Vec<String>, String> {
        if self.paths.is_empty() {
            return Err("add files or folders".into());
        }
        let mut a = vec!["mkiso".to_string(), s(out)];
        a.extend(self.paths.iter().map(|p| s(p)));
        a.extend(self.fs_args());
        Ok(a)
    }
}

impl Default for AudioProject {
    fn default() -> Self {
        AudioProject { tracks: Vec::new(), gap: 2.0, cd_text: false, title: None, performer: None, mcn: None }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ImageProject {
    /// .iso/.img, .cue, .nrg, .mds or .ccd
    pub image: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BurnSettings {
    /// One or more drives (letters, indexes or paths); several burn the same data in parallel.
    pub drives: Vec<String>,
    /// Write speed in x; `None` = maximum.
    pub speed: Option<f64>,
    /// Simulation (laser off).
    pub test: bool,
    pub verify: bool,
    pub tao: bool,
    pub no_opc: bool,
    pub no_bufe: bool,
    pub overburn: bool,
    /// DVD+R DL: blocks on layer 0.
    pub layer_break: Option<u32>,
}

impl Default for BurnSettings {
    fn default() -> Self {
        BurnSettings {
            drives: Vec::new(),
            speed: None,
            test: false,
            verify: true,
            tao: false,
            no_opc: false,
            no_bufe: false,
            overburn: false,
            layer_break: None,
        }
    }
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn num(x: f64) -> String {
    if x.fract() == 0.0 {
        format!("{}", x as i64)
    } else {
        format!("{x}")
    }
}

impl ProjectFile {
    pub fn new(project: Project) -> Self {
        ProjectFile { burno: VERSION, project, burn: BurnSettings::default() }
    }

    /// Short description for the queue.
    pub fn title(&self) -> String {
        match &self.project {
            Project::Data(d) => {
                let what = match d.video.as_deref() {
                    Some("dvd") => "DVD-Video",
                    Some("bd") => "BD-Video",
                    _ => "Data disc",
                };
                match &d.label {
                    Some(l) => format!("{what} \"{l}\""),
                    None => format!("{what}, {} item(s)", d.paths.len()),
                }
            }
            Project::Audio(a) => format!("Audio CD, {} track(s)", a.tracks.len()),
            Project::Image(i) => {
                format!("Image {}", i.image.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
            }
        }
    }

    /// `burno` arguments (without the program name and platform options) that burn this project.
    pub fn args(&self) -> Result<Vec<String>, String> {
        let b = &self.burn;
        if b.drives.is_empty() {
            return Err("choose a drive".into());
        }
        let mut a: Vec<String> = Vec::new();
        let cd_flags = |a: &mut Vec<String>| {
            if let Some(x) = b.speed {
                a.extend(["--speed".into(), num(x)]);
            }
            for (on, f) in [
                (b.test, "--test"),
                (b.tao, "--tao"),
                (b.no_opc, "--no-opc"),
                (b.no_bufe, "--no-bufe"),
                (b.overburn, "--overburn"),
            ] {
                if on {
                    a.push(f.into());
                }
            }
        };
        match &self.project {
            Project::Audio(p) => {
                if p.tracks.is_empty() {
                    return Err("add audio files".into());
                }
                if b.drives.len() > 1 {
                    return Err("audio CDs are burned on one drive at a time".into());
                }
                a.extend(["audio".into(), b.drives[0].clone()]);
                a.extend(p.tracks.iter().map(|t| s(t)));
                cd_flags(&mut a);
                if p.gap != 2.0 {
                    a.extend(["--gap".into(), num(p.gap)]);
                }
                if p.cd_text {
                    a.push("--cd-text".into());
                }
                for (v, f) in [(&p.title, "--title"), (&p.performer, "--performer"), (&p.mcn, "--mcn")] {
                    if let Some(v) = v.as_ref().filter(|v| !v.is_empty()) {
                        a.extend([f.into(), v.clone()]);
                    }
                }
            }
            Project::Data(_) | Project::Image(_) => {
                a.extend(["burn".into(), b.drives.join(",")]);
                let speed_etc = |a: &mut Vec<String>| {
                    if let Some(x) = b.speed {
                        a.extend(["--speed".into(), num(x)]);
                    }
                    for (on, f) in [
                        (b.test, "--test"),
                        (!b.verify, "--no-verify"),
                        (b.no_bufe, "--no-bufe"),
                        (b.no_opc, "--no-opc"),
                        (b.tao, "--incremental"),
                        (b.overburn, "--overburn"),
                    ] {
                        if on {
                            a.push(f.into());
                        }
                    }
                    if let Some(l) = b.layer_break {
                        a.extend(["--layer-break".into(), l.to_string()]);
                    }
                };
                match &self.project {
                    Project::Image(i) => {
                        if i.image.as_os_str().is_empty() {
                            return Err("choose an image file".into());
                        }
                        a.push(s(&i.image));
                        speed_etc(&mut a);
                    }
                    Project::Data(d) => {
                        if d.paths.is_empty() {
                            return Err("add files or folders".into());
                        }
                        a.extend(d.paths.iter().map(|p| s(p)));
                        speed_etc(&mut a);
                        if d.multisession {
                            a.push("--multisession".into());
                        }
                        a.extend(d.fs_args());
                    }
                    Project::Audio(_) => unreachable!(),
                }
            }
        }
        Ok(a)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("project serializes")
    }

    /// Parse a project; relative paths are taken relative to `base` (the project file's folder).
    pub fn from_json(text: &str, base: Option<&Path>) -> Result<Self, String> {
        let mut p: ProjectFile = serde_json::from_str(text).map_err(|e| format!("not a BurnO project: {e}"))?;
        if p.burno > VERSION {
            return Err(format!("project version {} is newer than this BurnO ({VERSION})", p.burno));
        }
        if let Some(base) = base {
            let fix = |v: &mut PathBuf| {
                if v.is_relative() && !v.as_os_str().is_empty() {
                    *v = base.join(&*v);
                }
            };
            match &mut p.project {
                Project::Data(d) => d.paths.iter_mut().for_each(fix),
                Project::Audio(a) => a.tracks.iter_mut().for_each(fix),
                Project::Image(i) => fix(&mut i.image),
            }
        }
        Ok(p)
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        std::fs::write(path, self.to_json()).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let t = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Self::from_json(&t, path.parent())
    }
}

/// Quote arguments for display as one shell line.
pub fn shell_line(args: &[String]) -> String {
    std::iter::once("burno".to_string())
        .chain(args.iter().map(|a| {
            if !a.is_empty() && a.chars().all(|c| c.is_ascii_alphanumeric() || "-_.,:/\\+=".contains(c)) {
                a.clone()
            } else {
                format!("\"{}\"", a.replace('"', "\\\""))
            }
        }))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_args_and_roundtrip() {
        let mut p = ProjectFile::new(Project::Data(DataProject {
            label: Some("Holiday 2026".into()),
            paths: vec!["photos".into(), "/abs/notes.txt".into()],
            udf: Some("2.50".into()),
            multisession: true,
            ..Default::default()
        }));
        assert_eq!(p.args().unwrap_err(), "choose a drive");
        p.burn.drives = vec!["E".into(), "F".into()];
        p.burn.speed = Some(8.0);
        p.burn.verify = false;
        let a = p.args().unwrap();
        assert_eq!(
            a,
            [
                "burn",
                "E,F",
                "photos",
                "/abs/notes.txt",
                "--speed",
                "8",
                "--no-verify",
                "--multisession",
                "--label",
                "Holiday 2026",
                "--udf",
                "2.50"
            ]
        );
        assert_eq!(
            shell_line(&a),
            "burno burn E,F photos /abs/notes.txt --speed 8 --no-verify --multisession --label \"Holiday 2026\" --udf 2.50"
        );
        assert_eq!(p.title(), "Data disc \"Holiday 2026\"");
        if let Project::Data(d) = &p.project {
            assert_eq!(
                d.mkiso_args(Path::new("o.iso")).unwrap(),
                ["mkiso", "o.iso", "photos", "/abs/notes.txt", "--label", "Holiday 2026", "--udf", "2.50"]
            );
        }
        let j = p.to_json();
        assert!(j.contains("\"kind\": \"data\""), "{j}");
        let q = ProjectFile::from_json(&j, Some(Path::new("/proj"))).unwrap();
        match &q.project {
            Project::Data(d) => {
                assert_eq!(d.paths, vec![PathBuf::from("/proj/photos"), PathBuf::from("/abs/notes.txt")])
            }
            _ => panic!(),
        }
        assert_eq!(q.burn, p.burn);
    }

    #[test]
    fn audio_and_image_args() {
        let mut p = ProjectFile::new(Project::Audio(AudioProject {
            tracks: vec!["a.flac".into(), "b.mp3".into()],
            gap: 0.0,
            title: Some("Mix".into()),
            ..Default::default()
        }));
        p.burn.drives = vec!["0".into()];
        p.burn.test = true;
        assert_eq!(p.args().unwrap(), ["audio", "0", "a.flac", "b.mp3", "--test", "--gap", "0", "--title", "Mix"]);
        p.burn.drives.push("1".into());
        assert!(p.args().is_err());
        let mut p = ProjectFile::new(Project::Image(ImageProject { image: "x.cue".into() }));
        p.burn.drives = vec!["E".into()];
        p.burn.layer_break = Some(2_000_000);
        assert_eq!(p.args().unwrap(), ["burn", "E", "x.cue", "--layer-break", "2000000"]);
        assert_eq!(p.title(), "Image x.cue");
    }

    #[test]
    fn minimal_and_bad_files() {
        let p = ProjectFile::from_json(r#"{"burno":1,"project":{"kind":"image","image":"a.iso"}}"#, None).unwrap();
        assert!(p.burn.verify);
        assert!(ProjectFile::from_json(r#"{"burno":9,"project":{"kind":"image"}}"#, None)
            .unwrap_err()
            .contains("newer"));
        assert!(ProjectFile::from_json("{}", None).unwrap_err().starts_with("not a BurnO project"));
    }
}
