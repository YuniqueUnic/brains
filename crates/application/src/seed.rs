//! First-boot template (design §19, cold-start experience): every fresh
//! vault wakes up with guide content instead of a blank screen. The notes
//! double as living documentation — including the conventions an AI agent
//! needs to operate the vault safely (§15.2 scopes, §8.2 CAS etiquette).
//!
//! Text lives in `template-notes/` next to this file, one document per file,
//! embedded at compile time via `include_str!` — content and code boundaries
//! stay separate.

use brains_domain::{HexId, Principal, Scope, VaultPath};

use crate::commit::CommitInput;
use crate::{Precondition, Vault};

type Template = (&'static str, &'static str);

const LOCAL_README: Template = ("README.md", include_str!("../template-notes/README.md"));
const SERVER_README: Template = (
    "README.md",
    include_str!("../template-notes/server-README.md"),
);
const GUIDE: Template = (
    "docs/brains-guide.md",
    include_str!("../template-notes/brains-guide.md"),
);
const AI_GUIDE: Template = (
    "docs/ai-guide.md",
    include_str!("../template-notes/ai-guide.md"),
);
const MEMORY: Template = (
    "docs/memory-writing.md",
    include_str!("../template-notes/memory-writing.md"),
);
const INBOX: Template = (
    "inbox/README.md",
    include_str!("../template-notes/inbox/README.md"),
);
const HTTP_API: Template = (
    "docs/http-api.md",
    include_str!("../template-notes/http-api.md"),
);

#[derive(Clone, Copy, Debug)]
pub enum SeedMode {
    Local,
    Server,
}

impl SeedMode {
    pub fn notes(self) -> &'static [Template] {
        match self {
            Self::Local => &[LOCAL_README, GUIDE, AI_GUIDE, MEMORY, INBOX],
            Self::Server => &[SERVER_README, GUIDE, AI_GUIDE, MEMORY, INBOX, HTTP_API],
        }
    }
}

/// The default template for native server first boot.
pub fn template_notes() -> &'static [Template] {
    SeedMode::Server.notes()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TemplateVersion {
    Current,
    PreviouslyShipped,
    Edited,
}

/// Compare against the desired note, its current profile variants, and
/// historical bytes released at this same vault path.
pub fn template_version(path: &str, desired: &str, sha256: &str) -> TemplateVersion {
    use sha2::{Digest, Sha256};
    let matches = |body: &str| hex::encode(Sha256::digest(body)) == sha256;
    if matches(desired)
        || [LOCAL_README, SERVER_README]
            .iter()
            .any(|(candidate, body)| *candidate == path && matches(body))
    {
        TemplateVersion::Current
    } else if previously_shipped(path, sha256) {
        TemplateVersion::PreviouslyShipped
    } else {
        TemplateVersion::Edited
    }
}

/// SHA-256 of released template bytes, including the CRLF notes embedded in Windows v0.9.1.
/// Release checklist: append the previous digest under its path when a shipped template changes.
/// A digest from another file never authorizes replacement.
fn previously_shipped(path: &str, sha256: &str) -> bool {
    let hashes: &[&str] = match path {
        "README.md" => &[
            "1f3ee1794a2032ef47ec7548fbca6662a1c3f3a786127db0f4204849ced3d3a9", // v0.3.0–v0.6.0
            "4301448f258b5b3b1a2e0e712992739a06b8513f1737e4ad8dd3865aa8cd3fd4", // v0.6.1–v0.9.1
            "99ed27324dba643368081f666af4ecbadd09fb37eafb60382235ccb62d22b4ac", // released Windows CRLF
        ],
        "docs/ai-guide.md" => &[
            "e7794abafcbb31bf7f11cb362857c9e4b6ac025299767e811e84022e342cc092", // v0.3.0–v0.4.0
            "d7817ffaad7ebec5a5156cabc30f672e5e0f6311b7d29d0c3557338086054717", // v0.5.0–v0.9.1
            "240281f06b06060e42fffb32c684bf88ef9703a4c0db750ee8e3d7591c6f1484", // released Windows CRLF
        ],
        "docs/brains-guide.md" => &[
            "77774ba972053593ad112509309acb55db7f5a731d131fb022919b4c46946d28", // v0.3.0–v0.6.0
            "3523d802ee5801a697b8cb9e91802119e65a541416f1c3d89cda432cb0124d31", // v0.6.1–v0.9.1
            "9334a8e49dcb3f7e2e9d305497c55b2e61b15af0bc245b35ea7b6f5eb950c4bd", // released Windows CRLF
        ],
        "docs/memory-writing.md" => &[
            "ca4b60ca3bc04c6789b0dd767e454dcf7f7654e460326fddf55974cc2099b9a4", // v0.3.0–v0.4.0
            "ac6e58dd54153718ee857ff287370c88dfa846ce75a3fcfd916720944e469d8a", // v0.5.0–v0.9.1
            "97cf18dfb01fb0ef81949c9bd4d57e5e7dd2ceca379973d3695e71e8a9517d13", // released Windows CRLF
        ],
        "inbox/README.md" => &[
            "a8da4b93dd09dd792952b13242d60b813c0265cf4a3a57ee8ab0840f6806f23d", // released Windows CRLF
        ],
        "docs/http-api.md" => &[
            "5227a3d97b1fba2348d0c901e6824561b17c9c850103f2f79890e76d174b562a", // v0.13.0
            "9e4f94dac3347be0fc6495a9233db90044ea6add827c31a59c369dfb05c0f068", // CRLF form
        ],
        _ => &[],
    };
    hashes.contains(&sha256)
}

/// Seed the template into a COMPLETELY empty vault (no live heads, no
/// tombstones): idempotent by construction — any prior content skips it.
/// Returns the number of notes written (0 = vault not empty, nothing done).
pub async fn seed_if_empty<H, R, B, I>(
    vault: &Vault<H, R, B, I>,
) -> brains_domain::DomainResult<usize>
where
    H: brains_ports::HeadStore + Send + Sync,
    R: brains_ports::RevisionStore + Send + Sync,
    B: brains_ports::BlobStore + Send + Sync,
    I: brains_ports::IndexStore + Send + Sync,
{
    // The raw store listing includes tombstones: any head at all means the
    // vault has been used before and must not be touched.
    if !vault.heads.list(None, None, 1).await?.is_empty() {
        return Ok(0);
    }
    let principal = Principal {
        actor: "system:seed".into(),
        scopes: vec![
            Scope::parse("read:/").expect("valid scope"),
            Scope::parse("write:/").expect("valid scope"),
        ],
    };
    let mut seeded = 0;
    for (raw_path, body) in template_notes() {
        let path = VaultPath::new(raw_path)?;
        vault
            .put_file(
                &principal,
                CommitInput {
                    path: &path,
                    content: body.as_bytes(),
                    media_type: None,
                    actor: principal.actor.clone(),
                    operation_id: HexId::generate(),
                    precondition: Precondition::Create,
                    executable: Some(false),
                    copied_from: None,
                },
            )
            .await?;
        seeded += 1;
    }
    Ok(seeded)
}
