use super::*;

fn container(revision: u64, payload: &[u8]) -> Vec<u8> {
    encode_container(NonZeroU64::new(revision).unwrap(), payload).unwrap()
}

#[test]
fn round_trips_preferences_and_advances_revision() {
    let (first, bytes) = encode_replacement(None, Locale::JaJp, ThemeMode::Dark).unwrap();
    assert_eq!(first.get(), 1);
    assert_eq!(&bytes[..16], b"NAGI-SETTINGS\0\0\x01");
    let decoded = decode(&bytes).unwrap();
    assert_eq!(decoded.revision, first);
    assert_eq!(decoded.preferences.locale, Locale::JaJp);
    assert_eq!(decoded.preferences.theme, ThemeMode::Dark);
    assert!(!decoded.invalid_locale);
    assert!(!decoded.invalid_theme);
    let payload: Value = serde_json::from_slice(decoded.payload).unwrap();
    assert_eq!(
        payload,
        serde_json::json!({"schema": 1, "locale": "ja-JP", "theme": "dark"})
    );

    let (next, bytes) = encode_replacement(Some(&bytes), Locale::EnUs, ThemeMode::Light).unwrap();
    assert_eq!(next.get(), 2);
    assert_eq!(decode(&bytes).unwrap().preferences.theme, ThemeMode::Light);
}

#[test]
fn preserves_unknown_fields_on_replacement() {
    let bytes = container(
        9,
        br#"{"schema":1,"locale":"en-US","theme":"light","future":{"list":[1,null,true]}}"#,
    );
    let (revision, bytes) =
        encode_replacement(Some(&bytes), Locale::JaJp, ThemeMode::Dark).unwrap();
    assert_eq!(revision.get(), 10);
    let decoded = decode(&bytes).unwrap();
    assert_eq!(
        decoded.preferences.unknown["future"],
        serde_json::json!({"list": [1, null, true]})
    );
    assert_eq!(decoded.preferences.locale, Locale::JaJp);
    assert_eq!(decoded.preferences.theme, ThemeMode::Dark);
}

#[test]
fn crc_mismatch_is_corrupt() {
    // The standard CRC32C check value distinguishes it from ordinary CRC32.
    assert_eq!(crc32c(b"123456789"), 0xe306_9283);
    let (_, mut bytes) = encode_replacement(None, Locale::EnUs, ThemeMode::Light).unwrap();
    bytes[HEADER_BYTES] ^= 1;
    assert_eq!(decode(&bytes).unwrap_err(), DecodeError::Corrupt);
}

