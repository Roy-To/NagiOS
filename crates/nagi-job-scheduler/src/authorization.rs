use serde::{de, Deserialize, Deserializer, Serialize};
use std::fmt;

use crate::model::{HandlerRef, JobId, JobPriority};

/// An identity asserted by a trusted IPC/session adapter.
///
/// Constructing this value is not itself proof of authority. Runtime callers
/// must only create it from an authenticated transport context.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct CallerRef {
    principal: PrincipalRef,
    profile: Option<OwnerProfileRef>,
}

impl CallerRef {
    pub fn from_authenticated_adapter(
        principal: PrincipalRef,
        profile: Option<OwnerProfileRef>,
    ) -> Self {
        Self { principal, profile }
    }

    pub fn principal(&self) -> &PrincipalRef {
        &self.principal
    }

    pub fn profile(&self) -> Option<&OwnerProfileRef> {
        self.profile.as_ref()
    }
}

/// Stable owner metadata. It is not an authorization token.
#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobOwner {
    principal: PrincipalRef,
    profile: Option<OwnerProfileRef>,
}

impl JobOwner {
    pub fn principal(&self) -> &PrincipalRef {
        &self.principal
    }

    pub fn profile(&self) -> Option<&OwnerProfileRef> {
        self.profile.as_ref()
    }

    pub fn from_authenticated_adapter(
        principal: PrincipalRef,
        profile: Option<OwnerProfileRef>,
    ) -> Self {
        Self { principal, profile }
    }
}

/// Opaque principal identity mapped by the integration adapter to the
/// capability-permissions contract.
#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize)]
#[serde(transparent)]
pub struct PrincipalRef(String);

impl PrincipalRef {
    pub fn new(value: impl Into<String>) -> Result<Self, AuthorizationError> {
        let value = value.into();
        validate_reference(&value, "principal")?;
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for PrincipalRef {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = BoundedReference::deserialize(deserializer)?
            .into_string()
            .ok_or_else(|| de::Error::custom(AuthorizationError::invalid_reference()))?;
        Self::new(value).map_err(de::Error::custom)
    }
}

/// Optional user/profile namespace. It never grants access by itself.
#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize)]
#[serde(transparent)]
pub struct OwnerProfileRef(String);

impl OwnerProfileRef {
    pub fn new(value: impl Into<String>) -> Result<Self, AuthorizationError> {
        let value = value.into();
        validate_reference(&value, "profile")?;
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for OwnerProfileRef {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = BoundedReference::deserialize(deserializer)?
            .into_string()
            .ok_or_else(|| de::Error::custom(AuthorizationError::invalid_reference()))?;
        Self::new(value).map_err(de::Error::custom)
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum JobAction {
    Enqueue,
    List,
    Inspect,
    Cancel,
    Pause,
    Resume,
    Recover,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AuthorizationError {
    code: AuthorizationErrorCode,
}

impl AuthorizationError {
    pub const fn denied() -> Self {
        Self {
            code: AuthorizationErrorCode::Denied,
        }
    }

    pub const fn unavailable() -> Self {
        Self {
            code: AuthorizationErrorCode::Unavailable,
        }
    }

    const fn invalid_reference() -> Self {
        Self {
            code: AuthorizationErrorCode::InvalidReference,
        }
    }

    pub const fn code(&self) -> AuthorizationErrorCode {
        self.code
    }
}

impl fmt::Display for AuthorizationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self.code {
            AuthorizationErrorCode::Denied => "job authorization denied",
            AuthorizationErrorCode::Unavailable => "job authorization adapter unavailable",
            AuthorizationErrorCode::InvalidReference => {
                "principal or profile reference is malformed"
            }
        })
    }
}

impl std::error::Error for AuthorizationError {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthorizationErrorCode {
    Denied,
    Unavailable,
    InvalidReference,
}

/// Adapter boundary for fresh, operation-specific authorization.
///
/// Implementations must resolve `CallerRef` from authenticated transport
/// state, authorize every user operation, and re-check handler authority on
/// every start/retry/recovery. Persisted owners are metadata only. The test
/// crate supplies fakes; this crate intentionally has no permissive default.
pub trait JobAuthorization: Send + Sync {
    fn owner_for(&self, caller: &CallerRef) -> Result<JobOwner, AuthorizationError>;

    fn authorize_user(
        &self,
        caller: &CallerRef,
        owner: &JobOwner,
        action: JobAction,
        job_id: Option<&JobId>,
    ) -> Result<(), AuthorizationError>;

    fn authorize_priority(
        &self,
        caller: &CallerRef,
        owner: &JobOwner,
        handler: &HandlerRef,
        priority: JobPriority,
    ) -> Result<(), AuthorizationError>;

    fn authorize_handler(
        &self,
        owner: &JobOwner,
        handler: &HandlerRef,
    ) -> Result<(), AuthorizationError>;
}

fn validate_reference(value: &str, _label: &'static str) -> Result<(), AuthorizationError> {
    if value.is_empty()
        || value.len() > 128
        || !value.as_bytes()[0].is_ascii_alphanumeric()
        || value.as_bytes().iter().any(|byte| {
            !(byte.is_ascii_alphanumeric() || matches!(*byte, b'.' | b'_' | b':' | b'-'))
        })
    {
        return Err(AuthorizationError::invalid_reference());
    }
    Ok(())
}

pub(crate) enum BoundedReference {
    Valid(String),
    TooLong,
}

impl BoundedReference {
    pub(crate) fn into_string(self) -> Option<String> {
        match self {
            Self::Valid(value) => Some(value),
            Self::TooLong => None,
        }
    }
}

impl<'de> Deserialize<'de> for BoundedReference {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct ReferenceVisitor;

        impl<'de> de::Visitor<'de> for ReferenceVisitor {
            type Value = BoundedReference;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a principal or profile reference")
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                if value.len() > 128 {
                    Ok(BoundedReference::TooLong)
                } else {
                    Ok(BoundedReference::Valid(value.to_owned()))
                }
            }

            fn visit_borrowed_str<E>(self, value: &'de str) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                self.visit_str(value)
            }

            fn visit_string<E>(self, value: String) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                if value.len() > 128 {
                    Ok(BoundedReference::TooLong)
                } else {
                    Ok(BoundedReference::Valid(value))
                }
            }
        }

        deserializer.deserialize_str(ReferenceVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::{OwnerProfileRef, PrincipalRef};

    #[test]
    fn reference_deserialization_reuses_constructor_validation() {
        let valid = format!("a{}", "b".repeat(127));
        let encoded = serde_json::to_string(&valid).expect("encode valid reference");

        let principal: PrincipalRef =
            serde_json::from_str(&encoded).expect("128-byte principal is valid");
        let profile: OwnerProfileRef =
            serde_json::from_str(&encoded).expect("128-byte profile is valid");
        assert_eq!(principal.as_str(), valid);
        assert_eq!(profile.as_str(), valid);
        assert_eq!(serde_json::to_string(&principal).unwrap(), encoded);
        assert_eq!(serde_json::to_string(&profile).unwrap(), encoded);

        for invalid in [
            String::new(),
            " leading-space".into(),
            "é".into(),
            "a".repeat(129),
        ] {
            let encoded = serde_json::to_string(&invalid).expect("encode invalid reference");
            assert!(
                serde_json::from_str::<PrincipalRef>(&encoded).is_err(),
                "principal should reject {invalid:?}"
            );
            assert!(
                serde_json::from_str::<OwnerProfileRef>(&encoded).is_err(),
                "profile should reject {invalid:?}"
            );
        }
    }
}
