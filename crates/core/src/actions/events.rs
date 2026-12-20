//! Closed, versioned event payloads for the action runner (ADR 0031).

use super::ActionError;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};
use serde_json::{Map, Value};
use uuid::Uuid;

/// Version 1 task invalidation reference: only server-derived company and revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskReferenceV1 {
    company_id: Uuid,
    revision: i64,
}

impl TaskReferenceV1 {
    /// Construct a validated version 1 task reference.
    pub fn new(company_id: Uuid, revision: i64) -> Result<Self, ActionError> {
        if company_id.is_nil() || revision < 1 {
            return Err(ActionError::Invalid);
        }
        Ok(Self {
            company_id,
            revision,
        })
    }

    pub fn company_id(&self) -> Uuid {
        self.company_id
    }

    pub fn revision(&self) -> i64 {
        self.revision
    }
}

/// Closed set of versioned task payloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskEventPayload {
    V1(TaskReferenceV1),
}

impl TaskEventPayload {
    pub fn v1(company_id: Uuid, revision: i64) -> Result<Self, ActionError> {
        Ok(Self::V1(TaskReferenceV1::new(company_id, revision)?))
    }

    pub fn company_id(&self) -> Uuid {
        match self {
            Self::V1(v1) => v1.company_id(),
        }
    }

    pub fn revision(&self) -> i64 {
        match self {
            Self::V1(v1) => v1.revision(),
        }
    }
}

/// Closed set of payloads stored in `event.payload`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EventPayload {
    /// Legacy and non-task events that store `{}`.
    #[default]
    Empty,
    /// Versioned task reference for invalidation (ADR 0031).
    Task(TaskEventPayload),
}

/// An event produced by an [`super::Action`] with an optional structured payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionEvent {
    pub kind: &'static str,
    pub subject: Uuid,
    pub payload: EventPayload,
    legacy_empty: bool,
}

impl ActionEvent {
    /// Create a legacy/non-task event whose stored `payload` remains `{}`.
    pub fn empty(kind: &'static str, subject: Uuid) -> Self {
        Self {
            kind,
            subject,
            payload: EventPayload::Empty,
            legacy_empty: false,
        }
    }

    /// Distinct internal conversion path for original `Action::execute` (`Vec<Event>`)
    /// callers while producers migrate to versioned task payloads.
    pub(super) fn legacy(kind: &'static str, subject: Uuid) -> Self {
        Self {
            kind,
            subject,
            payload: EventPayload::Empty,
            legacy_empty: true,
        }
    }

    pub(super) fn is_legacy_empty(&self) -> bool {
        self.legacy_empty && self.payload.is_empty()
    }

    /// Create a version 1 task-change event carrying only server-derived company and revision.
    pub fn task_v1(
        kind: &'static str,
        subject: Uuid,
        company_id: Uuid,
        revision: i64,
    ) -> Result<Self, ActionError> {
        if !is_task_event_kind(kind) || subject.is_nil() {
            return Err(ActionError::Invalid);
        }
        Ok(Self {
            kind,
            subject,
            payload: EventPayload::task_v1(company_id, revision)?,
            legacy_empty: false,
        })
    }

    /// Create an event with an explicit closed payload variant.
    pub fn with_payload(kind: &'static str, subject: Uuid, payload: EventPayload) -> Self {
        Self {
            kind,
            subject,
            payload,
            legacy_empty: false,
        }
    }
}

/// Errors returned when validating or decoding an [`EventPayload`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum EventPayloadError {
    #[error("event.payload.invalid_shape")]
    InvalidShape,
    #[error("event.payload.unknown_version")]
    UnknownVersion(i64),
    #[error("event.payload.inconsistent_kind")]
    InconsistentKind,
    #[error("event.payload.inconsistent_subject")]
    InconsistentSubject,
    #[error("event.payload.inconsistent_company")]
    InconsistentCompany,
}

