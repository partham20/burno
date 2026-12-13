//! Explorer integration: per-user (HKCU) registry entries, so no admin rights are needed and the
//! portable build can add or remove them too (`burno-gui --register-explorer`).

use crate::launch::IMAGE_EXTS;
use std::path::Path;

/// Our ProgID for `.burno` project files.
pub const PROGID: &str = "BurnO.Project";

/// One value under `HKCU\Software\Classes\<key>`. `name: None` is the key's default value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Value {
    pub key: String,
    pub name: Option<&'static str>,
    pub data: String,
}

fn v(key: impl Into<String>, name: Option<&'static str>, data: impl Into<String>) -> Value {
    Value { key: key.into(), name, data: data.into() }
}

/// Everything `--register-explorer` writes.
pub fn values(exe: &Path) -> Vec<Value> {
    let exe = exe.display().to_string();
    let icon = format!("\"{exe}\",0");
    let mut out = Vec::new();
    for base in ["*", "Directory"] {
        let k = format!(r"{base}\shell\BurnO.Add");
        out.push(v(&k, Some("MUIVerb"), "Add to BurnO disc"));
        out.push(v(&k, Some("Icon"), &icon));
        // Explorer starts one process per selected item; the running app gathers them.
        out.push(v(&k, Some("MultiSelectModel"), "Player"));
        out.push(v(format!(r"{k}\command"), None, format!("\"{exe}\" --add \"%1\"")));
    }
    for e in IMAGE_EXTS {
        let k = format!(r"SystemFileAssociations\.{e}\shell\BurnO.Image");
        out.push(v(&k, Some("MUIVerb"), "Burn image with BurnO"));
        out.push(v(&k, Some("Icon"), &icon));
        out.push(v(format!(r"{k}\command"), None, format!("\"{exe}\" --image \"%1\"")));
    }
    out.push(v(".burno", None, PROGID));
    out.push(v(PROGID, None, "BurnO project"));
    out.push(v(format!(r"{PROGID}\DefaultIcon"), None, &icon));
    out.push(v(format!(r"{PROGID}\shell\open\command"), None, format!("\"{exe}\" \"%1\"")));
    out
}

/// Key trees `--unregister-explorer` deletes. Only keys BurnO owns.
pub fn owned_keys() -> Vec<String> {
    let mut k = vec![r"*\shell\BurnO.Add".to_string(), r"Directory\shell\BurnO.Add".to_string()];
    k.extend(IMAGE_EXTS.iter().map(|e| format!(r"SystemFileAssociations\.{e}\shell\BurnO.Image")));
    k.push(".burno".into());
    k.push(PROGID.into());
    k
}

#[cfg(windows)]
mod imp {
    use super::Value;
    use std::ptr::null;
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows_sys::Win32::System::Registry::*;
    use windows_sys::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn classes(k: &str) -> Vec<u16> {
        w(&format!(r"Software\Classes\{k}"))
    }

    pub fn write(vals: &[Value]) -> Result<(), String> {
        for val in vals {
            let mut h: HKEY = std::ptr::null_mut();
            // SAFETY: valid NUL-terminated strings and out-pointer; key closed below.
            let r = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    classes(&val.key).as_ptr(),
                    0,
                    null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_SET_VALUE,
                    null(),
                    &mut h,
                    std::ptr::null_mut(),
                )
            };
            if r != ERROR_SUCCESS {
                return Err(format!(r"HKCU\Software\Classes\{}: error {r}", val.key));
            }
            let data = w(&val.data);
            let name = val.name.map(w);
            // SAFETY: h is open; data is a UTF-16 buffer including its NUL.
            let r = unsafe {
                RegSetValueExW(
                    h,
                    name.as_ref().map_or(null(), |n| n.as_ptr()),
                    0,
                    REG_SZ,
                    data.as_ptr().cast(),
                    (data.len() * 2) as u32,
                )
            };
            // SAFETY: h came from RegCreateKeyExW.
            unsafe { RegCloseKey(h) };
            if r != ERROR_SUCCESS {
                return Err(format!(r"HKCU\Software\Classes\{}: error {r}", val.key));
            }
        }
        notify();
        Ok(())
    }

    pub fn delete(keys: &[String]) -> Result<(), String> {
        for k in keys {
            // SAFETY: valid NUL-terminated path.
            let r = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, classes(k).as_ptr()) };
            if r != ERROR_SUCCESS && r != ERROR_FILE_NOT_FOUND {
                return Err(format!(r"HKCU\Software\Classes\{k}: error {r}"));
            }
        }
        notify();
        Ok(())
    }

    fn notify() {
        // SAFETY: documented call with no items.
        unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED as _, SHCNF_IDLIST, null(), null()) };
    }
}

/// Write the Explorer entries for `exe` (Windows only).
pub fn register(exe: &Path) -> Result<(), String> {
    #[cfg(windows)]
    return imp::write(&values(exe));
    #[cfg(not(windows))]
    {
        let _ = exe;
        Err("Explorer integration is Windows only".into())
    }
}

/// Remove BurnO's Explorer entries (Windows only).
pub fn unregister() -> Result<(), String> {
    #[cfg(windows)]
    return imp::delete(&owned_keys());
    #[cfg(not(windows))]
    Err("Explorer integration is Windows only".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_quote_paths_and_cover_owned_keys() {
        let vals = values(Path::new(r"C:\Program Files\BurnO\burno-gui.exe"));
        let cmd = vals.iter().find(|v| v.key == r"*\shell\BurnO.Add\command").unwrap();
        assert_eq!(cmd.data, r#""C:\Program Files\BurnO\burno-gui.exe" --add "%1""#);
        let iso = vals.iter().find(|v| v.key == r"SystemFileAssociations\.iso\shell\BurnO.Image\command").unwrap();
        assert!(iso.data.ends_with(r#"--image "%1""#));
        let open = vals.iter().find(|v| v.key == r"BurnO.Project\shell\open\command").unwrap();
        assert!(open.data.ends_with(r#"" "%1""#));
        // every key written lies under a key that unregister deletes
        let owned = owned_keys();
        for v in &vals {
            assert!(owned.iter().any(|o| v.key == *o || v.key.starts_with(&format!(r"{o}\"))), "{}", v.key);
        }
    }
}
