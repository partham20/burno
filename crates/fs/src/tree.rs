//! The tree of files and folders to put on a disc.

use crate::time::DateTime;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub enum Content {
    /// Read from this host file when the image is streamed.
    Host(PathBuf),
    /// Bytes held in memory (generated files, tests).
    Mem(Arc<Vec<u8>>),
    /// Already on the disc (earlier session): absolute (lba, length) extents.
    Existing(Vec<(u32, u32)>),
}

#[derive(Debug, Clone)]
pub struct FileEntry {
    pub content: Content,
    pub size: u64,
    pub mtime: DateTime,
}

#[derive(Debug, Clone)]
pub enum Node {
    File(FileEntry),
    Dir(Dir),
}

/// A folder; children keyed by their name as the user sees it.
#[derive(Debug, Clone, Default)]
pub struct Dir {
    pub entries: BTreeMap<String, Node>,
    pub mtime: DateTime,
}

impl Dir {
    pub fn new() -> Self {
        Dir { entries: BTreeMap::new(), mtime: DateTime::now() }
    }

    /// Add a host file or folder (recursively) at the root of this folder under its own name.
    pub fn add_path(&mut self, host: &Path) -> io::Result<()> {
        let name = host
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, format!("{}: no file name", host.display())))?;
        let node = Self::load(host)?;
        self.insert(&name, node)
    }

    /// Add the *contents* of a host folder to this folder.
    pub fn add_contents(&mut self, host: &Path) -> io::Result<()> {
        let Node::Dir(d) = Self::load(host)? else {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{} is not a folder", host.display())));
        };
        for (n, c) in d.entries {
            self.insert(&n, c)?;
        }
        Ok(())
    }

    fn load(host: &Path) -> io::Result<Node> {
        let md = fs::metadata(host).map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", host.display())))?;
        let mtime = md.modified().map(DateTime::from_system).unwrap_or_default();
        if md.is_dir() {
            let mut d = Dir { entries: BTreeMap::new(), mtime };
            let mut list: Vec<_> = fs::read_dir(host)?.collect::<Result<_, _>>()?;
            list.sort_by_key(|e| e.file_name());
            for e in list {
                let p = e.path();
                match Self::load(&p) {
                    Ok(n) => {
                        d.entries.insert(e.file_name().to_string_lossy().into_owned(), n);
                    }
                    // Broken symlinks and unreadable special files are skipped, not fatal.
                    Err(err) if fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink()) => {
                        log::warn!(target: "burno::fs", "skipping {}: {err}", p.display());
                    }
                    Err(err) => return Err(err),
                }
            }
            Ok(Node::Dir(d))
        } else {
            Ok(Node::File(FileEntry { content: Content::Host(host.to_path_buf()), size: md.len(), mtime }))
        }
    }

    /// Insert a node at `name`; folders with the same name are merged, files must not collide.
    pub fn insert(&mut self, name: &str, node: Node) -> io::Result<()> {
        match (self.entries.get_mut(name), node) {
            (None, n) => {
                self.entries.insert(name.to_string(), n);
                Ok(())
            }
            (Some(Node::Dir(a)), Node::Dir(b)) => {
                for (n, c) in b.entries {
                    a.insert(&n, c)?;
                }
                Ok(())
            }
            _ => Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("two entries named {name:?}"))),
        }
    }

    /// Add an in-memory file at a '/'-separated path, creating folders.
    pub fn add_bytes(&mut self, path: &str, data: Vec<u8>) -> io::Result<()> {
        let mtime = DateTime::now();
        let (dir, name) = self.parent_mut(path)?;
        let size = data.len() as u64;
        dir.insert(&name, Node::File(FileEntry { content: Content::Mem(Arc::new(data)), size, mtime }))
    }

    /// Size of the largest file below this folder.
    pub fn largest_file(&self) -> u64 {
        self.entries
            .values()
            .map(|n| match n {
                Node::File(f) => f.size,
                Node::Dir(d) => d.largest_file(),
            })
            .max()
            .unwrap_or(0)
    }

    /// Insert `node` at a '/'-separated path, creating folders.
    pub fn insert_path(&mut self, path: &str, node: Node) -> io::Result<()> {
        let (dir, name) = self.parent_mut(path)?;
        dir.insert(&name, node)
    }

    /// Lay `other` over this tree: folders merge, a file in `other` replaces what is here.
    pub fn overlay(&mut self, other: Dir) {
        for (n, c) in other.entries {
            match (self.entries.get_mut(&n), c) {
                (Some(Node::Dir(a)), Node::Dir(b)) => a.overlay(b),
                (_, c) => {
                    self.entries.insert(n, c);
                }
            }
        }
    }

    fn parent_mut(&mut self, path: &str) -> io::Result<(&mut Dir, String)> {
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        let (name, dirs) =
            parts.split_last().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "empty path"))?;
        let mut d = self;
        for p in dirs {
            let e = d.entries.entry(p.to_string()).or_insert_with(|| Node::Dir(Dir::new()));
            d = match e {
                Node::Dir(x) => x,
                Node::File(_) => return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("{p} is a file"))),
            };
        }
        Ok((d, name.to_string()))
    }

    /// Look up a '/'-separated path.
    pub fn get(&self, path: &str) -> Option<&Node> {
        let mut parts = path.split('/').filter(|p| !p.is_empty()).peekable();
        let mut d = self;
        while let Some(p) = parts.next() {
            let n = d.entries.get(p)?;
            if parts.peek().is_none() {
                return Some(n);
            }
            match n {
                Node::Dir(x) => d = x,
                Node::File(_) => return None,
            }
        }
        None
    }

    /// (files, folders, bytes) below this folder.
    pub fn stats(&self) -> (u64, u64, u64) {
        let mut s = (0, 0, 0);
        for n in self.entries.values() {
            match n {
                Node::File(f) => {
                    s.0 += 1;
                    s.2 += f.size;
                }
                Node::Dir(d) => {
                    let c = d.stats();
                    s = (s.0 + c.0, s.1 + c.1 + 1, s.2 + c.2);
                }
            }
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_and_merge() {
        let mut d = Dir::new();
        d.add_bytes("a/b/c.txt", b"hi".to_vec()).unwrap();
        d.add_bytes("a/x.bin", vec![0; 10]).unwrap();
        assert!(d.add_bytes("a/x.bin", vec![]).is_err());
        assert!(matches!(d.get("a/b/c.txt"), Some(Node::File(f)) if f.size == 2));
        assert!(d.get("a/x.bin/y").is_none());
        assert_eq!(d.stats(), (2, 2, 12));
        let dir = std::env::temp_dir().join(format!("burno-tree-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/f"), b"12345").unwrap();
        d.add_path(&dir).unwrap();
        let name = dir.file_name().unwrap().to_str().unwrap().to_string();
        assert!(matches!(d.get(&format!("{name}/sub/f")), Some(Node::File(f)) if f.size == 5));
        let mut e = Dir::new();
        e.add_contents(&dir).unwrap();
        assert!(e.get("sub/f").is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
