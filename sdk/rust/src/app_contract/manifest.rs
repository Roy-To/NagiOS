use super::{
    AppError, AppIdentity, AppStateVersion, CapabilityRequest, ContractVersion, DisplayName,
    IntentDeclaration, ManifestDiagnostic, APP_MANIFEST_SCHEMA_VERSION, EN_US, JA_JP,
    SDK_CONTRACT_VERSION,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntrypointKind {
    Native,
    Portable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AppEntrypoint<'a> {
    pub kind: EntrypointKind,
    /// Package-relative artifact locator. This is never application identity.
    pub target: &'a str,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResourceReference<'a> {
    pub id: &'a str,
    pub uri: &'a str,
    pub media_type: Option<&'a str>,
}

/// Future service declaration metadata. It describes a capability for a later
/// host to interpret; it does not start a background process in this SDK.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BackgroundServiceDeclaration<'a> {
    pub id: &'a str,
    pub entrypoint: &'a str,
    pub activation: &'a str,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StateCompatibility {
    pub current: AppStateVersion,
    pub minimum_readable: AppStateVersion,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AppManifestContract<'a> {
    pub schema_version: u16,
    pub sdk_contract_version: ContractVersion,
    pub identity: AppIdentity<'a>,
    pub display_name: DisplayName<'a>,
    pub supported_locales: &'a [&'a str],
    pub icon: Option<&'a str>,
    pub entrypoint: AppEntrypoint<'a>,
    pub resources: &'a [ResourceReference<'a>],
    pub intents: &'a [IntentDeclaration<'a>],
    pub requested_capabilities: &'a [CapabilityRequest<'a>],
    pub background_services: &'a [BackgroundServiceDeclaration<'a>],
    pub state: StateCompatibility,
}

impl AppManifestContract<'_> {
    pub fn validate(&self) -> Result<(), AppError> {
        self.validate_detailed().map_err(AppError::from)
    }

    /// Validate the same rules as `validate`, preserving the first failing
    /// field and, for collections, its zero-based index.
    pub fn validate_detailed(&self) -> Result<(), ManifestDiagnostic> {
        use ManifestDiagnostic::*;

        if self.schema_version != APP_MANIFEST_SCHEMA_VERSION {
            return Err(UnsupportedSchema);
        }
        self.identity.validate_detailed()?;
        // A mistyped tag can also make a required locale appear to be missing.
        // Report its index without moving other locale checks ahead of SDK compatibility.
        let invalid_tag = self
            .supported_locales
            .iter()
            .position(|locale| !valid_locale_tag(locale))
            .map(InvalidLocale);
        if !self.supported_locales.contains(&EN_US) {
            return Err(invalid_tag.unwrap_or(MissingFallbackLocale));
        }
        if self.display_name.en_us.trim().is_empty() {
            return Err(BlankEnglishName);
        }
        if let Some(name) = self.display_name.ja_jp {
            if name.trim().is_empty() {
                return Err(BlankJapaneseName);
            }
            if !self.supported_locales.contains(&JA_JP) {
                return Err(invalid_tag.unwrap_or(MissingJapaneseLocale));
            }
        }
        if self.icon.is_some_and(|uri| !valid_resource_uri(uri)) {
            return Err(InvalidIcon);
        }
        if !valid_package_relative_target(self.entrypoint.target) {
            return Err(InvalidTarget);
        }
        if self.state.current.0 == 0 {
            return Err(InvalidCurrentVersion);
        }
        if self.state.minimum_readable.0 == 0 {
            return Err(InvalidMinimumVersion);
        }
        if self.state.minimum_readable > self.state.current {
            return Err(UnreadableCurrentVersion);
        }
        if !self
            .sdk_contract_version
            .is_compatible_with(SDK_CONTRACT_VERSION)
        {
            return Err(IncompatibleSdk(self.sdk_contract_version));
        }
        if let Some(error) = invalid_tag {
            return Err(error);
        }
        for (index, locale) in self.supported_locales.iter().enumerate() {
            if self.supported_locales[..index].contains(locale) {
                return Err(DuplicateLocale(index));
            }
            if *locale == JA_JP && self.display_name.ja_jp.is_none() {
                return Err(MissingJapaneseName);
            }
        }
        for (index, intent) in self.intents.iter().enumerate() {
            if self.intents[..index]
                .iter()
                .any(|previous| previous.id == intent.id)
            {
                return Err(DuplicateIntent(index));
            }
            if intent.version == 0 {
                return Err(InvalidIntentVersion(index));
            }
            if !valid_symbol(intent.id) {
                return Err(InvalidIntentId(index));
            }
            if !valid_payload_type(intent.payload_type) {
                return Err(InvalidPayloadType(index));
            }
            if intent.route_id.is_some_and(|route| !valid_route_id(route)) {
                return Err(InvalidRouteId(index));
            }
        }
        for (index, request) in self.requested_capabilities.iter().enumerate() {
            if self.requested_capabilities[..index]
                .iter()
                .any(|previous| previous.id == request.id)
            {
                return Err(DuplicateCapability(index));
            }
            if !super::capability::valid_capability_id(request.id) {
                return Err(InvalidCapabilityId(index));
            }
            if request.purpose_key.is_some_and(|key| !valid_symbol(key)) {
                return Err(InvalidPurposeKey(index));
            }
        }
        for (index, resource) in self.resources.iter().enumerate() {
            if self.resources[..index]
                .iter()
                .any(|previous| previous.id == resource.id)
            {
                return Err(DuplicateResource(index));
            }
            if !valid_symbol(resource.id) {
                return Err(InvalidResourceId(index));
            }
            if !valid_resource_uri(resource.uri) {
                return Err(InvalidResourceUri(index));
            }
            if resource
                .media_type
                .is_some_and(|media_type| !valid_media_type(media_type))
            {
                return Err(InvalidMediaType(index));
            }
        }
        for (index, service) in self.background_services.iter().enumerate() {
            if !valid_symbol(service.id) {
                return Err(InvalidServiceId(index));
            }
            if self.background_services[..index]
                .iter()
                .any(|previous| previous.id == service.id)
            {
                return Err(DuplicateService(index));
            }
            if !valid_package_relative_target(service.entrypoint) {
                return Err(InvalidServiceEntrypoint(index));
            }
            if !matches!(
                service.activation,
                "deferred" | "on-demand" | "system-event"
            ) {
                return Err(InvalidActivation(index));
            }
        }
        Ok(())
    }
}

