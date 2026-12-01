use super::wire::*;
/// Pure version projections. The application owns routing and side effects.
#[allow(
    unused_imports,
    unused_variables,
    non_snake_case,
    non_camel_case_types,
    deprecated
)]
pub mod version_adapters {
    use super::{v2026_12_01, v2098_01_01, v2099_01_01};
    /// Direction of an unsupported projection.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Direction {
        Upcast,
        Downcast,
    }
    /// The application renders a refusal using its own frozen error vocabulary.
    #[derive(Debug, Clone)]
    pub struct UnsupportedProjection {
        pub version: String,
        pub direction: Direction,
        pub type_path: String,
        pub reason: String,
    }
    /// A projection either succeeds or requires an unsupported business choice.
    pub type VersionedResult<T> = Result<T, UnsupportedProjection>;
    /// Explicit acknowledgement that a source value is intentionally discarded.
    #[derive(Debug, Clone, Copy)]
    pub struct Ignored {
        _private: (),
    }
    /// The acknowledgement hooks return for an intentionally retired member.
    pub const IGNORED: Ignored = Ignored { _private: () };
    /// A version resolved by the application before calling an adapter.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Version {
        V20261201,
        V20980101,
        V20990101,
    }
    impl Version {
        /// Original contract identifier.
        pub fn id(self) -> &'static str {
            match self {
                Self::V20261201 => "v2026_12_01",
                Self::V20980101 => "v2098_01_01",
                Self::V20990101 => "v2099_01_01",
            }
        }
        /// Original contract version value.
        pub fn value(self) -> &'static str {
            match self {
                Self::V20261201 => "2026-12-01",
                Self::V20980101 => "2098-01-01",
                Self::V20990101 => "2099-01-01",
            }
        }
    }
    /// Context for application business policy; adapters do not select versions.
    #[derive(Debug, Clone, Copy)]
    pub struct VersionContext {
        pub original_version: Version,
    }
    /// A failed response projection retains the original committed Head outcome.
    pub enum ProjectionOutcome<T, H> {
        Projected(T),
        Unsupported {
            head: H,
            error: UnsupportedProjection,
        },
    }
    /// Invalid served-version wire data is distinct from a business refusal.
    #[derive(Debug)]
    pub enum AdaptationError {
        Validation(String),
        Unsupported(UnsupportedProjection),
    }
    impl From<UnsupportedProjection> for AdaptationError {
        fn from(value: UnsupportedProjection) -> Self {
            Self::Unsupported(value)
        }
    }
    /// Hooks remain synchronous, pure, deterministic, and mandatory.
    pub trait VersionAdapters {}
    /// Public model parameters for one served version's operation.
    pub struct BrainsNotesSaveRequestV20261201 {
        pub note: v2026_12_01::brains::Note,
    }
    /// Public model parameters for one served version's operation.
    pub struct BrainsNotesSaveRequestV20980101 {
        pub note: v2098_01_01::brains::Note,
    }
    /// Public model parameters for one served version's operation.
    pub struct BrainsNotesSaveRequestV20990101 {
        pub note: v2099_01_01::brains::Note,
    }
    /// Projects one adjacent declaration by borrowing its source value.
    pub fn brains_edit_rejected_downcast_to_v_2026_12_01(
        source: &v2098_01_01::brains::EditRejected,
        adapters: &dyn VersionAdapters,
    ) -> VersionedResult<v2026_12_01::brains::EditRejected> {
        let refusal = |reason: &str| UnsupportedProjection {
            version: "v2098_01_01".into(),
            direction: Direction::Downcast,
            type_path: "brains::EditRejected".into(),
            reason: reason.into(),
        };
        let projected_0 =
            Ok::<_, UnsupportedProjection>(::std::clone::Clone::clone(&source.reason))?;
        Ok(v2026_12_01::brains::EditRejected {
            reason: projected_0,
        })
    }
    /// Projects one adjacent declaration by borrowing its source value.
    pub fn brains_note_upcast_from_v_2026_12_01(
        source: &v2026_12_01::brains::Note,
        adapters: &dyn VersionAdapters,
    ) -> VersionedResult<v2098_01_01::brains::Note> {
        let refusal = |reason: &str| UnsupportedProjection {
            version: "v2026_12_01".into(),
            direction: Direction::Upcast,
            type_path: "brains::Note".into(),
            reason: reason.into(),
        };
        let projected_0 = Ok::<_, UnsupportedProjection>(::std::clone::Clone::clone(&source.text))?;
        Ok(v2098_01_01::brains::Note { text: projected_0 })
    }
    /// Projects one adjacent declaration by borrowing its source value.
    pub fn brains_receipt_downcast_to_v_2026_12_01(
        source: &v2098_01_01::brains::Receipt,
        adapters: &dyn VersionAdapters,
    ) -> VersionedResult<v2026_12_01::brains::Receipt> {
        let refusal = |reason: &str| UnsupportedProjection {
            version: "v2098_01_01".into(),
            direction: Direction::Downcast,
            type_path: "brains::Receipt".into(),
            reason: reason.into(),
        };
        let projected_0 = Ok::<_, UnsupportedProjection>(::std::clone::Clone::clone(&source.text))?;
        let projected_1 =
            Ok::<_, UnsupportedProjection>(::std::clone::Clone::clone(&source.writes))?;
        Ok(v2026_12_01::brains::Receipt {
            text: projected_0,
            writes: projected_1,
        })
    }
    /// Projects one adjacent declaration by borrowing its source value.
    pub fn brains_notes_save_request_upcast_from_v_2026_12_01(
        source: &BrainsNotesSaveRequestV20261201,
        adapters: &dyn VersionAdapters,
    ) -> VersionedResult<BrainsNotesSaveRequestV20980101> {
        let refusal = |reason: &str| UnsupportedProjection {
            version: "v2026_12_01".into(),
            direction: Direction::Upcast,
            type_path: "BrainsNotesSaveRequest".into(),
            reason: reason.into(),
        };
        let projected_0 = brains_note_upcast_from_v_2026_12_01(&source.note, adapters)?;
        Ok(BrainsNotesSaveRequestV20980101 { note: projected_0 })
    }
    /// Projects one adjacent declaration by borrowing its source value.
    pub fn brains_notes_save_response_downcast_to_v_2026_12_01(
        source: &v2098_01_01::brains::Receipt,
        adapters: &dyn VersionAdapters,
    ) -> VersionedResult<v2026_12_01::brains::Receipt> {
        let refusal = |reason: &str| UnsupportedProjection {
            version: "v2098_01_01".into(),
            direction: Direction::Downcast,
            type_path: "BrainsNotesSaveResponse".into(),
            reason: reason.into(),
        };
        let projected_0 = brains_receipt_downcast_to_v_2026_12_01(source, adapters)?;
        Ok(projected_0)
    }
    /// Projects one adjacent declaration by borrowing its source value.
    pub fn brains_edit_rejected_downcast_to_v_2098_01_01(
        source: &v2099_01_01::brains::EditRejected,
        adapters: &dyn VersionAdapters,
    ) -> VersionedResult<v2098_01_01::brains::EditRejected> {
        let refusal = |reason: &str| UnsupportedProjection {
            version: "v2099_01_01".into(),
            direction: Direction::Downcast,
            type_path: "brains::EditRejected".into(),
            reason: reason.into(),
        };
        let projected_0 =
            Ok::<_, UnsupportedProjection>(::std::clone::Clone::clone(&source.reason))?;
        Ok(v2098_01_01::brains::EditRejected {
            reason: projected_0,
        })
    }
    /// Projects one adjacent declaration by borrowing its source value.
    pub fn brains_note_upcast_from_v_2098_01_01(
        source: &v2098_01_01::brains::Note,
        adapters: &dyn VersionAdapters,
    ) -> VersionedResult<v2099_01_01::brains::Note> {
        let refusal = |reason: &str| UnsupportedProjection {
            version: "v2098_01_01".into(),
            direction: Direction::Upcast,
            type_path: "brains::Note".into(),
            reason: reason.into(),
        };
        let projected_0 = Ok::<_, UnsupportedProjection>(::std::clone::Clone::clone(&source.text))?;
        Ok(v2099_01_01::brains::Note {
            text: projected_0,
            label: None,
        })
    }
    /// Projects one adjacent declaration by borrowing its source value.
    pub fn brains_receipt_downcast_to_v_2098_01_01(
        source: &v2099_01_01::brains::Receipt,
        adapters: &dyn VersionAdapters,
    ) -> VersionedResult<v2098_01_01::brains::Receipt> {
        let refusal = |reason: &str| UnsupportedProjection {
            version: "v2099_01_01".into(),
            direction: Direction::Downcast,
            type_path: "brains::Receipt".into(),
            reason: reason.into(),
        };
        let projected_0 = Ok::<_, UnsupportedProjection>(::std::clone::Clone::clone(&source.text))?;
        let projected_1 =
            Ok::<_, UnsupportedProjection>(::std::clone::Clone::clone(&source.writes))?;
        Ok(v2098_01_01::brains::Receipt {
            text: projected_0,
            writes: projected_1,
        })
    }
    /// Projects one adjacent declaration by borrowing its source value.
    pub fn brains_notes_save_request_upcast_from_v_2098_01_01(
        source: &BrainsNotesSaveRequestV20980101,
        adapters: &dyn VersionAdapters,
    ) -> VersionedResult<BrainsNotesSaveRequestV20990101> {
        let refusal = |reason: &str| UnsupportedProjection {
            version: "v2098_01_01".into(),
            direction: Direction::Upcast,
            type_path: "BrainsNotesSaveRequest".into(),
            reason: reason.into(),
        };
        let projected_0 = brains_note_upcast_from_v_2098_01_01(&source.note, adapters)?;
        Ok(BrainsNotesSaveRequestV20990101 { note: projected_0 })
    }
    /// Projects one adjacent declaration by borrowing its source value.
    pub fn brains_notes_save_response_downcast_to_v_2098_01_01(
        source: &v2099_01_01::brains::Receipt,
        adapters: &dyn VersionAdapters,
    ) -> VersionedResult<v2098_01_01::brains::Receipt> {
        let refusal = |reason: &str| UnsupportedProjection {
            version: "v2099_01_01".into(),
            direction: Direction::Downcast,
            type_path: "BrainsNotesSaveResponse".into(),
            reason: reason.into(),
        };
        let projected_0 = brains_receipt_downcast_to_v_2098_01_01(source, adapters)?;
        Ok(projected_0)
    }
    /// Downgrade the complete operation error vocabulary for one adjacent step.
    pub fn downcast_brains_notes_save_error_to_v_2026_12_01(
        source: &v2098_01_01::brains::NotesSaveError,
        adapters: &dyn VersionAdapters,
    ) -> VersionedResult<v2026_12_01::brains::NotesSaveError> {
        match source {
            v2098_01_01::brains::NotesSaveError::EditRejected(value) => {
                brains_edit_rejected_downcast_to_v_2026_12_01(value, adapters)
                    .map(v2026_12_01::brains::NotesSaveError::EditRejected)
            }
            v2098_01_01::brains::NotesSaveError::Framework(error) => Ok(
                v2026_12_01::brains::NotesSaveError::Framework(error.clone()),
            ),
        }
    }
    /// Downgrade the complete operation error vocabulary for one adjacent step.
    pub fn downcast_brains_notes_save_error_to_v_2098_01_01(
        source: &v2099_01_01::brains::NotesSaveError,
        adapters: &dyn VersionAdapters,
    ) -> VersionedResult<v2098_01_01::brains::NotesSaveError> {
        match source {
            v2099_01_01::brains::NotesSaveError::EditRejected(value) => {
                brains_edit_rejected_downcast_to_v_2098_01_01(value, adapters)
                    .map(v2098_01_01::brains::NotesSaveError::EditRejected)
            }
            v2099_01_01::brains::NotesSaveError::Framework(error) => Ok(
                v2098_01_01::brains::NotesSaveError::Framework(error.clone()),
            ),
        }
    }
    fn decode_wire_v_2026_12_01_brains_note(
        wire: &::serde_json::Value,
    ) -> Result<v2026_12_01::brains::Note, String> {
        let object = wire
            .as_object()
            .ok_or_else(|| "expected a served-version object".to_string())?;
        let keys: &[&str] = &["text"];
        let forbidden: &[&str] = &["label"];
        for key in object.keys() {
            if forbidden.contains(&key.as_str()) || !keys.contains(&key.as_str()) {
                return Err(format!("field {key} is not declared in served version"));
            }
        }
        let raw_0 = object
            .get("text")
            .ok_or_else(|| concat!("required wire field is missing: ", "text").to_string())?;
        let value_0: String = ::serde_json::from_value::<String>(::std::clone::Clone::clone(raw_0))
            .map_err(|error| error.to_string())?;
        Ok(v2026_12_01::brains::Note { text: value_0 })
    }
    fn decode_wire_v_2098_01_01_brains_note(
        wire: &::serde_json::Value,
    ) -> Result<v2098_01_01::brains::Note, String> {
        let object = wire
            .as_object()
            .ok_or_else(|| "expected a served-version object".to_string())?;
        let keys: &[&str] = &["text"];
        let forbidden: &[&str] = &["label"];
        for key in object.keys() {
            if forbidden.contains(&key.as_str()) || !keys.contains(&key.as_str()) {
                return Err(format!("field {key} is not declared in served version"));
            }
        }
        let raw_0 = object
            .get("text")
            .ok_or_else(|| concat!("required wire field is missing: ", "text").to_string())?;
        let value_0: String = ::serde_json::from_value::<String>(::std::clone::Clone::clone(raw_0))
            .map_err(|error| error.to_string())?;
        Ok(v2098_01_01::brains::Note { text: value_0 })
    }
    fn decode_wire_v_2099_01_01_brains_note(
        wire: &::serde_json::Value,
    ) -> Result<v2099_01_01::brains::Note, String> {
        let object = wire
            .as_object()
            .ok_or_else(|| "expected a served-version object".to_string())?;
        let keys: &[&str] = &["label", "text"];
        let forbidden: &[&str] = &[];
        for key in object.keys() {
            if forbidden.contains(&key.as_str()) || !keys.contains(&key.as_str()) {
                return Err(format!("field {key} is not declared in served version"));
            }
        }
        let raw_0 = object
            .get("text")
            .ok_or_else(|| concat!("required wire field is missing: ", "text").to_string())?;
        let value_0: String = ::serde_json::from_value::<String>(::std::clone::Clone::clone(raw_0))
            .map_err(|error| error.to_string())?;
        let raw_1 = object.get("label").unwrap_or(&::serde_json::Value::Null);
        let value_1: Option<String> = if (raw_1).is_null() {
            Ok::<_, String>(None)
        } else {
            ::serde_json::from_value::<String>(::std::clone::Clone::clone(raw_1))
                .map_err(|error| error.to_string())
                .map(Some)
        }?;
        Ok(v2099_01_01::brains::Note {
            text: value_0,
            label: value_1,
        })
    }
    /// The complete typed result of this operation in one frozen contract.
    pub type BrainsNotesSaveResultV20261201 =
        Result<v2026_12_01::brains::Receipt, v2026_12_01::brains::NotesSaveError>;
    /// Validate the served request before executing any business conversion.
    pub fn decode_and_upcast_brains_notes_save_from_v_2026_12_01(
        wire: ::serde_json::Value,
        adapters: &dyn VersionAdapters,
    ) -> Result<BrainsNotesSaveRequestV20990101, AdaptationError> {
        let object = wire.as_object().ok_or_else(|| {
            AdaptationError::Validation("request parameter envelope must be an object".into())
        })?;
        let keys: &[&str] = &["note"];
        if let Some(key) = object.keys().find(|key| !keys.contains(&key.as_str())) {
            return Err(AdaptationError::Validation(format!(
                "unknown source parameter {key}"
            )));
        }
        let raw_0 = object.get("note").ok_or_else(|| {
            AdaptationError::Validation(concat!("missing source parameter ", "note").into())
        })?;
        let value_0: v2026_12_01::brains::Note =
            decode_wire_v_2026_12_01_brains_note(raw_0).map_err(AdaptationError::Validation)?;
        let source = BrainsNotesSaveRequestV20261201 { note: value_0 };
        let source = brains_notes_save_request_upcast_from_v_2026_12_01(&source, adapters)?;
        let source = brains_notes_save_request_upcast_from_v_2098_01_01(&source, adapters)?;
        Ok(source)
    }
    /// Project an owned Head result and retain it unchanged on any refusal.
    pub fn downcast_brains_notes_save_from_v_2026_12_01_outcome(
        head: BrainsNotesSaveResultV20990101,
        adapters: &dyn VersionAdapters,
    ) -> ProjectionOutcome<BrainsNotesSaveResultV20261201, BrainsNotesSaveResultV20990101> {
        match &head {
            Ok(source) => {
                let source =
                    match brains_notes_save_response_downcast_to_v_2098_01_01(source, adapters) {
                        Ok(value) => value,
                        Err(error) => {
                            return ProjectionOutcome::Unsupported { head, error };
                        }
                    };
                let source =
                    match brains_notes_save_response_downcast_to_v_2026_12_01(&source, adapters) {
                        Ok(value) => value,
                        Err(error) => {
                            return ProjectionOutcome::Unsupported { head, error };
                        }
                    };
                ProjectionOutcome::Projected(Ok(source))
            }
            Err(source) => {
                let source =
                    match downcast_brains_notes_save_error_to_v_2098_01_01(source, adapters) {
                        Ok(value) => value,
                        Err(error) => {
                            return ProjectionOutcome::Unsupported { head, error };
                        }
                    };
                let source =
                    match downcast_brains_notes_save_error_to_v_2026_12_01(&source, adapters) {
                        Ok(value) => value,
                        Err(error) => {
                            return ProjectionOutcome::Unsupported { head, error };
                        }
                    };
                ProjectionOutcome::Projected(Err(source))
            }
        }
    }
    /// Execute a caller-supplied Head handler once after successful adaptation.
    pub async fn dispatch_brains_notes_save_from_v_2026_12_01<F, Fut>(
        wire: ::serde_json::Value,
        handler: F,
        adapters: &(dyn VersionAdapters + Sync),
    ) -> Result<
        ProjectionOutcome<BrainsNotesSaveResultV20261201, BrainsNotesSaveResultV20990101>,
        AdaptationError,
    >
    where
        F: FnOnce(BrainsNotesSaveRequestV20990101, VersionContext) -> Fut,
        Fut: ::std::future::Future<Output = BrainsNotesSaveResultV20990101>,
    {
        let input = decode_and_upcast_brains_notes_save_from_v_2026_12_01(wire, adapters)?;
        let head = handler(
            input,
            VersionContext {
                original_version: Version::V20261201,
            },
        )
        .await;
        Ok(downcast_brains_notes_save_from_v_2026_12_01_outcome(
            head, adapters,
        ))
    }
    /// The complete typed result of this operation in one frozen contract.
    pub type BrainsNotesSaveResultV20980101 =
        Result<v2098_01_01::brains::Receipt, v2098_01_01::brains::NotesSaveError>;
    /// Validate the served request before executing any business conversion.
    pub fn decode_and_upcast_brains_notes_save_from_v_2098_01_01(
        wire: ::serde_json::Value,
        adapters: &dyn VersionAdapters,
    ) -> Result<BrainsNotesSaveRequestV20990101, AdaptationError> {
        let object = wire.as_object().ok_or_else(|| {
            AdaptationError::Validation("request parameter envelope must be an object".into())
        })?;
        let keys: &[&str] = &["note"];
        if let Some(key) = object.keys().find(|key| !keys.contains(&key.as_str())) {
            return Err(AdaptationError::Validation(format!(
                "unknown source parameter {key}"
            )));
        }
        let raw_0 = object.get("note").ok_or_else(|| {
            AdaptationError::Validation(concat!("missing source parameter ", "note").into())
        })?;
        let value_0: v2098_01_01::brains::Note =
            decode_wire_v_2098_01_01_brains_note(raw_0).map_err(AdaptationError::Validation)?;
        let source = BrainsNotesSaveRequestV20980101 { note: value_0 };
        let source = brains_notes_save_request_upcast_from_v_2098_01_01(&source, adapters)?;
        Ok(source)
    }
    /// Project an owned Head result and retain it unchanged on any refusal.
    pub fn downcast_brains_notes_save_from_v_2098_01_01_outcome(
        head: BrainsNotesSaveResultV20990101,
        adapters: &dyn VersionAdapters,
    ) -> ProjectionOutcome<BrainsNotesSaveResultV20980101, BrainsNotesSaveResultV20990101> {
        match &head {
            Ok(source) => {
                let source =
                    match brains_notes_save_response_downcast_to_v_2098_01_01(source, adapters) {
                        Ok(value) => value,
                        Err(error) => {
                            return ProjectionOutcome::Unsupported { head, error };
                        }
                    };
                ProjectionOutcome::Projected(Ok(source))
            }
            Err(source) => {
                let source =
                    match downcast_brains_notes_save_error_to_v_2098_01_01(source, adapters) {
                        Ok(value) => value,
                        Err(error) => {
                            return ProjectionOutcome::Unsupported { head, error };
                        }
                    };
                ProjectionOutcome::Projected(Err(source))
            }
        }
    }
    /// Execute a caller-supplied Head handler once after successful adaptation.
    pub async fn dispatch_brains_notes_save_from_v_2098_01_01<F, Fut>(
        wire: ::serde_json::Value,
        handler: F,
        adapters: &(dyn VersionAdapters + Sync),
    ) -> Result<
        ProjectionOutcome<BrainsNotesSaveResultV20980101, BrainsNotesSaveResultV20990101>,
        AdaptationError,
    >
    where
        F: FnOnce(BrainsNotesSaveRequestV20990101, VersionContext) -> Fut,
        Fut: ::std::future::Future<Output = BrainsNotesSaveResultV20990101>,
    {
        let input = decode_and_upcast_brains_notes_save_from_v_2098_01_01(wire, adapters)?;
        let head = handler(
            input,
            VersionContext {
                original_version: Version::V20980101,
            },
        )
        .await;
        Ok(downcast_brains_notes_save_from_v_2098_01_01_outcome(
            head, adapters,
        ))
    }
    /// The complete typed result of this operation in one frozen contract.
    pub type BrainsNotesSaveResultV20990101 =
        Result<v2099_01_01::brains::Receipt, v2099_01_01::brains::NotesSaveError>;
    /// Validate the served request before executing any business conversion.
    pub fn decode_and_upcast_brains_notes_save_from_v_2099_01_01(
        wire: ::serde_json::Value,
        adapters: &dyn VersionAdapters,
    ) -> Result<BrainsNotesSaveRequestV20990101, AdaptationError> {
        let object = wire.as_object().ok_or_else(|| {
            AdaptationError::Validation("request parameter envelope must be an object".into())
        })?;
        let keys: &[&str] = &["note"];
        if let Some(key) = object.keys().find(|key| !keys.contains(&key.as_str())) {
            return Err(AdaptationError::Validation(format!(
                "unknown source parameter {key}"
            )));
        }
        let raw_0 = object.get("note").ok_or_else(|| {
            AdaptationError::Validation(concat!("missing source parameter ", "note").into())
        })?;
        let value_0: v2099_01_01::brains::Note =
            decode_wire_v_2099_01_01_brains_note(raw_0).map_err(AdaptationError::Validation)?;
        let source = BrainsNotesSaveRequestV20990101 { note: value_0 };
        Ok(source)
    }
    /// Project an owned Head result and retain it unchanged on any refusal.
    pub fn downcast_brains_notes_save_from_v_2099_01_01_outcome(
        head: BrainsNotesSaveResultV20990101,
        adapters: &dyn VersionAdapters,
    ) -> ProjectionOutcome<BrainsNotesSaveResultV20990101, BrainsNotesSaveResultV20990101> {
        ProjectionOutcome::Projected(head)
    }
    /// Execute a caller-supplied Head handler once after successful adaptation.
    pub async fn dispatch_brains_notes_save_from_v_2099_01_01<F, Fut>(
        wire: ::serde_json::Value,
        handler: F,
        adapters: &(dyn VersionAdapters + Sync),
    ) -> Result<
        ProjectionOutcome<BrainsNotesSaveResultV20990101, BrainsNotesSaveResultV20990101>,
        AdaptationError,
    >
    where
        F: FnOnce(BrainsNotesSaveRequestV20990101, VersionContext) -> Fut,
        Fut: ::std::future::Future<Output = BrainsNotesSaveResultV20990101>,
    {
        let input = decode_and_upcast_brains_notes_save_from_v_2099_01_01(wire, adapters)?;
        let head = handler(
            input,
            VersionContext {
                original_version: Version::V20990101,
            },
        )
        .await;
        Ok(downcast_brains_notes_save_from_v_2099_01_01_outcome(
            head, adapters,
        ))
    }
    /// The caller-selected version's projected model type.
    pub enum BrainsEditRejectedProjection {
        V20261201(v2026_12_01::brains::EditRejected),
        V20980101(v2098_01_01::brains::EditRejected),
        V20990101(v2099_01_01::brains::EditRejected),
    }
    /// Project an owned Head model onto an explicitly resolved version.
    pub fn downcast_brains_edit_rejected(
        version: Version,
        head: v2099_01_01::brains::EditRejected,
        adapters: &dyn VersionAdapters,
    ) -> VersionedResult<BrainsEditRejectedProjection> {
        match version {
            Version::V20261201 => {
                let source = brains_edit_rejected_downcast_to_v_2098_01_01(&head, adapters)?;
                let source = brains_edit_rejected_downcast_to_v_2026_12_01(&source, adapters)?;
                Ok(BrainsEditRejectedProjection::V20261201(source))
            }
            Version::V20980101 => {
                let source = brains_edit_rejected_downcast_to_v_2098_01_01(&head, adapters)?;
                Ok(BrainsEditRejectedProjection::V20980101(source))
            }
            Version::V20990101 => {
                let source = head;
                Ok(BrainsEditRejectedProjection::V20990101(source))
            }
        }
    }
    /// The caller-selected version's projected model type.
    pub enum BrainsReceiptProjection {
        V20261201(v2026_12_01::brains::Receipt),
        V20980101(v2098_01_01::brains::Receipt),
        V20990101(v2099_01_01::brains::Receipt),
    }
    /// Project an owned Head model onto an explicitly resolved version.
    pub fn downcast_brains_receipt(
        version: Version,
        head: v2099_01_01::brains::Receipt,
        adapters: &dyn VersionAdapters,
    ) -> VersionedResult<BrainsReceiptProjection> {
        match version {
            Version::V20261201 => {
                let source = brains_receipt_downcast_to_v_2098_01_01(&head, adapters)?;
                let source = brains_receipt_downcast_to_v_2026_12_01(&source, adapters)?;
                Ok(BrainsReceiptProjection::V20261201(source))
            }
            Version::V20980101 => {
                let source = brains_receipt_downcast_to_v_2098_01_01(&head, adapters)?;
                Ok(BrainsReceiptProjection::V20980101(source))
            }
            Version::V20990101 => {
                let source = head;
                Ok(BrainsReceiptProjection::V20990101(source))
            }
        }
    }
    /// Outcome in the caller's explicitly selected contract version.
    pub enum BrainsNotesSaveOutcome {
        V20261201(BrainsNotesSaveResultV20261201),
        V20980101(BrainsNotesSaveResultV20980101),
        V20990101(BrainsNotesSaveResultV20990101),
    }
    /// Decode a request using an application-resolved version before any hook.
    pub fn decode_and_upcast_brains_notes_save(
        version: Version,
        wire: ::serde_json::Value,
        adapters: &dyn VersionAdapters,
    ) -> Result<BrainsNotesSaveRequestV20990101, AdaptationError> {
        match version {
            Version::V20261201 => {
                decode_and_upcast_brains_notes_save_from_v_2026_12_01(wire, adapters)
            }
            Version::V20980101 => {
                decode_and_upcast_brains_notes_save_from_v_2098_01_01(wire, adapters)
            }
            Version::V20990101 => {
                decode_and_upcast_brains_notes_save_from_v_2099_01_01(wire, adapters)
            }
        }
    }
    /// Retain the original owned Head outcome when any projection refuses.
    pub fn downcast_brains_notes_save_outcome(
        version: Version,
        head: BrainsNotesSaveResultV20990101,
        adapters: &dyn VersionAdapters,
    ) -> ProjectionOutcome<BrainsNotesSaveOutcome, BrainsNotesSaveResultV20990101> {
        match version {
            Version::V20261201 => {
                match downcast_brains_notes_save_from_v_2026_12_01_outcome(head, adapters) {
                    ProjectionOutcome::Projected(value) => {
                        ProjectionOutcome::Projected(BrainsNotesSaveOutcome::V20261201(value))
                    }
                    ProjectionOutcome::Unsupported { head, error } => {
                        ProjectionOutcome::Unsupported { head, error }
                    }
                }
            }
            Version::V20980101 => {
                match downcast_brains_notes_save_from_v_2098_01_01_outcome(head, adapters) {
                    ProjectionOutcome::Projected(value) => {
                        ProjectionOutcome::Projected(BrainsNotesSaveOutcome::V20980101(value))
                    }
                    ProjectionOutcome::Unsupported { head, error } => {
                        ProjectionOutcome::Unsupported { head, error }
                    }
                }
            }
            Version::V20990101 => {
                match downcast_brains_notes_save_from_v_2099_01_01_outcome(head, adapters) {
                    ProjectionOutcome::Projected(value) => {
                        ProjectionOutcome::Projected(BrainsNotesSaveOutcome::V20990101(value))
                    }
                    ProjectionOutcome::Unsupported { head, error } => {
                        ProjectionOutcome::Unsupported { head, error }
                    }
                }
            }
        }
    }
    /// Execute a Head handler once; the application supplies version resolution.
    pub async fn dispatch_brains_notes_save<F, Fut>(
        version: Version,
        wire: ::serde_json::Value,
        handler: F,
        adapters: &(dyn VersionAdapters + Sync),
    ) -> Result<
        ProjectionOutcome<BrainsNotesSaveOutcome, BrainsNotesSaveResultV20990101>,
        AdaptationError,
    >
    where
        F: FnOnce(BrainsNotesSaveRequestV20990101, VersionContext) -> Fut,
        Fut: ::std::future::Future<Output = BrainsNotesSaveResultV20990101>,
    {
        let input = decode_and_upcast_brains_notes_save(version, wire, adapters)?;
        let head = handler(
            input,
            VersionContext {
                original_version: version,
            },
        )
        .await;
        Ok(downcast_brains_notes_save_outcome(version, head, adapters))
    }
}
