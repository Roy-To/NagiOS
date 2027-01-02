use nagi_job_scheduler::{
    decode_job_record, ConstraintError, JobConstraints, JobDiagnosticEvent, JobId,
    JobRecordCodecError, JobTrigger, ProgressCode, RetryPolicy,
};
use serde_json::{json, Value};

fn base_record() -> Value {
    json!({
        "schema_version": 1,
        "revision": 0,
        "id": "job-1",
        "owner": {"principal": "user.alice", "profile": null},
        "handler": {"provider": "test.provider", "name": "echo", "version": 1},
        "trigger": {"schema_version": 1, "kind": {"kind": "manual"}},
        "priority": "normal",
        "constraints": {
            "deadline": null,
            "timeout": null,
            "max_runtime": null,
            "resource_class": "background",
            "network_policy": "any",
            "required_conditions": []
        },
        "state": {"kind": "queued"},
        "retry_policy": {
            "max_attempts": 1,
            "initial_delay": 0,
            "max_delay": 0,
            "multiplier_milli": 1000,
            "retryable": [],
            "exhausted_action": "failed"
        },
        "dependencies": [],
        "dependency_failure_policy": "block",
        "idempotency_key": null,
        "request_ref": null,
        "correlation_ref": null,
        "checkpoint_ref": null,
        "progress": null,
        "attempt_count": 0,
        "enqueue_sequence": 0,
        "created_at": 1,
        "updated_at": 1,
        "started_at": null,
        "finished_at": null,
        "retry_at": null,
        "cancellation_requested_at": null,
        "stop_reason": null
    })
}

#[test]
fn standalone_deserializers_run_constructor_validation() {
    assert!(serde_json::from_value::<JobTrigger>(json!({
        "schema_version": 1,
        "kind": {"kind": "manual"}
    }))
    .is_ok());
    assert!(serde_json::from_value::<JobTrigger>(json!({
        "schema_version": 2,
        "kind": {"kind": "manual"}
    }))
    .is_err());
    assert!(serde_json::from_value::<JobTrigger>(json!({
        "schema_version": 1,
        "kind": {"kind": "lifecycle", "event": "event-1", "event_version": 0}
    }))
    .is_err());

    let constraints = json!({
        "deadline": null,
        "timeout": 1,
        "max_runtime": 1,
        "resource_class": "background",
        "network_policy": "any",
        "required_conditions": []
    });
    assert!(serde_json::from_value::<JobConstraints>(constraints.clone()).is_ok());
    let mut zero_timeout = constraints.clone();
    zero_timeout["timeout"] = json!(0);
    assert!(serde_json::from_value::<JobConstraints>(zero_timeout).is_err());
    let mut zero_runtime = constraints;
    zero_runtime["max_runtime"] = json!(0);
    assert!(serde_json::from_value::<JobConstraints>(zero_runtime).is_err());

    let retry = json!({
        "max_attempts": 2,
        "initial_delay": 1,
        "max_delay": 10,
        "multiplier_milli": 1000,
        "retryable": ["transient"],
        "exhausted_action": "failed"
    });
    assert!(serde_json::from_value::<RetryPolicy>(retry.clone()).is_ok());
    for (field, invalid) in [
        ("max_attempts", json!(0)),
        ("max_attempts", json!(17)),
        ("initial_delay", json!(11)),
        ("multiplier_milli", json!(8001)),
        ("retryable", json!(["permanent"])),
    ] {
        let mut value = retry.clone();
        value[field] = invalid;
        assert!(
            serde_json::from_value::<RetryPolicy>(value).is_err(),
            "{field}"
        );
    }
}

#[test]
fn diagnostic_event_deserialization_rejects_unsupported_schema() {
    let valid = json!({
        "schema_version": 1,
        "timestamp": 1,
        "code": "started",
        "job_id": null,
        "handler": null,
        "attempt": null,
        "correlation": null,
        "reason": null,
        "progress": null
    });
    assert!(serde_json::from_value::<JobDiagnosticEvent>(valid.clone()).is_ok());
    let mut unsupported = valid;
    unsupported["schema_version"] = json!(2);
    assert!(serde_json::from_value::<JobDiagnosticEvent>(unsupported).is_err());
}

