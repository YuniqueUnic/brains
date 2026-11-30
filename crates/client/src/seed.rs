//! Seed starter notes through the same conditional writes on local and remote profiles.

use brains_application::seed::{SeedMode, TemplateVersion, template_version};
use sha2::{Digest, Sha256};

use crate::{ClientError, ClientResult, Library, Precondition};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SeedPolicy {
    CreateMissing,
    RefreshShipped,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SeedOutcome {
    Created,
    Refreshed,
    KeptEdited,
    Present,
}

pub fn seed(
    library: &dyn Library,
    mode: SeedMode,
    policy: SeedPolicy,
    mut report: impl FnMut(&str, SeedOutcome),
) -> ClientResult<()> {
    for &(path, body) in mode.notes() {
        let (precondition, outcome) = match library.get_meta(path) {
            Ok(entry)
                if policy == SeedPolicy::RefreshShipped
                    && entry.state == brains_domain::HeadState::Live.as_str() =>
            {
                // Older endpoints may omit the digest. Pin the fallback read to
                // the same revision as the write, including across concurrent edits.
                let digest = match entry.sha256 {
                    Some(digest) => digest,
                    None => {
                        hex::encode(Sha256::digest(library.revision_raw(path, &entry.revision)?))
                    }
                };
                match template_version(path, body, &digest) {
                    TemplateVersion::Current => {
                        report(path, SeedOutcome::Present);
                        continue;
                    }
                    TemplateVersion::Edited => {
                        report(path, SeedOutcome::KeptEdited);
                        continue;
                    }
                    TemplateVersion::PreviouslyShipped => (
                        Precondition::IfRevision(entry.revision),
                        SeedOutcome::Refreshed,
                    ),
                }
            }
            Ok(_) | Err(ClientError { status: 410, .. }) => {
                report(path, SeedOutcome::Present);
                continue;
            }
            Err(ClientError { status: 404, .. }) => (Precondition::Create, SeedOutcome::Created),
            Err(error) => return Err(error),
        };
        library.put_content(
            path,
            body.as_bytes(),
            brains_domain::media_type_for(path),
            None,
            precondition,
            None,
        )?;
        report(path, outcome);
    }
    Ok(())
}
