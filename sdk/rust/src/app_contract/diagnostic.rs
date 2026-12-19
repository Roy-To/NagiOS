use core::fmt;

use super::{
    AppError, ContractVersion, ErrorCode, APP_MANIFEST_SCHEMA_VERSION, SDK_CONTRACT_VERSION,
};

/// First failing rule in an SDK manifest. Collection indices are zero-based.
/// Display is for developer diagnostics. Only the corresponding AppError code
/// crosses the wire.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ManifestDiagnostic {
    UnsupportedSchema,
    IncompatibleSdk(ContractVersion),
    InvalidId,
    AppIdMismatch,
    InvalidVersion,
    MissingPublisher,
    InvalidPublisher,
    MissingFallbackLocale,
    InvalidLocale(usize),
    DuplicateLocale(usize),
    BlankEnglishName,
    BlankJapaneseName,
    MissingJapaneseLocale,
    MissingJapaneseName,
    InvalidIcon,
    InvalidTarget,
    InvalidCurrentVersion,
    InvalidMinimumVersion,
    UnreadableCurrentVersion,
    DuplicateIntent(usize),
    InvalidIntentId(usize),
    InvalidIntentVersion(usize),
    InvalidPayloadType(usize),
    InvalidRouteId(usize),
    DuplicateCapability(usize),
    InvalidCapabilityId(usize),
    InvalidPurposeKey(usize),
    DuplicateResource(usize),
    InvalidResourceId(usize),
    InvalidResourceUri(usize),
    InvalidMediaType(usize),
    DuplicateService(usize),
    InvalidServiceId(usize),
    InvalidServiceEntrypoint(usize),
    InvalidActivation(usize),
}

impl From<ManifestDiagnostic> for AppError {
    fn from(diagnostic: ManifestDiagnostic) -> Self {
        Self::new(match diagnostic {
            ManifestDiagnostic::IncompatibleSdk(_) => ErrorCode::IncompatibleContractVersion,
            _ => ErrorCode::InvalidManifest,
        })
    }
}

impl core::error::Error for ManifestDiagnostic {}

impl fmt::Display for ManifestDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use ManifestDiagnostic::*;

        f.write_str("manifest.")?;
        match self {
            UnsupportedSchema => write!(f, "schemaVersion must be {APP_MANIFEST_SCHEMA_VERSION}"),
            IncompatibleSdk(version) => write!(
                f,
                "sdkContractVersion must be compatible with host {}.{} (requested {}.{})",
                SDK_CONTRACT_VERSION.major,
                SDK_CONTRACT_VERSION.minor,
                version.major,
                version.minor
            ),
            InvalidId => f.write_str("id must be a reverse-domain identifier"),
            AppIdMismatch => f.write_str("id must match the derived AppId"),
            InvalidVersion => f.write_str("version must be a semantic version"),
            MissingPublisher => f.write_str("publisherId is required for first-party apps"),
            InvalidPublisher => f.write_str("publisherId must be a reverse-domain identifier"),
            MissingFallbackLocale => f.write_str("supportedLocales must include en-US"),
            InvalidLocale(i) => write!(f, "supportedLocales[{i}] must be a valid locale tag"),
            DuplicateLocale(i) => write!(f, "supportedLocales[{i}] must be unique"),
            BlankEnglishName => f.write_str("displayName.en-US must not be blank"),
            BlankJapaneseName => f.write_str("displayName.ja-JP must not be blank"),
            MissingJapaneseLocale => {
                f.write_str("supportedLocales must include ja-JP when displayName.ja-JP is present")
            }
            MissingJapaneseName => {
                f.write_str("displayName.ja-JP is required when supportedLocales includes ja-JP")
            }
            InvalidIcon => f.write_str("icon must be an appres:// resource URI"),
            InvalidTarget => f.write_str("entrypoint.target must be a package-relative path"),
            InvalidCurrentVersion => {
                f.write_str("stateCompatibility.currentVersion must be at least 1")
            }
            InvalidMinimumVersion => {
                f.write_str("stateCompatibility.minimumReadableVersion must be at least 1")
            }
            UnreadableCurrentVersion => f.write_str(
                "stateCompatibility.minimumReadableVersion must not exceed currentVersion",
            ),
            DuplicateIntent(i) => write!(f, "intents[{i}].id must be unique"),
            InvalidIntentId(i) => write!(f, "intents[{i}].id must be a valid symbol"),
            InvalidIntentVersion(i) => write!(f, "intents[{i}].version must be at least 1"),
            InvalidPayloadType(i) => write!(
                f,
                "intents[{i}].payloadType must have the form symbol@version"
            ),
            InvalidRouteId(i) => write!(f, "intents[{i}].routeId must be a valid symbol"),
            DuplicateCapability(i) => write!(f, "requestedCapabilities[{i}].id must be unique"),
            InvalidCapabilityId(i) => write!(
                f,
                "requestedCapabilities[{i}].id must be a namespaced capability ID"
            ),
            InvalidPurposeKey(i) => write!(
                f,
                "requestedCapabilities[{i}].purposeKey must be a valid symbol"
            ),
            DuplicateResource(i) => write!(f, "resources[{i}].id must be unique"),
            InvalidResourceId(i) => write!(f, "resources[{i}].id must be a valid symbol"),
            InvalidResourceUri(i) => {
                write!(f, "resources[{i}].uri must be an appres:// resource URI")
            }
            InvalidMediaType(i) => {
                write!(f, "resources[{i}].mediaType must be a canonical media type")
            }
            DuplicateService(i) => write!(f, "backgroundServices[{i}].id must be unique"),
            InvalidServiceId(i) => write!(f, "backgroundServices[{i}].id must be a valid symbol"),
            InvalidServiceEntrypoint(i) => write!(
                f,
                "backgroundServices[{i}].entrypoint must be a package-relative path"
            ),
            InvalidActivation(i) => write!(
                f,
                "backgroundServices[{i}].activation must be deferred, on-demand or system-event"
            ),
        }
    }
}