impl From<EventPayloadError> for ActionError {
    fn from(err: EventPayloadError) -> Self {
        match err {
            EventPayloadError::InconsistentCompany => Self::Denied,
            EventPayloadError::InvalidShape
            | EventPayloadError::UnknownVersion(_)
            | EventPayloadError::InconsistentKind
            | EventPayloadError::InconsistentSubject => Self::Invalid,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTaskPayloadV1 {
    version: i64,
    company_id: Uuid,
    revision: i64,
}

/// Returns whether `kind` follows the `task.<verb>` naming convention.
pub fn is_task_event_kind(kind: &str) -> bool {
    let Some(verb) = kind.strip_prefix("task.") else {
        return false;
    };
    !verb.is_empty()
        && verb.len() <= 48
        && verb.as_bytes()[0].is_ascii_lowercase()
        && verb
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && !verb.ends_with('_')
        && !verb.contains("__")
}

fn decode_task_object(map: &Map<String, Value>) -> Result<TaskEventPayload, EventPayloadError> {
    let Some(version) = map.get("version").and_then(Value::as_i64) else {
        return Err(EventPayloadError::InvalidShape);
    };
    if version < 1 {
        return Err(EventPayloadError::InvalidShape);
    }
    if version != 1 {
        return Err(EventPayloadError::UnknownVersion(version));
    }
    let raw: RawTaskPayloadV1 = serde_json::from_value(Value::Object(map.clone()))
        .map_err(|_| EventPayloadError::InvalidShape)?;
    let reference = TaskReferenceV1::new(raw.company_id, raw.revision)
        .map_err(|_| EventPayloadError::InvalidShape)?;
    Ok(TaskEventPayload::V1(reference))
}

impl EventPayload {
    /// Construct a version 1 task payload.
    pub fn task_v1(company_id: Uuid, revision: i64) -> Result<Self, ActionError> {
        Ok(Self::Task(TaskEventPayload::v1(company_id, revision)?))
    }

    pub fn is_empty(&self) -> bool {
        matches!(self, Self::Empty)
    }

    /// Encode into the closed JSON shape for storage.
    pub fn to_json_value(&self) -> Result<Value, ActionError> {
        match self {
            Self::Empty => Ok(Value::Object(Map::new())),
            Self::Task(TaskEventPayload::V1(v1)) => serde_json::to_value(RawTaskPayloadV1 {
                version: 1,
                company_id: v1.company_id,
                revision: v1.revision,
            })
            .map_err(|_| ActionError::Invalid),
        }
    }

    /// Decode a stored JSON payload against the event envelope's kind and subject.
    /// Empty objects `{}` remain readable for legacy events.
    pub fn decode(kind: &str, subject: Uuid, value: &Value) -> Result<Self, EventPayloadError> {
        if subject.is_nil() {
            return Err(EventPayloadError::InconsistentSubject);
        }
        let Some(map) = value.as_object() else {
            return Err(EventPayloadError::InvalidShape);
        };
        if map.is_empty() {
            return Ok(Self::Empty);
        }
        if !is_task_event_kind(kind) {
            return Err(EventPayloadError::InconsistentKind);
        }
        decode_task_object(map).map(Self::Task)
    }

    /// Decode a stored JSON payload and verify that any task reference matches `expected_company_id`.
    pub fn decode_for_company(
        kind: &str,
        subject: Uuid,
        expected_company_id: Uuid,
        value: &Value,
    ) -> Result<Self, EventPayloadError> {
        if expected_company_id.is_nil() {
            return Err(EventPayloadError::InconsistentCompany);
        }
        let payload = Self::decode(kind, subject, value)?;
        if let Self::Task(task) = &payload
            && task.company_id() != expected_company_id
        {
            return Err(EventPayloadError::InconsistentCompany);
        }
        Ok(payload)
    }
}

impl Serialize for EventPayload {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Empty => Map::<String, Value>::new().serialize(serializer),
            Self::Task(TaskEventPayload::V1(v1)) => RawTaskPayloadV1 {
                version: 1,
                company_id: v1.company_id,
                revision: v1.revision,
            }
            .serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for EventPayload {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        let Some(map) = value.as_object() else {
            return Err(D::Error::custom("event payload must be a JSON object"));
        };
        if map.is_empty() {
            return Ok(Self::Empty);
        }
        decode_task_object(map)
            .map(Self::Task)
            .map_err(|err| D::Error::custom(err.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn round_trips_empty_and_v1_task_payloads() {
        let company = Uuid::now_v7();
        let subject = Uuid::now_v7();

        let empty = EventPayload::Empty;
        let empty_json = empty.to_json_value().unwrap();
        assert_eq!(empty_json, json!({}));
        assert_eq!(
            EventPayload::decode("company.installed", subject, &empty_json),
            Ok(EventPayload::Empty)
        );
        // Legacy task events written before producers carry payloads remain readable.
        assert_eq!(
            EventPayload::decode("task.created", subject, &empty_json),
            Ok(EventPayload::Empty)
        );
        assert_eq!(
            serde_json::from_value::<EventPayload>(empty_json).unwrap(),
            EventPayload::Empty
        );

        let task = EventPayload::task_v1(company, 3).unwrap();
        let task_json = task.to_json_value().unwrap();
        assert_eq!(
            task_json,
            json!({"version": 1, "company_id": company, "revision": 3})
        );
        assert_eq!(
            EventPayload::decode_for_company("task.updated", subject, company, &task_json),
            Ok(task)
        );
        assert_eq!(
            serde_json::from_value::<EventPayload>(task_json).unwrap(),
            task
        );
    }

    #[test]
    fn rejects_arbitrary_keys_personal_text_and_invalid_values() {
        let company = Uuid::now_v7();
        let subject = Uuid::now_v7();

        for bad in [
            json!(null),
            json!([]),
            json!("task"),
            json!(42),
            json!(true),
            json!({"company_id": company, "revision": 1}),
            json!({"version": 1, "company_id": company}),
            json!({"version": 1, "revision": 1}),
            json!({"version": "1", "company_id": company, "revision": 1}),
            json!({"version": 1.5, "company_id": company, "revision": 1}),
            json!({"version": 0, "company_id": company, "revision": 1}),
            json!({"version": -1, "company_id": company, "revision": 1}),
            json!({"version": 1, "company_id": Uuid::nil(), "revision": 1}),
            json!({"version": 1, "company_id": "not-a-uuid", "revision": 1}),
            json!({"version": 1, "company_id": company, "revision": 0}),
            json!({"version": 1, "company_id": company, "revision": -5}),
            json!({"version": 1, "company_id": company, "revision": "1"}),
            json!({"version": 1, "company_id": company, "revision": 1, "extra": true}),
            json!({"version": 1, "company_id": company, "revision": 1, "title": "Pay Bob"}),
            json!({"version": 1, "company_id": company, "revision": 1, "name": "Alice"}),
            json!({"version": 1, "company_id": company, "revision": 1, "comment": "Personal note"}),
            json!({"version": 1, "company_id": company, "revision": 1, "file_path": "/srv/a"}),
            json!({"version": 1, "company_id": company, "revision": 1, "session": "secret"}),
        ] {
            assert_eq!(
                EventPayload::decode("task.updated", subject, &bad),
                Err(EventPayloadError::InvalidShape),
                "expected InvalidShape for {bad}"
            );
            assert!(
                serde_json::from_value::<EventPayload>(bad.clone()).is_err(),
                "expected serde rejection for {bad}"
            );
        }
    }

    #[test]
    fn distinguishes_unknown_versions_and_inconsistent_envelope_fields() {
        let company = Uuid::now_v7();
        let other_company = Uuid::now_v7();
        let subject = Uuid::now_v7();

        assert_eq!(
            EventPayload::decode(
                "task.updated",
                subject,
                &json!({"version": 2, "company_id": company, "revision": 1, "future": true})
            ),
            Err(EventPayloadError::UnknownVersion(2))
        );

        let valid = json!({"version": 1, "company_id": company, "revision": 1});
        for bad_kind in ["person.invited", "project.created", "task.", "task.Bad", ""] {
            assert_eq!(
                EventPayload::decode(bad_kind, subject, &valid),
                Err(EventPayloadError::InconsistentKind),
                "expected InconsistentKind for {bad_kind}"
            );
        }

        assert_eq!(
            EventPayload::decode("task.updated", Uuid::nil(), &valid),
            Err(EventPayloadError::InconsistentSubject)
        );
        assert_eq!(
            EventPayload::decode_for_company("task.updated", subject, other_company, &valid),
            Err(EventPayloadError::InconsistentCompany)
        );
        assert_eq!(
            EventPayload::decode_for_company("task.updated", subject, Uuid::nil(), &valid),
            Err(EventPayloadError::InconsistentCompany)
        );

        assert_eq!(
            ActionEvent::task_v1("person.invited", subject, company, 1),
            Err(ActionError::Invalid)
        );
        assert_eq!(
            ActionEvent::task_v1("task.updated", Uuid::nil(), company, 1),
            Err(ActionError::Invalid)
        );
        assert_eq!(
            ActionEvent::task_v1("task.updated", subject, Uuid::nil(), 1),
            Err(ActionError::Invalid)
        );
        assert_eq!(
            ActionEvent::task_v1("task.updated", subject, company, 0),
            Err(ActionError::Invalid)
        );
    }
}