#[test]
fn public_record_decoder_preserves_typed_semantic_errors() {
    let mut unsupported_trigger = base_record();
    unsupported_trigger["trigger"]["schema_version"] = json!(2);
    assert_eq!(
        decode_job_record(&serde_json::to_vec(&unsupported_trigger).unwrap()),
        Err(JobRecordCodecError::InvalidRecord(
            ConstraintError::UnsupportedTriggerVersion
        ))
    );

    let mut zero_timeout = base_record();
    zero_timeout["constraints"]["timeout"] = json!(0);
    assert_eq!(
        decode_job_record(&serde_json::to_vec(&zero_timeout).unwrap()),
        Err(JobRecordCodecError::InvalidRecord(
            ConstraintError::ZeroRuntimeBound
        ))
    );

    let mut invalid_retry = base_record();
    invalid_retry["retry_policy"]["max_attempts"] = json!(0);
    assert_eq!(
        decode_job_record(&serde_json::to_vec(&invalid_retry).unwrap()),
        Err(JobRecordCodecError::InvalidRecord(
            ConstraintError::InvalidAttemptBound
        ))
    );
}

#[test]
fn owner_reference_decode_is_bounded_and_retains_owner_error_classification() {
    let mut at_limit = base_record();
    at_limit["owner"]["principal"] = json!("a".repeat(128));
    at_limit["owner"]["profile"] = json!("p".repeat(128));
    assert!(decode_job_record(&serde_json::to_vec(&at_limit).unwrap()).is_ok());

    for field in ["principal", "profile"] {
        let mut over_limit = base_record();
        over_limit["owner"][field] = json!("a".repeat(129));
        assert_eq!(
            decode_job_record(&serde_json::to_vec(&over_limit).unwrap()),
            Err(JobRecordCodecError::InvalidRecord(
                ConstraintError::InvalidOwner
            )),
            "owner {field} must retain InvalidOwner classification"
        );
    }
}

#[test]
fn oversized_escaped_record_is_rejected_before_json_deserialization() {
    let valid = serde_json::to_vec(&base_record()).unwrap();
    let needle = b"\"user.alice\"";
    let start = valid
        .windows(needle.len())
        .position(|window| window == needle)
        .expect("base owner principal");
    let replacement = format!("\"{}\"", "\\u0061".repeat(1_400_000));
    let mut oversized = Vec::with_capacity(valid.len() + replacement.len());
    oversized.extend_from_slice(&valid[..start]);
    oversized.extend_from_slice(replacement.as_bytes());
    oversized.extend_from_slice(&valid[start + needle.len()..]);
    assert!(oversized.len() > 8 * 1024 * 1024);

    assert_eq!(
        decode_job_record(&oversized),
        Err(JobRecordCodecError::Malformed)
    );
}

#[test]
fn persisted_record_dependency_limit_is_enforced() {
    let mut value = base_record();
    value["dependencies"] = (0..64)
        .map(|index| json!({"prerequisite": format!("dep-{index}"), "require_success": true}))
        .collect::<Vec<_>>()
        .into();
    assert!(decode_job_record(&serde_json::to_vec(&value).unwrap()).is_ok());
    value["dependencies"]
        .as_array_mut()
        .expect("dependencies array")
        .push(json!({"prerequisite": "dep-64", "require_success": true}));
    assert_eq!(
        decode_job_record(&serde_json::to_vec(&value).unwrap()).unwrap_err(),
        JobRecordCodecError::InvalidRecord(ConstraintError::TooManyDependencies)
    );
}

#[test]
fn identifier_deserialization_keeps_exact_limits_and_rejects_plus_one() {
    let exact = format!("\"{}\"", "a".repeat(96));
    assert!(serde_json::from_str::<JobId>(&exact).is_ok());
    let over = format!("\"{}\"", "a".repeat(97));
    assert!(serde_json::from_str::<JobId>(&over).is_err());

    let exact_progress = format!("\"{}\"", "p".repeat(48));
    assert!(serde_json::from_str::<ProgressCode>(&exact_progress).is_ok());
    let over_progress = format!("\"{}\"", "p".repeat(49));
    assert!(serde_json::from_str::<ProgressCode>(&over_progress).is_err());
}
