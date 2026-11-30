//! Read authoritative heads and the minimum reachable history requested by the shared planner.
use crate::{ClientError, ClientResult, Library};
use brains_api_types::{ContentRefDto, RevisionDto};
use brains_application::listing::ListSource;
use brains_domain::{AccessLevel, CopyProvenance, HexId, RevisionAction, Scope};
use brains_sdk::planner::{NextStep, Receipt};

pub(super) fn conflict(path: &str, reason: &str) -> ClientError {
    ClientError {
        status: 412,
        code: Some("REVISION_CONFLICT".into()),
        message: format!("{path}: {reason}"),
        current_revision: None,
        retry_after: None,
    }
}
pub(super) fn partial(reason: &str) -> ClientError {
    ClientError {
        status: 409,
        code: Some("PARTIAL_MOVE".into()),
        message: reason.into(),
        current_revision: None,
        retry_after: None,
    }
}
pub(super) fn head(client: &dyn Library, path: &str) -> ClientResult<Option<RevisionDto>> {
    client
        .current_entry(path, ListSource::Store)?
        .map(|e| Library::revision_meta(client, path, &e.revision))
        .transpose()
}
pub(super) fn receipt(meta: RevisionDto) -> ClientResult<Receipt> {
    let action = match meta.action.as_str() {
        "copy" => RevisionAction::Copy,
        "put" => RevisionAction::Put,
        "trash" => RevisionAction::Trash,
        "restore" => RevisionAction::Restore,
        _ => {
            return Err(ClientError::invalid(
                "INVALID_REVISION",
                "unknown revision action",
            ));
        }
    };
    Ok(Receipt {
        path: meta.path,
        revision: HexId::from_hex(&meta.revision)?,
        parent: meta.parent.as_deref().map(HexId::from_hex).transpose()?,
        action,
        operation_id: meta
            .operation_id
            .as_deref()
            .map(HexId::from_hex)
            .transpose()?,
        copied_from: meta
            .copied_from
            .map(|p| {
                Ok::<_, brains_domain::DomainError>(CopyProvenance {
                    path: p.path,
                    revision: HexId::from_hex(&p.revision)?,
                })
            })
            .transpose()?,
        sha256: meta.content.map(|c| c.sha256),
    })
}

pub(super) fn decision(
    client: &dyn Library,
    path: &str,
    decide: impl Fn(&[Receipt]) -> brains_domain::DomainResult<NextStep>,
) -> ClientResult<(NextStep, Option<ContentRefDto>)> {
    let latest = head(client, path)?;
    let content = latest.as_ref().and_then(|r| r.content.clone());
    let mut history = latest
        .map(receipt)
        .transpose()?
        .into_iter()
        .collect::<Vec<_>>();
    loop {
        match decide(&history)? {
            NextStep::ReadParent { revision } => {
                history.push(receipt(Library::revision_meta(
                    client,
                    path,
                    revision.as_str(),
                )?)?);
            }
            step => return Ok((step, content)),
        }
    }
}

pub(super) fn namespace(client: &dyn Library, target: &str, scopes: &[Scope]) -> ClientResult<()> {
    let mut parent = target;
    while let Some((directory, _)) = parent.rsplit_once('/') {
        if scopes
            .iter()
            .any(|s| s.allows(AccessLevel::Read, directory))
            && client
                .current_entry(directory, ListSource::Store)?
                .is_some_and(|e| e.state == "live")
        {
            return Err(conflict(
                directory,
                "a file now occupies a planned directory",
            ));
        }
        parent = directory;
    }
    if client
        .files_under(Some(target))?
        .iter()
        .any(|e| e.path != target && e.state == "live")
    {
        return Err(conflict(
            target,
            "a directory now occupies the planned file path",
        ));
    }
    Ok(())
}