#[test]
fn newer_schema_cannot_be_replaced() {
    let bytes = container(1, br#"{"schema":2,"locale":"en-US","theme":"light"}"#);
    let expected = DecodeError::UnsupportedSchema(2);
    assert_eq!(decode(&bytes).unwrap_err(), expected);
    assert_eq!(
        encode_replacement(Some(&bytes), Locale::JaJp, ThemeMode::Dark).unwrap_err(),
        expected
    );
}

#[test]
fn invalid_locale_and_theme_fall_back_independently() {
    let bytes = container(1, br#"{"schema":1,"locale":"fr-FR","theme":"dark"}"#);
    let decoded = decode(&bytes).unwrap();
    assert_eq!(decoded.preferences.locale, Locale::EnUs);
    assert_eq!(decoded.preferences.theme, ThemeMode::Dark);
    assert!(decoded.invalid_locale);
    assert!(!decoded.invalid_theme);

    let bytes = container(1, br#"{"schema":1,"locale":"ja-JP","theme":42}"#);
    let decoded = decode(&bytes).unwrap();
    assert_eq!(decoded.preferences.locale, Locale::JaJp);
    assert_eq!(decoded.preferences.theme, ThemeMode::Light);
    assert!(!decoded.invalid_locale);
    assert!(decoded.invalid_theme);
}

#[test]
fn validates_container_lengths() {
    let (_, mut bytes) = encode_replacement(None, Locale::EnUs, ThemeMode::Light).unwrap();
    bytes.push(0);
    assert_eq!(decode(&bytes).unwrap_err(), DecodeError::Corrupt);
    bytes[24..28].copy_from_slice(&(MAX_PAYLOAD_BYTES as u32 + 1).to_le_bytes());
    assert_eq!(decode(&bytes).unwrap_err(), DecodeError::PayloadTooLarge);
    assert_eq!(
        encode_container(NonZeroU64::MIN, &[0; MAX_PAYLOAD_BYTES + 1]).unwrap_err(),
        DecodeError::PayloadTooLarge
    );
}

#[test]
fn rejects_zero_and_does_not_wrap_maximum_revision() {
    let mut bytes = container(
        u64::MAX,
        br#"{"schema":1,"locale":"en-US","theme":"light"}"#,
    );
    assert_eq!(
        encode_replacement(Some(&bytes), Locale::JaJp, ThemeMode::Dark).unwrap_err(),
        DecodeError::RevisionExhausted
    );
    bytes[16..24].fill(0);
    assert_eq!(decode(&bytes).unwrap_err(), DecodeError::Corrupt);
}

#[test]
fn rejects_unknown_profile_settings_without_replacing_the_snapshot() {
    for payload in [
        br#"{"schema":1,"locale":"en-US","theme":"light","notifications_enabled":"false"}"#
            .as_slice(),
        br#"{"schema":1,"locale":"en-US","theme":"light","model_preference":"other"}"#,
        br#"{"schema":1,"locale":"en-US","theme":"light","model_preference":null}"#,
    ] {
        let bytes = container(1, payload);
        assert!(decode(&bytes).is_err());
        assert!(encode_replacement(Some(&bytes), Locale::JaJp, ThemeMode::Dark).is_err());
    }
}

#[test]
fn preserves_optional_profile_settings_during_legacy_updates() {
    let old = container(2, br#"{"schema":1,"locale":"en-US","theme":"light"}"#);
    let decoded = decode(&old).unwrap().preferences;
    assert_eq!(decoded.notifications_enabled, None);
    assert_eq!(decoded.model_preference, None);

    for (token, expected) in [
        ("automatic", ModelPreference::Automatic),
        ("standard", ModelPreference::Standard),
        ("lite", ModelPreference::Lite),
    ] {
        let payload = serde_json::json!({
            "schema": 1,
            "locale": "en-US",
            "theme": "light",
            "notifications_enabled": false,
            "model_preference": token,
            "future": {"keep": true}
        });
        let current = container(3, &serde_json::to_vec(&payload).unwrap());
        let (revision, replacement) =
            encode_replacement(Some(&current), Locale::JaJp, ThemeMode::Dark).unwrap();
        let decoded = decode(&replacement).unwrap();
        assert_eq!(revision.get(), 4);
        assert_eq!(decoded.preferences.notifications_enabled, Some(false));
        assert_eq!(decoded.preferences.model_preference, Some(expected));
        assert_eq!(decoded.preferences.unknown["future"], payload["future"]);
    }
}

#[test]
fn updates_each_profile_choice_independently() {
    let (_, enabled) = encode_update(
        None,
        Locale::JaJp,
        ThemeMode::Dark,
        Some(ProfileChoiceUpdate::Notifications(true)),
    )
    .unwrap();
    let initial = decode(&enabled).unwrap().preferences;
    assert_eq!(initial.notifications_enabled, Some(true));
    assert_eq!(initial.model_preference, None);

    let (_, updated) = encode_update(
        Some(&enabled),
        Locale::JaJp,
        ThemeMode::Dark,
        Some(ProfileChoiceUpdate::Model(ModelPreference::Lite)),
    )
    .unwrap();
    let decoded = decode(&updated).unwrap().preferences;
    assert_eq!(decoded.notifications_enabled, Some(true));
    assert_eq!(decoded.model_preference, Some(ModelPreference::Lite));
    assert_eq!(decoded.locale, Locale::JaJp);
    assert_eq!(decoded.theme, ThemeMode::Dark);
}

#[test]
fn profile_choice_updates_keep_raw_legacy_fields() {
    let snapshots = [
        serde_json::json!({"schema": 1, "theme": {"old": 2}, "future": true}),
        serde_json::json!({"schema": 1, "locale": "unsupported", "future": [1, null]}),
    ];
    let updates = [
        (
            ProfileChoiceUpdate::Notifications(true),
            "notifications_enabled",
            Value::from(true),
        ),
        (
            ProfileChoiceUpdate::Model(ModelPreference::Lite),
            "model_preference",
            Value::from("lite"),
        ),
    ];
    for original in snapshots {
        let bytes = container(42, &serde_json::to_vec(&original).unwrap());
        for (update, key, value) in &updates {
            let (revision, successor) =
                encode_update(Some(&bytes), Locale::JaJp, ThemeMode::Dark, Some(*update)).unwrap();
            let mut expected = original.clone();
            expected[key] = value.clone();
            let actual: Value =
                serde_json::from_slice(decode(&successor).unwrap().payload).unwrap();
            assert_eq!(actual, expected);
            assert_eq!(revision.get(), 43);
        }
    }
}

#[test]
fn notification_focus_defaults_off_and_preserves_other_choices() {
    let old = container(
        7,
        br#"{"schema":1,"locale":"ja-JP","theme":"dark","notifications_enabled":true,"model_preference":"lite","future":[1]}"#,
    );
    assert!(!decode(&old).unwrap().preferences.notification_focus);

    let (next_revision, focused) = encode_update(
        Some(&old),
        Locale::EnUs,
        ThemeMode::Light,
        Some(ProfileChoiceUpdate::NotificationFocus(true)),
    )
    .unwrap();
    assert_eq!(next_revision.get(), 8);
    let saved = decode(&focused).unwrap().preferences;
    assert!(saved.notification_focus);
    assert_eq!(saved.notifications_enabled, Some(true));
    assert_eq!(saved.model_preference, Some(ModelPreference::Lite));
    assert_eq!(saved.unknown["future"], serde_json::json!([1]));
    assert_eq!((saved.locale, saved.theme), (Locale::JaJp, ThemeMode::Dark));

    let (_, later) = encode_replacement(Some(&focused), Locale::EnUs, ThemeMode::Light).unwrap();
    assert!(decode(&later).unwrap().preferences.notification_focus);

    let (_, unfocused) = encode_update(
        Some(&later),
        Locale::EnUs,
        ThemeMode::Light,
        Some(ProfileChoiceUpdate::NotificationFocus(false)),
    )
    .unwrap();
    assert!(!decode(&unfocused).unwrap().preferences.notification_focus);

    let malformed = container(1, br#"{"schema":1,"notification_focus":"false"}"#);
    assert!(matches!(
        decode(&malformed),
        Err(DecodeError::InvalidNotificationFocus)
    ));
}
