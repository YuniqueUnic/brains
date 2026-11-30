//! Seed starter notes through the same conditional writes on local and remote profiles.

use brains_application::seed::{SeedMode, TemplateVersion, template_version};
use sha2::{Digest, Sha256};

use crate::{ClientError, ClientResult, Library, Precondition};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SeedOutcome {
    Created,
    Refreshed,
    Edited,
    Present,
}

pub fn seed(
    library: &dyn Library,
    mode: SeedMode,
    refresh: bool,
    mut report: impl FnMut(&str, SeedOutcome),
) -> ClientResult<()> {
    for &(path, body) in mode.notes() {
        let (precondition, outcome) = match library.get_meta(path) {
            Ok(entry) if refresh && entry.state == "live" => {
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
                        report(path, SeedOutcome::Edited);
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
