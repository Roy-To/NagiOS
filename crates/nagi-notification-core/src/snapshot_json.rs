//! Candidate JSON body for the Profile owner's existing revisioned envelope.
//! The owner resolves stable source references; the body contains no Session,
//! Profile identifier, grant or authenticated caller.

use std::collections::BTreeSet;

use nagi_localization::MessageId;
use serde::{Deserialize, Serialize};

use crate::model::*;
use crate::store::*;

const MAX_PAYLOAD_BYTES: usize = 1024 * 1024;
const MAX_RECORDS: usize = 256;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    schema_version: u16,
    generation: u64,
    records: Vec<Record>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    id: [u8; MAX_NOTIFICATION_ID_BYTES],
    source_identity: String,
    source_kind: SourceKind,
    source_reference: String,
    attribution: Content,
    title: Content,
    body: Content,
    priority: Priority,
    severity: Severity,
    created_at: Timestamp,
    expires_at: Option<Timestamp>,
    read_state: ReadState,
    lifecycle: LifecycleState,
    grouping_key: Option<String>,
    actions: Vec<Action>,
    delivery: DeliveryState,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Content {
    Localized { message: Message },
    PublicText { text: String },
    Redacted,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Message {
    message_id: String,
    arguments: Vec<Field>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Action {
    id: String,
    label: Option<Message>,
    parameters: Vec<Field>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Field {
    name: String,
    value: Value,
    sensitivity: Sensitivity,
}

// Arguments and action parameters have the same primitive payload values.
#[derive(Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
enum Value {
    Text(String),
    Signed(i64),
    Unsigned(u64),
    Boolean(bool),
    Redacted,
}

macro_rules! value_conversion {
    ($model:ident) => {
        impl From<&$model> for Value {
            fn from(value: &$model) -> Self {
                match value {
                    $model::Text(value) => Self::Text(value.clone()),
                    $model::Signed(value) => Self::Signed(*value),
                    $model::Unsigned(value) => Self::Unsigned(*value),
                    $model::Boolean(value) => Self::Boolean(*value),
                    $model::Redacted => Self::Redacted,
                }
            }
        }

        impl From<Value> for $model {
            fn from(value: Value) -> Self {
                match value {
                    Value::Text(value) => Self::Text(value),
                    Value::Signed(value) => Self::Signed(value),
                    Value::Unsigned(value) => Self::Unsigned(value),
                    Value::Boolean(value) => Self::Boolean(value),
                    Value::Redacted => Self::Redacted,
                }
            }
        }
    };
}

value_conversion!(ArgumentValue);
value_conversion!(ActionValue);

impl From<&LocalizedMessage> for Message {
    fn from(message: &LocalizedMessage) -> Self {
        Self {
            message_id: message.message_id().as_str().into(),
            arguments: message
                .arguments()
                .iter()
                .map(|argument| Field {
                    name: argument.name().into(),
                    value: argument.value().into(),
                    sensitivity: argument.sensitivity(),
                })
                .collect(),
        }
    }
}

impl TryFrom<Message> for LocalizedMessage {
    type Error = CorruptionCode;

    fn try_from(message: Message) -> Result<Self, Self::Error> {
        let message_id =
            MessageId::new(message.message_id).map_err(|_| CorruptionCode::MalformedSnapshot)?;
        let arguments = message
            .arguments
            .into_iter()
            .map(|field| {
                LocalizedArgument::new(field.name, field.value.into(), field.sensitivity)
                    .map_err(|_| CorruptionCode::MalformedSnapshot)
            })
            .collect::<Result<_, _>>()?;
        Self::new(message_id, arguments).map_err(|_| CorruptionCode::MalformedSnapshot)
    }
}

impl From<&ActionDescriptor> for Action {
    fn from(action: &ActionDescriptor) -> Self {
        Self {
            id: action.id().as_str().into(),
            label: action.label().map(Message::from),
            parameters: action
                .parameters()
                .iter()
                .map(|parameter| Field {
                    name: parameter.name().into(),
                    value: parameter.value().into(),
                    sensitivity: parameter.sensitivity(),
                })
                .collect(),
        }
    }
}

impl TryFrom<Action> for ActionDescriptor {
    type Error = CorruptionCode;

    fn try_from(action: Action) -> Result<Self, Self::Error> {
        let id = ActionId::new(action.id).map_err(|_| CorruptionCode::MalformedSnapshot)?;
        let label = action.label.map(LocalizedMessage::try_from).transpose()?;
        let parameters = action
            .parameters
            .into_iter()
            .map(|field| {
                ActionParameter::new(field.name, field.value.into(), field.sensitivity)
                    .map_err(|_| CorruptionCode::MalformedSnapshot)
            })
            .collect::<Result<_, _>>()?;
        Self::new(id, label, parameters).map_err(|_| CorruptionCode::MalformedSnapshot)
    }
}

impl From<&NotificationContent> for Content {
    fn from(content: &NotificationContent) -> Self {
        match content {
            NotificationContent::Localized(message) => Self::Localized {
                message: message.into(),
            },
            NotificationContent::UserText { text, .. } => Self::PublicText { text: text.clone() },
            NotificationContent::Redacted => Self::Redacted,
        }
    }
}

impl TryFrom<Content> for NotificationContent {
    type Error = CorruptionCode;

    fn try_from(content: Content) -> Result<Self, Self::Error> {
        match content {
            Content::Localized { message } => Ok(Self::localized(message.try_into()?)),
            Content::PublicText { text } => Self::user_text(text, Sensitivity::Public)
                .map_err(|_| CorruptionCode::MalformedSnapshot),
            Content::Redacted => Ok(Self::Redacted),
        }
    }
}

impl Record {
    fn from_record<S>(row: &NotificationRecord<S>, source: SafeSourceReference) -> Self {
        Self {
            id: *row.id().as_bytes(),
            source_identity: source.as_str().into(),
            source_kind: row.source().kind(),
            source_reference: row.source().diagnostic_reference().as_str().into(),
            attribution: row.source().attribution().into(),
            title: row.title().into(),
            body: row.body().into(),
            priority: row.priority(),
            severity: row.severity(),
            created_at: row.created_at(),
            expires_at: row.expires_at(),
            read_state: row.read_state(),
            lifecycle: row.lifecycle(),
            grouping_key: row.grouping_key().map(|key| key.as_str().to_owned()),
            actions: row.actions().iter().map(Action::from).collect(),
            delivery: row.delivery,
        }
    }

    fn into_record<S>(
        self,
        resolve: &impl Fn(SourceKind, &SafeSourceReference) -> Result<S, CorruptionCode>,
    ) -> Result<NotificationRecord<S>, CorruptionCode> {
        let identity = SafeSourceReference::new(self.source_identity)
            .map_err(|_| CorruptionCode::MalformedSnapshot)?;
        let reference = SafeSourceReference::new(self.source_reference)
            .map_err(|_| CorruptionCode::MalformedSnapshot)?;
        let id = NotificationId::new(self.id).map_err(|_| CorruptionCode::MalformedSnapshot)?;
        let grouping_key = self
            .grouping_key
            .map(GroupingKey::new)
            .transpose()
            .map_err(|_| CorruptionCode::MalformedSnapshot)?;
        if self.actions.len() > MAX_ACTIONS {
            return Err(CorruptionCode::MalformedSnapshot);
        }
        let actions = self
            .actions
            .into_iter()
            .map(ActionDescriptor::try_from)
            .collect::<Result<_, _>>()?;

        let source = VerifiedSource::from_identity_adapter(
            resolve(self.source_kind, &identity)?,
            self.source_kind,
            self.attribution.try_into()?,
            reference,
        );
        Ok(NotificationRecord {
            id,
            source,
            grouping_key,
            actions,
            title: self.title.try_into()?,
            body: self.body.try_into()?,
            priority: self.priority,
            severity: self.severity,
            created_at: self.created_at,
            expires_at: self.expires_at,
            read_state: self.read_state,
            lifecycle: self.lifecycle,
            delivery: self.delivery,
        })
    }
}

fn valid_public_text(content: &NotificationContent) -> bool {
    match content {
        NotificationContent::UserText { text, .. } => {
            !text.trim().is_empty() && text.len() <= MAX_CONTENT_BYTES
        }
        _ => true,
    }
}

fn validate_records<S>(records: &[NotificationRecord<S>]) -> Result<(), CorruptionCode> {
    let mut ids = BTreeSet::new();
    if records.len() > MAX_RECORDS
        || records.iter().any(|record| {
            !ids.insert(record.id())
                || !record.respects_storage_redaction()
                || !valid_public_text(record.source().attribution())
                || !valid_public_text(record.title())
                || !valid_public_text(record.body())
                || record.estimated_bytes() > MAX_NOTIFICATION_BYTES
        })
    {
        return Err(CorruptionCode::MalformedSnapshot);
    }
    Ok(())
}

/// The owner projects each source to an already validated stable reference.
pub fn encode<S>(
    snapshot: &NotificationSnapshot<S>,
    source_reference: impl Fn(&S) -> Result<SafeSourceReference, PersistenceError>,
) -> Result<Vec<u8>, PersistenceError> {
    if snapshot.schema_version() != NOTIFICATION_STORE_SCHEMA_VERSION || snapshot.generation() == 0
    {
        return Err(PersistenceError::Corrupt);
    }
    validate_records(snapshot.records()).map_err(|_| PersistenceError::Corrupt)?;
    let records = snapshot
        .records()
        .iter()
        .map(|row| {
            source_reference(row.source().identity()).map(|source| Record::from_record(row, source))
        })
        .collect::<Result<_, _>>()?;
    let bytes = serde_json::to_vec(&Body {
        schema_version: snapshot.schema_version(),
        generation: snapshot.generation(),
        records,
    })
    .map_err(|_| PersistenceError::Corrupt)?;
    if bytes.len() > MAX_PAYLOAD_BYTES {
        return Err(PersistenceError::QuotaExceeded);
    }
    Ok(bytes)
}

/// The resolver restores attribution identity only. Its result must never
/// grant authority or replace the live authenticated caller.
pub fn decode<S>(
    bytes: &[u8],
    resolve: impl Fn(SourceKind, &SafeSourceReference) -> Result<S, CorruptionCode>,
) -> Result<NotificationSnapshot<S>, CorruptionCode> {
    if bytes.len() > MAX_PAYLOAD_BYTES {
        return Err(CorruptionCode::MalformedSnapshot);
    }
    let body: Body =
        serde_json::from_slice(bytes).map_err(|_| CorruptionCode::MalformedSnapshot)?;
    if body.schema_version != NOTIFICATION_STORE_SCHEMA_VERSION {
        return Err(CorruptionCode::UnsupportedEncoding);
    }
    if body.generation == 0 || body.records.len() > MAX_RECORDS {
        return Err(CorruptionCode::MalformedSnapshot);
    }
    let records = body
        .records
        .into_iter()
        .map(|row| row.into_record(&resolve))
        .collect::<Result<Vec<_>, _>>()?;
    validate_records(&records)?;
    Ok(NotificationSnapshot::from_parts(
        body.schema_version,
        body.generation,
        records,
    ))
}
