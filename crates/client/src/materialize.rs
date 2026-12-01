//! Preflight the names of a working tree before creating files on the host filesystem.
use crate::endpoint::{FileEndpoint, read_verified};
use crate::{ClientError, ClientResult};
use brains_api_types::{ContentRefDto, Entry};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(crate) struct LocalTree {
    pub files: BTreeMap<String, PathBuf>,
    pub(crate) directories: HashSet<String>,
}

impl LocalTree {
    pub fn read(root: &Path) -> ClientResult<Self> {
        let mut tree = Self::default();
        let mut pending = vec![root.to_owned()];
        while let Some(dir) = pending.pop() {
            for entry in std::fs::read_dir(&dir).map_err(io)? {
                let entry = entry.map_err(io)?;
                if dir == root && entry.file_name() == ".brain" {
                    continue;
                }
                let path = entry.path();
                let name = path
                    .strip_prefix(root)
                    .expect("entry under working tree")
                    .to_str()
                    .ok_or_else(|| crate::endpoint::invalid("working-copy path is not UTF-8"))?
                    .replace(std::path::MAIN_SEPARATOR, "/");
                if entry.file_type().map_err(io)?.is_dir() {
                    tree.directories.insert(name);
                    pending.push(path);
                } else {
                    tree.files.insert(name, path);
                }
            }
        }
        Ok(tree)
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Kind {
    Directory,
    File,
}

struct Name<'a> {
    spelling: &'a str,
    source: &'a str,
    kind: Kind,
}

fn parts(name: &str, kind: Kind) -> impl Iterator<Item = Name<'_>> {
    name.match_indices('/')
        .map(move |(i, _)| Name {
            spelling: &name[..i],
            source: name,
            kind: Kind::Directory,
        })
        .chain(std::iter::once(Name {
            spelling: name,
            source: name,
            kind,
        }))
}

fn folded(name: &str) -> String {
    unicase::UniCase::new(name).to_folded_case()
}

fn collision(a: &str, b: &str) -> ClientError {
    ClientError::invalid(
        "INVALID_FORMAT",
        &format!("portable path collision: `{a}` vs `{b}`"),
    )
}

fn portable_names<'a>(
    files: impl IntoIterator<Item = &'a str>,
) -> ClientResult<HashMap<String, Name<'a>>> {
    let mut names: HashMap<String, Name<'a>> = HashMap::new();
    for file in files {
        brains_domain::VaultPath::new(file)
            .map_err(|e| crate::endpoint::invalid(&e.to_string()))?;
        for segment in file.split('/') {
            brains_domain::path::check_portable_segment(segment).map_err(|reason| {
                ClientError::invalid(
                    "INVALID_FORMAT",
                    &format!("path `{file}` is not portable: {reason}"),
                )
            })?;
        }
        for name in parts(file, Kind::File) {
            let key = folded(name.spelling);
            if let Some(other) = names.get(&key) {
                if other.spelling != name.spelling
                    || other.kind != name.kind
                    || name.kind == Kind::File
                {
                    return Err(collision(other.source, name.source));
                }
            } else {
                names.insert(key, name);
            }
        }
    }
    Ok(names)
}

pub(crate) fn check_portability(paths: &[String]) -> ClientResult<()> {
    portable_names(paths.iter().map(String::as_str)).map(drop)
}

pub(crate) struct Materialization {
    directories: HashSet<String>,
}

impl Materialization {
    pub fn prepare<'a>(
        incoming: impl IntoIterator<Item = &'a str>,
        disk: Option<(&Path, &LocalTree)>,
        tracked: impl IntoIterator<Item = &'a str>,
    ) -> ClientResult<Self> {
        let names = portable_names(incoming)?;
        let mut directories = HashSet::new();
        if let Some((root, disk)) = disk {
            let existing = tracked
                .into_iter()
                .map(|name| (name, Kind::File))
                .chain(disk.files.keys().map(|name| (name.as_str(), Kind::File)))
                .chain(
                    disk.directories
                        .iter()
                        .map(|name| (name.as_str(), Kind::Directory)),
                );
            for (path, kind) in existing {
                for name in parts(path, kind) {
                    if let Some(wanted) = names.get(&folded(name.spelling))
                        && (wanted.spelling != name.spelling || wanted.kind != name.kind)
                    {
                        return Err(collision(wanted.source, path));
                    }
                }
            }
            // Filesystems may equate additional spellings, for example decomposed local Unicode.
            // Ask the actual directory before allowing any pull writes.
            for name in names.values() {
                if disk.directories.contains(name.spelling) {
                    directories.insert(name.spelling.to_owned());
                } else if !disk.files.contains_key(name.spelling) {
                    let target = root.join(name.spelling);
                    match std::fs::symlink_metadata(&target) {
                        Ok(metadata) => {
                            if let Some(actual) = alias_in_parent(&target, &metadata)? {
                                let relative = actual.strip_prefix(root).unwrap_or(&actual);
                                return Err(collision(name.source, &relative.to_string_lossy()));
                            }
                            return Err(crate::endpoint::invalid(&format!(
                                "working tree changed at {}",
                                target.display()
                            )));
                        }
                        Err(e)
                            if matches!(
                                e.kind(),
                                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                            ) => {}
                        Err(e) => return Err(io(e)),
                    }
                }
            }
        }
        Ok(Self { directories })
    }

    /// Write only a new entry. Reuse a parent only under its exact checked spelling.
    pub fn create(
        &mut self,
        root: &Path,
        endpoint: &dyn FileEndpoint,
        entry: &Entry,
    ) -> ClientResult<ContentRefDto> {
        let (bytes, content) = read_verified(endpoint, &entry.path, &entry.revision)?;
        self.write_new(root, &entry.path, &bytes)?;
        Ok(content)
    }

    pub fn write_new(&mut self, root: &Path, path: &str, bytes: &[u8]) -> ClientResult<()> {
        for (i, _) in path.match_indices('/') {
            let dir = &path[..i];
            let target = root.join(dir);
            if self.directories.insert(dir.into()) {
                std::fs::create_dir(&target).map_err(io)?;
            } else if !std::fs::symlink_metadata(&target).map_err(io)?.is_dir() {
                return Err(crate::endpoint::invalid(&format!(
                    "directory changed at {dir}"
                )));
            }
        }
        let target = root.join(path);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .map_err(io)?;
        if let Err(error) = file.write_all(bytes) {
            drop(file);
            let _ = std::fs::remove_file(target);
            return Err(io(error));
        }
        Ok(())
    }
}

fn alias_in_parent(target: &Path, metadata: &std::fs::Metadata) -> ClientResult<Option<PathBuf>> {
    let Some(parent) = target.parent() else {
        return Ok(None);
    };
    for entry in std::fs::read_dir(parent).map_err(io)? {
        let path = entry.map_err(io)?.path();
        #[cfg(unix)]
        let same = {
            use std::os::unix::fs::MetadataExt;
            let actual = std::fs::symlink_metadata(&path).map_err(io)?;
            (actual.dev(), actual.ino()) == (metadata.dev(), metadata.ino())
        };
        #[cfg(not(unix))]
        let same = {
            let _ = metadata;
            std::fs::canonicalize(&path).map_err(io)?
                == std::fs::canonicalize(target).map_err(io)?
        };
        if same {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

fn io(error: std::io::Error) -> ClientError {
    ClientError::transport(format!("working tree I/O: {error}"))
}