pub fn valid_locale_tag(value: &str) -> bool {
    let mut parts = value.split('-');
    let Some(language) = parts.next() else {
        return false;
    };
    if !(2..=3).contains(&language.len()) || !language.bytes().all(|b| b.is_ascii_lowercase()) {
        return false;
    }
    parts.all(|part| {
        (2..=8).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_alphanumeric())
    })
}

fn valid_package_relative_target(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('/')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'/'))
        && value
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

fn valid_resource_uri(value: &str) -> bool {
    value
        .strip_prefix("appres://")
        .is_some_and(valid_package_relative_target)
}

pub(super) fn valid_symbol(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'-' | b'_')
        })
}

/// Media types use the single canonical grammar owned by `nagi-model`
/// (ADR-0013), shared with the clipboard foundation.
fn valid_media_type(value: &str) -> bool {
    nagi_model::validate_media_type(value).is_ok()
}

pub(super) fn valid_route_id(value: &str) -> bool {
    valid_symbol(value) && !value.contains("..")
}

pub(super) fn valid_payload_type(value: &str) -> bool {
    if value.len() > 128 {
        return false;
    }
    let Some((name, version)) = value.split_once('@') else {
        return false;
    };
    valid_symbol(name) && !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::{
        valid_locale_tag, AppEntrypoint, AppManifestContract, BackgroundServiceDeclaration,
        EntrypointKind, StateCompatibility,
    };
    use crate::app_contract::{
        AppIdentity, AppOrigin, AppStateVersion, CapabilityRequest, ContractVersion, DisplayName,
        ErrorCode, IntentDeclaration, ManifestDiagnostic, EN_US, JA_JP, SDK_CONTRACT_VERSION,
    };

    fn manifest<'a>(locales: &'a [&'a str]) -> AppManifestContract<'a> {
        AppManifestContract {
            schema_version: 1,
            sdk_contract_version: SDK_CONTRACT_VERSION,
            identity: AppIdentity::new(
                "com.nagi.sdk-fixture.notes",
                "1.0.0",
                AppOrigin::FirstParty,
                Some("com.nagi"),
            )
            .unwrap(),
            display_name: DisplayName {
                en_us: "Notes Fixture",
                ja_jp: locales.contains(&JA_JP).then_some("メモfixture"),
            },
            supported_locales: locales,
            icon: Some("appres://icons/notes.svg"),
            entrypoint: AppEntrypoint {
                kind: EntrypointKind::Native,
                target: "bin/notes.napp",
            },
            resources: &[],
            intents: &[IntentDeclaration {
                id: "notes.open-note",
                version: 1,
                payload_type: "nagi.note-reference@1",
                route_id: Some("open-note"),
            }],
            requested_capabilities: &[CapabilityRequest {
                id: "storage.read",
                purpose_key: Some("notes.read_purpose"),
            }],
            background_services: &[BackgroundServiceDeclaration {
                id: "notes.indexer",
                entrypoint: "bin/indexer.napp",
                activation: "deferred",
            }],
            state: StateCompatibility {
                current: AppStateVersion(2),
                minimum_readable: AppStateVersion(1),
            },
        }
    }

    #[test]
    fn manifest_contract_validates_locales_capabilities_and_future_services() {
        assert_eq!(manifest(&[EN_US, JA_JP]).validate(), Ok(()));
        assert!(valid_locale_tag("fr-CA"));
        assert!(!valid_locale_tag("EN-us"));
    }

    #[test]
    fn manifest_route_validation_matches_deep_link_grammar() {
        use crate::app_contract::DeepLink;

        let mut candidate = manifest(&[EN_US]);
        assert!(DeepLink::parse("nagi://com.nagi.sdk-fixture.notes/open-note").is_ok());
        assert_eq!(candidate.validate_detailed(), Ok(()));

        let intents = [IntentDeclaration {
            route_id: Some("notes..open"),
            ..candidate.intents[0]
        }];
        candidate.intents = &intents;
        assert_eq!(
            DeepLink::parse("nagi://com.nagi.sdk-fixture.notes/notes..open")
                .unwrap_err()
                .code,
            ErrorCode::InvalidRoute
        );
        assert_eq!(
            candidate.validate_detailed(),
            Err(ManifestDiagnostic::InvalidRouteId(0))
        );
    }

    #[test]
    fn manifest_rejects_final_line_feed_in_route_and_payload_symbols() {
        let mut candidate = manifest(&[EN_US]);
        let original_intent = candidate.intents[0];
        let route_with_line_feed = [IntentDeclaration {
            route_id: Some("open-note\n"),
            ..original_intent
        }];
        candidate.intents = &route_with_line_feed;
        assert_eq!(
            candidate.validate_detailed(),
            Err(ManifestDiagnostic::InvalidRouteId(0))
        );

        let payload_with_line_feed = [IntentDeclaration {
            payload_type: "nagi.note-reference@1\n",
            ..original_intent
        }];
        candidate.intents = &payload_with_line_feed;
        assert_eq!(
            candidate.validate_detailed(),
            Err(ManifestDiagnostic::InvalidPayloadType(0))
        );
    }

    #[test]
    fn manifest_intent_and_ipc_share_the_payload_type_size_limit() {
        use crate::app_contract::{
            validate_intent, CorrelationId, Intent, IpcEnvelope, MessageKind, OrderingMetadata,
            IPC_PROTOCOL_VERSION,
        };
        use crate::AppId;

        let mut token = [b'x'; 129];
        token[126..].copy_from_slice(b"@10");
        let mut frame = [0; 256];
        for size in [128, 129] {
            let payload_type = core::str::from_utf8(&token[..size]).unwrap();
            let mut candidate = manifest(&[EN_US]);
            let declarations = [IntentDeclaration {
                payload_type,
                route_id: None,
                ..candidate.intents[0]
            }];
            candidate.intents = &declarations;
            let intent = Intent {
                id: declarations[0].id,
                version: declarations[0].version,
                source_app: AppId(1),
                target_app: None,
                correlation_id: CorrelationId([0; 16]),
                payload_type,
                payload: &[],
                deep_link: None,
            };
            let envelope = IpcEnvelope {
                protocol_version: IPC_PROTOCOL_VERSION,
                source: intent.source_app,
                destination: None,
                kind: MessageKind::Event,
                correlation_id: intent.correlation_id,
                request_id: None,
                ordering: OrderingMetadata {
                    timestamp_micros: None,
                    sequence: None,
                },
                payload_type,
                payload: &[],
            };

            let manifest_result = candidate.validate_detailed();
            let intent_result =
                validate_intent(&intent, "com.nagi.sdk-fixture.notes", &declarations);
            let ipc_result = envelope.encode(&mut frame);
            if size == 128 {
                assert_eq!(manifest_result, Ok(()));
                assert_eq!(intent_result, Ok(()));
                let bytes = ipc_result.unwrap();
                assert_eq!(IpcEnvelope::decode(&frame[..bytes]).unwrap(), envelope);
            } else {
                assert_eq!(
                    manifest_result,
                    Err(ManifestDiagnostic::InvalidPayloadType(0))
                );
                assert_eq!(intent_result.unwrap_err().code, ErrorCode::InvalidManifest);
                assert_eq!(ipc_result.unwrap_err().code, ErrorCode::InvalidIpcMessage);
            }
        }
    }

    #[test]
    fn japanese_display_name_and_supported_locale_must_agree() {
        let mut english_only = manifest(&[EN_US]);
        assert_eq!(english_only.validate(), Ok(()));
        english_only.display_name.ja_jp = Some("Notes in Japanese");
        assert_eq!(
            english_only.validate().unwrap_err().code,
            ErrorCode::InvalidManifest
        );

        let mut bilingual = manifest(&[JA_JP, EN_US]);
        assert_eq!(bilingual.validate(), Ok(()));
        bilingual.display_name.ja_jp = None;
        assert_eq!(
            bilingual.validate().unwrap_err().code,
            ErrorCode::InvalidManifest
        );
    }

    #[test]
    fn manifest_contract_rejects_non_canonical_capability_ids() {
        for id in [
            "files",
            "1files.read",
            "files.read_only",
            "files..read",
            "files.-read",
            "Files.read",
        ] {
            let mut invalid = manifest(&[EN_US]);
            let requests = [CapabilityRequest {
                id,
                purpose_key: None,
            }];
            invalid.requested_capabilities = &requests;
            assert_eq!(
                invalid.validate().unwrap_err().code,
                ErrorCode::InvalidManifest,
                "accepted non-canonical capability ID {id:?}"
            );
        }
    }

    #[test]
    fn manifest_contract_rejects_unsafe_entrypoints_and_bad_state_versions() {
        let mut invalid = manifest(&[EN_US]);
        invalid.entrypoint.target = "../outside";
        assert_eq!(
            invalid.validate().unwrap_err().code,
            ErrorCode::InvalidManifest
        );
        let mut invalid = manifest(&[EN_US]);
        invalid.state.minimum_readable = AppStateVersion(3);
        assert_eq!(
            invalid.validate().unwrap_err().code,
            ErrorCode::InvalidManifest
        );
    }

    #[test]
    fn detailed_errors_preserve_the_original_wire_codes_and_precedence() {
        let mut invalid = manifest(&[EN_US]);
        invalid.sdk_contract_version.minor += 1;
        invalid.schema_version += 1;
        assert_eq!(
            invalid.validate_detailed(),
            Err(ManifestDiagnostic::UnsupportedSchema)
        );
        let code = invalid.validate().unwrap_err().code;
        assert_eq!(code as u16, 1);
        assert_eq!(code.identifier(), "APP_INVALID_MANIFEST");

        invalid.schema_version -= 1;
        assert_eq!(
            invalid.validate_detailed(),
            Err(ManifestDiagnostic::IncompatibleSdk(
                invalid.sdk_contract_version
            ))
        );
        let code = invalid.validate().unwrap_err().code;
        assert_eq!(code as u16, 2);
        assert_eq!(code.identifier(), "APP_INCOMPATIBLE_CONTRACT_VERSION");
    }

    #[test]
    fn manifest_contract_rejects_incompatible_sdk_major_version() {
        let mut invalid = manifest(&[EN_US]);
        invalid.sdk_contract_version = ContractVersion { major: 2, minor: 0 };
        assert_eq!(
            invalid.validate().unwrap_err().code,
            ErrorCode::IncompatibleContractVersion
        );
    }

    #[test]
    fn resource_and_entrypoint_targets_reject_whitespace_controls_and_unicode() {
        let invalid_uris = [
            "appres://icons/a b.svg",
            "appres://icons/a\u{0000}b.svg",
            "appres://icons/日本語.svg",
            "appres://icons//notes.svg",
        ];
        for uri in invalid_uris {
            let mut invalid = manifest(&[EN_US]);
            let resources = [super::ResourceReference {
                id: "notes.icon",
                uri,
                media_type: Some("image/svg+xml"),
            }];
            invalid.resources = &resources;
            assert_eq!(
                invalid.validate().unwrap_err().code,
                ErrorCode::InvalidManifest,
                "accepted URI {uri:?}"
            );
        }

        for target in ["bin/a b.napp", "bin/a\u{0000}b.napp", "bin/日本語.napp"] {
            let mut invalid = manifest(&[EN_US]);
            invalid.entrypoint.target = target;
            assert_eq!(
                invalid.validate().unwrap_err().code,
                ErrorCode::InvalidManifest,
                "accepted target {target:?}"
            );
        }
    }

    #[test]
    fn resource_media_types_use_the_canonical_grammar() {
        let check = |media_type: &'static str| {
            let mut candidate = manifest(&[EN_US]);
            let resources = [super::ResourceReference {
                id: "notes.icon",
                uri: "appres://icons/notes.svg",
                media_type: Some(media_type),
            }];
            candidate.resources = &resources;
            candidate.validate()
        };
        for valid in [
            "image/svg+xml",
            "image/png",
            "application/vnd.nagi.note-block",
        ] {
            assert_eq!(check(valid), Ok(()), "rejected {valid:?}");
        }
        for invalid in [
            "Image/SVG+xml",
            "image/svg+xml; charset=utf-8",
            "image/*",
            ".image/png",
            "image",
        ] {
            assert_eq!(
                check(invalid).unwrap_err().code,
                ErrorCode::InvalidManifest,
                "accepted non-canonical media type {invalid:?}"
            );
        }
    }

    #[test]
    fn background_service_ids_are_unique_independent_of_metadata() {
        let mut candidate = manifest(&[EN_US]);
        let indexer = candidate.background_services[0];
        let refresh = BackgroundServiceDeclaration {
            id: "notes.refresh",
            entrypoint: "bin/refresh.napp",
            activation: "on-demand",
        };
        let distinct_services = [indexer, refresh];
        candidate.background_services = &distinct_services;
        assert_eq!(candidate.validate(), Ok(()));

        let duplicate_services = [
            indexer,
            BackgroundServiceDeclaration {
                id: indexer.id,
                ..refresh
            },
        ];
        candidate.background_services = &duplicate_services;
        assert_eq!(
            candidate.validate().unwrap_err().code,
            ErrorCode::InvalidManifest
        );
    }

    #[test]
    fn semantic_validation_rejects_duplicate_declaration_ids() {
        let mut invalid = manifest(&[EN_US]);
        let intents = [
            IntentDeclaration {
                id: "notes.open-note",
                version: 1,
                payload_type: "nagi.note-reference@1",
                route_id: Some("open-note"),
            },
            IntentDeclaration {
                id: "notes.open-note",
                version: 2,
                payload_type: "nagi.note-reference@2",
                route_id: Some("open-note-v2"),
            },
        ];
        invalid.intents = &intents;
        assert_eq!(
            invalid.validate().unwrap_err().code,
            ErrorCode::InvalidManifest
        );

        let resources = [
            super::ResourceReference {
                id: "notes.icon",
                uri: "appres://icons/notes.svg",
                media_type: Some("image/svg+xml"),
            },
            super::ResourceReference {
                id: "notes.icon",
                uri: "appres://icons/notes-alt.svg",
                media_type: Some("image/svg+xml"),
            },
        ];
        invalid.intents = &[];
        invalid.resources = &resources;
        assert_eq!(
            invalid.validate().unwrap_err().code,
            ErrorCode::InvalidManifest
        );
    }
}
