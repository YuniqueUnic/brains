//! Native credential locations and private settings file publication.
use brains_domain::{DomainError, DomainResult};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// Instance-wide credentials shared by the native server and offline migrations.
#[derive(Clone, Copy)]
pub enum Credential {
    Registry,
    SigningKey,
}

impl Credential {
    pub fn file_name(self) -> &'static str {
        match self {
            Self::Registry => "auth.json",
            Self::SigningKey => "secret.key",
        }
    }

    pub fn path(self, data_dir: &Path) -> PathBuf {
        data_dir.join(self.file_name())
    }
}

/// Create a new private file under the destination directory's access policy,
/// then publish it atomically. Migrations stream opaque bytes through this same
/// path as freshly generated credentials, without copying source permissions.
pub fn write(path: &Path, mut input: impl Read) -> DomainResult<()> {
    let parent = path
        .parent()
        .ok_or_else(|| DomainError::Internal("private file has no parent directory".into()))?;
    let result = (|| -> io::Result<()> {
        fs::create_dir_all(parent)?;
        let mut builder = tempfile::Builder::new();
        builder.prefix(".auth-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o600));
        }
        let mut temporary = builder.tempfile_in(parent)?;
        io::copy(&mut input, temporary.as_file_mut())?;
        temporary.as_file().sync_all()?;
        temporary.persist(path)?;
        #[cfg(unix)]
        fs::File::open(parent)?.sync_all()?;
        Ok(())
    })();
    result.map_err(|error| DomainError::Internal(format!("{}: {error}", path.display())))
}
