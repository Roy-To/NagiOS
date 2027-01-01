use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::de::{self, DeserializeOwned, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

use crate::InstallerError;

pub const INVENTORY_SCHEMA_VERSION: u32 = 1;
pub const JOURNAL_SCHEMA_VERSION: u32 = 1;

static NEXT_TRANSACTION_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) fn new_transaction_id() -> String {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let sequence = NEXT_TRANSACTION_ID.fetch_add(1, Ordering::Relaxed);
    format!(
        "{timestamp:032x}-{:08x}-{sequence:016x}",
        std::process::id()
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallOperation {
    FreshInstall,
    Upgrade,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CapabilityDelta {
    pub unchanged: Vec<String>,
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

impl CapabilityDelta {
    pub(crate) fn between(previous: &[String], requested: &[String]) -> Self {
        let previous = previous.iter().collect::<std::collections::BTreeSet<_>>();
        let requested = requested.iter().collect::<std::collections::BTreeSet<_>>();
        Self {
            unchanged: previous
                .intersection(&requested)
                .map(|value| (*value).clone())
                .collect(),
            added: requested
                .difference(&previous)
                .map(|value| (*value).clone())
                .collect(),
            removed: previous
                .difference(&requested)
                .map(|value| (*value).clone())
                .collect(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstalledPackage {
    pub app_id: String,
    pub version: String,
    /// Store-relative path; absolute host paths are never persisted.
    pub active_location: String,
    pub transaction_id: String,
    pub required_capabilities: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InventorySnapshot {
    pub generation: u64,
    packages: BTreeMap<String, InstalledPackage>,
    pending_cleanup_app_ids: Vec<String>,
}

impl InventorySnapshot {
    pub fn get(&self, app_id: &str) -> Option<&InstalledPackage> {
        self.packages.get(app_id)
    }

    pub fn packages(&self) -> impl Iterator<Item = &InstalledPackage> {
        self.packages.values()
    }

    /// Applications with committed transaction cleanup still pending.
    ///
    /// A committed install can remain active in the inventory while its journal
    /// cleanup is pending. A committed uninstall is absent from the inventory.
    /// The affected app cannot be installed or uninstalled again until recovery
    /// completes; unrelated apps remain available.
    pub fn pending_cleanup_app_ids(&self) -> impl Iterator<Item = &str> {
        self.pending_cleanup_app_ids.iter().map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.packages.len()
    }

    pub fn is_empty(&self) -> bool {
        self.packages.is_empty()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransactionPhase {
    Created,
    Validating,
    Staged,
    ReadyToCommit,
    Committing,
    Committed,
    RollingBack,
    RolledBack,
    Failed,
}

impl TransactionPhase {
    pub const fn allows_transition_to(self, next: Self) -> bool {
        use TransactionPhase::*;
        matches!(
            (self, next),
            (Created, Validating | Failed)
                | (Validating, Staged | Failed)
                | (Staged, ReadyToCommit | Failed)
                | (ReadyToCommit, Committing | Failed)
                | (Committing, Committed | RollingBack | Failed)
                | (Failed, RollingBack)
                | (RollingBack, RolledBack | Failed)
        )
    }

    pub(crate) fn is_committed(self) -> bool {
        self == Self::Committed
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum JournalOperation {
    Install,
    Uninstall,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct InventoryFile {
    pub schema_version: u32,
    pub generation: u64,
    pub packages: BTreeMap<String, InstalledPackage>,
}

impl<'de> Deserialize<'de> for InventoryFile {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let contents: InventoryFileContents = deserialize_unique_json(deserializer)?;
        Ok(Self {
            schema_version: contents.schema_version,
            generation: contents.generation,
            packages: contents.packages,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InventoryFileContents {
    schema_version: u32,
    generation: u64,
    packages: BTreeMap<String, InstalledPackage>,
}

impl Default for InventoryFile {
    fn default() -> Self {
        Self {
            schema_version: INVENTORY_SCHEMA_VERSION,
            generation: 0,
            packages: BTreeMap::new(),
        }
    }
}

impl InventoryFile {
    pub(crate) fn snapshot(&self, pending_cleanup_app_ids: Vec<String>) -> InventorySnapshot {
        InventorySnapshot {
            generation: self.generation,
            packages: self.packages.clone(),
            pending_cleanup_app_ids,
        }
    }

    pub(crate) fn update(
        &mut self,
        app_id: &str,
        package: Option<InstalledPackage>,
    ) -> Result<(), InstallerError> {
        self.generation = self.generation.checked_add(1).ok_or_else(|| {
            InstallerError::InventoryFailure("inventory generation overflow".into())
        })?;
        match package {
            Some(package) => {
                self.packages.insert(app_id.to_owned(), package);
            }
            None => {
                self.packages.remove(app_id);
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TransactionJournal {
    pub schema_version: u32,
    pub transaction_id: String,
    pub operation: JournalOperation,
    pub app_id: String,
    pub prior: Option<InstalledPackage>,
    pub target: Option<InstalledPackage>,
    pub staging_location: Option<String>,
    pub phase: TransactionPhase,
    pub failure: Option<String>,
}

impl<'de> Deserialize<'de> for TransactionJournal {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let contents: TransactionJournalContents = deserialize_unique_json(deserializer)?;
        Ok(Self {
            schema_version: contents.schema_version,
            transaction_id: contents.transaction_id,
            operation: contents.operation,
            app_id: contents.app_id,
            prior: contents.prior,
            target: contents.target,
            staging_location: contents.staging_location,
            phase: contents.phase,
            failure: contents.failure,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TransactionJournalContents {
    schema_version: u32,
    transaction_id: String,
    operation: JournalOperation,
    app_id: String,
    prior: Option<InstalledPackage>,
    target: Option<InstalledPackage>,
    staging_location: Option<String>,
    phase: TransactionPhase,
    failure: Option<String>,
}

fn deserialize_unique_json<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let checked = UniqueJsonValue::deserialize(deserializer)?;
    serde_json::from_value(checked.0).map_err(de::Error::custom)
}

struct UniqueJsonValue(serde_json::Value);

impl<'de> Deserialize<'de> for UniqueJsonValue {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(UniqueJsonValueVisitor)
    }
}

struct UniqueJsonValueVisitor;

impl<'de> Visitor<'de> for UniqueJsonValueVisitor {
    type Value = UniqueJsonValue;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value with unique object keys")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
        Ok(UniqueJsonValue(serde_json::Value::Bool(value)))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
        Ok(UniqueJsonValue(serde_json::Value::Number(value.into())))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
        Ok(UniqueJsonValue(serde_json::Value::Number(value.into())))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        let number = serde_json::Number::from_f64(value)
            .ok_or_else(|| E::custom("JSON number is not finite"))?;
        Ok(UniqueJsonValue(serde_json::Value::Number(number)))
    }

    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
        Ok(UniqueJsonValue(serde_json::Value::String(value.to_owned())))
    }

    fn visit_string<E>(self, value: String) -> Result<Self::Value, E> {
        Ok(UniqueJsonValue(serde_json::Value::String(value)))
    }

    fn visit_none<E>(self) -> Result<Self::Value, E> {
        Ok(UniqueJsonValue(serde_json::Value::Null))
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(UniqueJsonValue(serde_json::Value::Null))
    }

    fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let mut values = Vec::new();
        while let Some(value) = sequence.next_element::<UniqueJsonValue>()? {
            values.push(value.0);
        }
        Ok(UniqueJsonValue(serde_json::Value::Array(values)))
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut values = serde_json::Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if values.contains_key(&key) {
                return Err(de::Error::custom(format!(
                    "duplicate JSON object key {key:?}"
                )));
            }
            let value = map.next_value::<UniqueJsonValue>()?;
            values.insert(key, value.0);
        }
        Ok(UniqueJsonValue(serde_json::Value::Object(values)))
    }
}

impl TransactionJournal {
    pub(crate) fn transition(&mut self, next: TransactionPhase) -> Result<(), InstallerError> {
        if !self.phase.allows_transition_to(next) {
            return Err(InstallerError::InvalidTransition {
                from: format!("{:?}", self.phase),
                to: format!("{next:?}"),
            });
        }
        self.phase = next;
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UninstallOutcome {
    pub app_id: String,
    pub removed_version: String,
    /// False means cleanup is still pending and will be retried by recovery.
    pub package_files_removed: bool,
}
