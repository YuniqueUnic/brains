//! Preflight the names of a working tree before creating files on the host filesystem.
use crate::endpoint::{FileEndpoint, read_verified};
use crate::{ClientError, ClientResult};
use brains_api_types::{ContentRefDto, Entry};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

#[derive(Default)]
pub(crate) struct LocalTree {
    pub files: BTreeMap<String, PathBuf>,
    pub(crate) directories: BTreeMap<String, PathBuf>,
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
                    .replace(std::path::MAIN_SEPARATOR, "/")
                    .nfc()
                    .collect::<String>();
                if entry.file_type().map_err(io)?.is_dir() {
                    if tree
                        .directories
                        .insert(name.clone(), path.clone())
                        .is_some()
                        || tree.files.contains_key(&name)
                    {
                        return Err(Collision::Local.error(&name, &path.to_string_lossy()));
                    }
                    pending.push(path);
                } else {
                    if tree.directories.contains_key(&name) || tree.files.contains_key(&name) {
                        return Err(Collision::Local.error(&name, &path.to_string_lossy()));
                    }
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

/// A collision between requested outputs, a physical alias in a checkout,
/// or logical spellings that cannot be proven to be the same move.
pub(crate) enum Collision {
    Live,
    Local,
    Unproven,
}
impl Collision {
    pub(crate) fn error(self, a: &str, b: &str) -> ClientError {
        let reason = match self {
            Self::Live => {
                "two requested live paths cannot share a portable working tree. Rename one in the store or export a portable archive."
            }
            Self::Local => {
                "a local entry occupies the requested spelling. Push or stash local edits, or make a fresh checkout."
            }
            Self::Unproven => {
                "the source and destination have no matching move receipts. Push or stash local edits, or make a fresh checkout."
            }
        };
        ClientError::invalid(
            "PORTABLE_PATH_COLLISION",
            &format!("portable path collision: `{a}` vs `{b}`: {reason}"),
        )
    }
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
                    return Err(Collision::Live.error(other.source, name.source));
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
    directories: HashMap<String, PathBuf>,
}

impl Materialization {
    pub fn prepare<'a>(
        incoming: impl IntoIterator<Item = &'a str>,
        disk: Option<(&Path, &LocalTree)>,
        tracked: impl IntoIterator<Item = &'a str>,
    ) -> ClientResult<Self> {
        let names = portable_names(incoming)?;
        let mut directories = HashMap::new();
        if let Some((root, disk)) = disk {
            let mut manifest_names = HashSet::new();
            let existing = tracked
                .into_iter()
                .map(|path| (path, Kind::File, true))
                .chain(
                    disk.files
                        .keys()
                        .map(|path| (path.as_str(), Kind::File, false)),
                )
                .chain(
                    disk.directories
                        .keys()
                        .map(|path| (path.as_str(), Kind::Directory, false)),
                );
            for (path, kind, tracked) in existing {
                for name in parts(path, kind) {
                    if tracked {
                        manifest_names.insert(name.spelling);
                    }
                    if let Some(wanted) = names.get(&folded(name.spelling))
                        && (wanted.spelling != name.spelling || wanted.kind != name.kind)
                    {
                        return Err(Collision::Local.error(wanted.source, path));
                    }
                }
            }
            // Filesystems may equate additional spellings, for example decomposed local Unicode.
            // Ask the actual directory before allowing any pull writes.
            for name in names.values() {
                // A tracked spelling identifies its decomposed disk entry. An
                // untracked spelling still belongs to the user: fail before
                // writing other files if an incoming path aliases that name.
                if !manifest_names.contains(name.spelling)
                    && let Some(path) = disk
                        .files
                        .get(name.spelling)
                        .or_else(|| disk.directories.get(name.spelling))
                    && path.file_name() != Path::new(name.spelling).file_name()
                {
                    return Err(Collision::Local.error(
                        name.source,
                        &path.strip_prefix(root).unwrap_or(path).to_string_lossy(),
                    ));
                }
                if let Some(path) = disk.directories.get(name.spelling) {
                    directories.insert(name.spelling.to_owned(), path.to_owned());
                } else if !disk.files.contains_key(name.spelling) {
                    let target = name
                        .spelling
                        .rsplit_once('/')
                        .and_then(|(dir, leaf)| disk.directories.get(dir).map(|p| p.join(leaf)))
                        .unwrap_or_else(|| root.join(name.spelling));
                    match std::fs::symlink_metadata(&target) {
                        Ok(metadata) => {
                            if let Some(actual) = alias_in_parent(&target, &metadata)? {
                                let relative = actual.strip_prefix(root).unwrap_or(&actual);
                                return Err(Collision::Local
                                    .error(name.source, &relative.to_string_lossy()));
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
        let mut parent = root.to_owned();
        for (i, _) in path.match_indices('/') {
            let dir = &path[..i];
            if let Some(existing) = self.directories.get(dir) {
                if !existing.symlink_metadata().map_err(io)?.is_dir() {
                    return Err(crate::endpoint::invalid(&format!(
                        "directory changed at {dir}"
                    )));
                }
                parent = existing.clone();
            } else {
                parent.push(dir.rsplit('/').next().expect("directory segment"));
                std::fs::create_dir(&parent).map_err(io)?;
                self.directories.insert(dir.to_owned(), parent.clone());
            }
        }
        let target = parent.join(path.rsplit('/').next().expect("validated filename"));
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
