use nagi_automation_core::*;
use std::cell::Cell;

struct Boundary {
    calls: Cell<usize>,
    failure: Option<BoundaryError>,
    effect: Effects,
    restricted: bool,
}
impl ActionBoundary<String, Vec<u64>> for Boundary {
    fn inspect(&self, action: &String, scope: &Vec<u64>) -> Result<ActionInfo, BoundaryError> {
        self.calls.set(self.calls.get() + 1);
        if let Some(reason) = self.failure {
            return Err(reason);
        }
        if action != "notes.create" {
            return Err(BoundaryError::UnknownAction);
        }
        if scope != &[7] {
            return Err(BoundaryError::Denied);
        }
        Ok(ActionInfo {
            action_id: action.clone(),
            effects: self.effect,
            permissions: vec!["notes.write".into()],
            resources: vec![7],
            scope_restricted: self.restricted,
        })
    }
}
fn boundary() -> Boundary {
    Boundary {
        calls: Cell::new(0),
        failure: None,
        effect: Effects::Local,
        restricted: true,
    }
}
fn draft() -> Draft<String, Vec<u64>> {
    Draft {
        enabled: true,
        trigger: Trigger::Manual,
        conditions: vec![],
        actions: vec!["notes.create".into()],
        scope: vec![7],
        error_policy: ErrorPolicy {
            failure: FailurePolicy::Stop,
            retries: 0,
            notify_user: true,
        },
    }
}
fn assert_invalid_shape(d: &Draft<String, Vec<u64>>, expected: ValidationError) {
    let b = boundary();
    assert_eq!(preview(d, &b).unwrap_err(), expected, "{d:?}");
    assert_eq!(request_run_once(d, &b), Err(expected), "{d:?}");
    assert_eq!(b.calls.get(), 0, "{expected:?}");
}
#[test]
fn unknown_action_is_rejected() {
    let mut d = draft();
    d.actions[0] = "unknown".into();
    assert_eq!(
        preview(&d, &boundary()).unwrap_err(),
        ValidationError::Action {
            index: 0,
            reason: BoundaryError::UnknownAction
        }
    );
}
#[test]
fn mid_run_failure_at_inspection_admits_no_prefix_and_stops_before_the_tail() {
    for failure in [FailurePolicy::Stop, FailurePolicy::ContinueSafeSteps] {
        let mut d = draft();
        d.actions = vec![
            "notes.create".into(),
            "unknown".into(),
            "notes.create".into(),
        ];
        d.error_policy.failure = failure;
        d.error_policy.retries = MAX_RETRIES;
        let expected = ValidationError::Action {
            index: 1,
            reason: BoundaryError::UnknownAction,
        };
        // Run-time error policy cannot make an invalid draft partially admissible.
        let b = boundary();
        assert_eq!(preview(&d, &b).unwrap_err(), expected);
        assert_eq!(b.calls.get(), 2);
        let b = boundary();
        assert_eq!(request_run_once(&d, &b), Err(expected));
        assert_eq!(b.calls.get(), 2);
    }
}
#[test]
fn oversized_workflow_and_retry_are_rejected_before_adapter_calls() {
    let mut d = draft();
    d.actions = vec!["notes.create".into(); MAX_ACTIONS + 1];
    assert_invalid_shape(&d, ValidationError::ActionCount);
    d.actions.truncate(1);
    d.error_policy.retries = MAX_RETRIES + 1;
    assert_invalid_shape(&d, ValidationError::RetryLimit);
}
#[test]
fn denied_scope_is_not_previewed_as_authorized() {
    let mut d = draft();
    d.scope.clear();
    assert_eq!(
        preview(&d, &boundary()).unwrap_err(),
        ValidationError::Action {
            index: 0,
            reason: BoundaryError::Denied
        }
    );
}
#[test]
fn pending_confirmation_does_not_skip_scope_checks_for_later_actions() {
    struct Documents;
    impl ActionBoundary<String, Vec<u64>> for Documents {
        fn inspect(&self, action: &String, scope: &Vec<u64>) -> Result<ActionInfo, BoundaryError> {
            let (effects, resource) = match action.as_str() {
                "document.export" => (Effects::External, 7),
                "document.remove" => (Effects::Destructive, 8),
                _ => return Err(BoundaryError::UnknownAction),
            };
            Ok(ActionInfo {
                action_id: action.clone(),
                effects,
                permissions: vec![action.clone()],
                resources: vec![resource],
                scope_restricted: scope.contains(&resource),
            })
        }
    }

    let mut d = draft();
    for (first, second) in [
        (("document.export", 7), ("document.remove", 8)),
        (("document.remove", 8), ("document.export", 7)),
    ] {
        d.actions = vec![first.0.into(), second.0.into()];
        // The first step already needs confirmation. The second still needs its own scope.
        d.scope = vec![first.1];
        let error = ValidationError::ScopeRestrictionRequired { index: 1 };
        assert_eq!(preview(&d, &Documents).unwrap_err(), error);
        assert_eq!(request_run_once(&d, &Documents), Err(error));

        d.scope.push(second.1);
        let report = preview(&d, &Documents).unwrap();
        assert!(report.confirmation_required);
        assert_eq!(report.actions.len(), 2);
        assert_eq!(
            request_run_once(&d, &Documents),
            Ok(Admission::PendingConfirmation)
        );
    }
}
#[test]
fn disabled_request_short_circuits_and_preview_is_read_only() {
    let b = boundary();
    let mut d = draft();
    d.enabled = false;
    assert_eq!(request_run_once(&d, &b).unwrap(), Admission::Disabled);
    assert_eq!(b.calls.get(), 0);
    let p = preview(&d, &b).unwrap();
    assert_eq!(p.draft, &d);
    assert_eq!(p.actions[0].permissions, ["notes.write"]);
    assert_eq!(p.actions[0].resources, [7]);
    assert_eq!(b.calls.get(), 1);
    // The only injected API is inspect; no execution hook exists.
}
#[test]
fn run_once_reinspects_the_same_draft_after_a_successful_preview() {
    let d = draft();
    let mut b = boundary();
    let report = preview(&d, &b).unwrap();
    assert!(!report.confirmation_required);
    assert_eq!(b.calls.get(), 1);

    for reason in [BoundaryError::Denied, BoundaryError::Unavailable] {
        b.failure = Some(reason);
        let before = b.calls.get();
        assert_eq!(
            request_run_once(report.draft, &b),
            Err(ValidationError::Action { index: 0, reason })
        );
        assert_eq!(b.calls.get(), before + 1);
    }

    // Recovery can expose different effects even when the draft did not change.
    b.failure = None;
    b.effect = Effects::External;
    assert_eq!(
        request_run_once(report.draft, &b),
        Ok(Admission::PendingConfirmation)
    );
    assert_eq!(b.calls.get(), 4);
    assert_eq!(report.actions[0].effects, Effects::Local);
}
#[test]
fn risky_effects_never_become_ready_and_require_restricted_scope() {
    for effect in [
        Effects::External,
        Effects::Destructive,
        Effects::ExternalAndDestructive,
    ] {
        let mut b = boundary();
        b.effect = effect;
        assert!(preview(&draft(), &b).unwrap().confirmation_required);
        assert_eq!(
            request_run_once(&draft(), &b).unwrap(),
            Admission::PendingConfirmation
        );
        b.restricted = false;
        assert_eq!(
            preview(&draft(), &b).unwrap_err(),
            ValidationError::ScopeRestrictionRequired { index: 0 }
        );
    }
}
#[test]
fn repeated_action_ids_preserve_each_opaque_payload_and_scope_check() {
    // Adapter-owned inputs need no Clone, Debug, or equality implementation.
    struct Export<'a> {
        object: u64,
        format: &'a str,
    }
    struct Scope<'a>(&'a [u64]);
    struct Registry;
    impl ActionBoundary<Export<'_>, Scope<'_>> for Registry {
        fn inspect(
            &self,
            action: &Export<'_>,
            scope: &Scope<'_>,
        ) -> Result<ActionInfo, BoundaryError> {
            if action.format != "text" {
                return Err(BoundaryError::InvalidInput);
            }
            if !scope.0.contains(&action.object) {
                return Err(BoundaryError::Denied);
            }
            Ok(ActionInfo {
                action_id: "document.export".into(),
                effects: Effects::External,
                permissions: vec!["document.read".into()],
                resources: vec![action.object],
                scope_restricted: true,
            })
        }
    }

    let allowed = [7, 9];
    let format = String::from("text");
    let export = |object| Export {
        object,
        format: &format,
    };
    let mut d = Draft {
        enabled: true,
        trigger: Trigger::Manual,
        conditions: vec![],
        actions: vec![export(9), export(7)],
        scope: Scope(&allowed),
        error_policy: draft().error_policy,
    };
    let report = preview(&d, &Registry).unwrap();
    assert!(std::ptr::eq(report.draft, &d));
    assert!(report.confirmation_required);
    assert_eq!(report.actions.len(), 2);
    for (action, object) in report.actions.iter().zip([9, 7]) {
        assert_eq!(action.action_id, "document.export");
        assert_eq!(action.resources, [object]);
    }
    assert_eq!(
        request_run_once(&d, &Registry),
        Ok(Admission::PendingConfirmation)
    );

    // A valid first invocation never authorizes another payload with the same ID.
    for (second, reason) in [
        (
            Export {
                format: "",
                ..export(7)
            },
            BoundaryError::InvalidInput,
        ),
        (export(11), BoundaryError::Denied),
    ] {
        d.actions[1] = second;
        let error = ValidationError::Action { index: 1, reason };
        assert_eq!(preview(&d, &Registry).err(), Some(error));
        assert_eq!(request_run_once(&d, &Registry), Err(error));
    }
}

#[test]
fn multi_action_preview_preserves_order_and_complete_draft() {
    let mut d = draft();
    d.actions.push("notes.create".into());
    d.trigger = Trigger::Scheduled { unix_seconds: 42 };
    d.conditions.push(Condition {
        key: "workspace".into(),
        value: "work".into(),
    });
    d.error_policy = ErrorPolicy {
        failure: FailurePolicy::ContinueSafeSteps,
        retries: MAX_RETRIES,
        notify_user: false,
    };
    let b = boundary();
    let p = preview(&d, &b).unwrap();
    assert_eq!(p.actions.len(), 2);
    assert_eq!(
        p.actions
            .iter()
            .map(|a| a.action_id.as_str())
            .collect::<Vec<_>>(),
        ["notes.create", "notes.create"]
    );
    assert_eq!(p.draft, &d);
    assert!(!p.confirmation_required);
    assert_eq!(b.calls.get(), 2);
    assert_eq!(
        request_run_once(&d, &b).unwrap(),
        Admission::ReadyForPlatformValidation
    );
    d.enabled = false;
    assert_eq!(request_run_once(&d, &b).unwrap(), Admission::Disabled);
    d.enabled = true;
    assert_eq!(
        request_run_once(&d, &b).unwrap(),
        Admission::ReadyForPlatformValidation
    );
}
#[test]
fn mixed_effects_preserve_action_metadata_and_require_confirmation_at_any_position() {
    struct Catalog([ActionInfo; 3]);
    impl ActionBoundary<String, Vec<u64>> for Catalog {
        fn inspect(&self, action: &String, scope: &Vec<u64>) -> Result<ActionInfo, BoundaryError> {
            let info = self
                .0
                .iter()
                .find(|item| item.action_id == *action)
                .ok_or(BoundaryError::UnknownAction)?;
            if !info.resources.iter().all(|id| scope.contains(id)) {
                return Err(BoundaryError::Denied);
            }
            Ok(info.clone())
        }
    }

    let action = |name: &str, effects, permission: &str, resource| ActionInfo {
        action_id: name.into(),
        effects,
        permissions: vec![permission.into()],
        resources: vec![resource],
        scope_restricted: true,
    };
    let mut d = draft();
    d.scope = vec![7, 8, 9];
    for effect in [
        Effects::External,
        Effects::Destructive,
        Effects::ExternalAndDestructive,
    ] {
        let mut catalog = Catalog([
            action("document.read", Effects::Local, "document.read", 7),
            action("document.transfer", effect, "transfer.write", 8),
            action("document.index", Effects::Local, "index.write", 9),
        ]);
        for order in [[1, 2, 0], [0, 1, 2], [2, 0, 1]] {
            let expected = order.map(|i| catalog.0[i].clone());
            d.actions = expected.iter().map(|info| info.action_id.clone()).collect();
            let report = preview(&d, &catalog).unwrap();
            assert_eq!(report.actions, expected);
            assert!(report.confirmation_required);
            assert_eq!(
                request_run_once(&d, &catalog),
                Ok(Admission::PendingConfirmation)
            );

            catalog.0[1].scope_restricted = false;
            let index = order.iter().position(|&id| id == 1).unwrap();
            let error = ValidationError::ScopeRestrictionRequired { index };
            assert_eq!(preview(&d, &catalog).unwrap_err(), error);
            assert_eq!(request_run_once(&d, &catalog), Err(error));
            catalog.0[1].scope_restricted = true;
        }
    }
}

#[test]
fn malformed_trigger_and_conditions_fail_before_action_inspection() {
    let mut d = draft();
    for trigger in [
        Trigger::Interval { seconds: 0 },
        Trigger::PlatformEvent { event: "".into() },
        Trigger::PlatformEvent {
            event: "e".repeat(MAX_IDENTIFIER_BYTES + 1),
        },
        Trigger::DeviceState {
            device: "bad device".into(),
            state: "online".into(),
        },
        Trigger::DeviceState {
            device: "device".into(),
            state: "bad\nstate".into(),
        },
    ] {
        d.trigger = trigger;
        assert_invalid_shape(&d, ValidationError::InvalidTrigger);
    }
    d.trigger = Trigger::Manual;
    for (key, value) in [
        ("".to_string(), "valid".to_string()),
        ("workspace".into(), " ".into()),
        ("workspace".into(), "bad\0value".into()),
        (
            "workspace".into(),
            "x".repeat(MAX_CONDITION_VALUE_BYTES + 1),
        ),
    ] {
        d.conditions = vec![Condition { key, value }];
        assert_invalid_shape(&d, ValidationError::InvalidCondition { index: 0 });
    }
    d.conditions = vec![
        Condition {
            key: "workspace".into(),
            value: "work".into()
        };
        MAX_CONDITIONS + 1
    ];
    assert_invalid_shape(&d, ValidationError::ConditionCount);
    d.conditions.clear();
    d.actions.clear();
    assert_invalid_shape(&d, ValidationError::ActionCount);
}
#[test]
fn condition_limits_use_utf8_bytes_and_reject_invalid_tails_before_inspection() {
    let mut d = draft();
    d.conditions = (0..MAX_CONDITIONS)
        .map(|i| Condition {
            key: format!("field-{i}"),
            value: "value".into(),
        })
        .collect();
    let last = MAX_CONDITIONS - 1;
    let value = "🌊".repeat(MAX_CONDITION_VALUE_BYTES / "🌊".len());
    assert_eq!(value.len(), MAX_CONDITION_VALUE_BYTES);
    d.conditions[last].value = value.clone();
    d.conditions[last].key = "k".repeat(MAX_IDENTIFIER_BYTES);
    let b = boundary();
    assert!(preview(&d, &b).is_ok());
    assert_eq!(
        request_run_once(&d, &b),
        Ok(Admission::ReadyForPlatformValidation)
    );
    assert_eq!(b.calls.get(), 2);

    let b = boundary();
    let invalid = ValidationError::InvalidCondition { index: last };
    for bad in [
        format!("{value}a"),
        "\u{3000}".into(),
        "ok\u{0085}end".into(),
    ] {
        d.conditions[last].value = bad;
        assert_eq!(preview(&d, &b).unwrap_err(), invalid);
        assert_eq!(request_run_once(&d, &b), Err(invalid));
    }
    d.conditions[last].value = value;
    d.conditions[last].key.push('x');
    assert_eq!(preview(&d, &b).unwrap_err(), invalid);
    assert_eq!(request_run_once(&d, &b), Err(invalid));
    d.conditions[last].key.pop();
    d.conditions.push(Condition {
        key: "extra".into(),
        value: "value".into(),
    });
    assert_eq!(
        request_run_once(&d, &b),
        Err(ValidationError::ConditionCount)
    );
    assert_eq!(b.calls.get(), 0);
}

#[test]
fn each_structured_trigger_is_described_without_scheduling() {
    for trigger in [
        Trigger::Manual,
        Trigger::Scheduled { unix_seconds: 42 },
        Trigger::Interval { seconds: 60 },
        Trigger::PlatformEvent {
            event: "files.changed".into(),
        },
        Trigger::ResourceChange { resource: 7 },
        Trigger::DeviceState {
            device: "pc".into(),
            state: "online".into(),
        },
    ] {
        let mut d = draft();
        d.trigger = trigger.clone();
        assert_eq!(preview(&d, &boundary()).unwrap().draft.trigger, trigger);
    }
}
struct MetadataBoundary(ActionInfo);
impl ActionBoundary<String, Vec<u64>> for MetadataBoundary {
    fn inspect(&self, action: &String, scope: &Vec<u64>) -> Result<ActionInfo, BoundaryError> {
        if action == "injected" {
            Ok(self.0.clone())
        } else {
            boundary().inspect(action, scope)
        }
    }
}
#[test]
fn malformed_or_oversized_injected_metadata_is_rejected() {
    let mut d = draft();
    d.actions[0] = "injected".into();
    let valid = boundary()
        .inspect(&"notes.create".into(), &vec![7])
        .unwrap();
    // Start each case from the same valid descriptor and change only one field.
    let cases: [fn(&mut ActionInfo); 6] = [
        |info| info.action_id.clear(),
        |info| info.action_id.push(' '),
        |info| info.action_id = "x".repeat(MAX_IDENTIFIER_BYTES + 1),
        |info| info.permissions = vec!["notes.write".into(); MAX_PERMISSIONS + 1],
        |info| info.permissions = vec!["forged\npermission".into()],
        |info| info.resources = vec![7; MAX_RESOURCES + 1],
    ];
    for invalidate in cases {
        let mut info = valid.clone();
        invalidate(&mut info);
        assert_eq!(
            preview(&d, &MetadataBoundary(info)).unwrap_err(),
            ValidationError::InvalidMetadata { index: 0 }
        );
    }
    let mut info = valid;
    info.permissions = vec!["notes.write".into(); MAX_PERMISSIONS];
    info.resources = vec![7; MAX_RESOURCES];
    assert!(preview(&d, &MetadataBoundary(info)).is_ok());
}

#[test]
fn last_permission_is_validated_before_confirmation_or_a_later_action() {
    let mut d = draft();
    d.actions.push("injected".into());
    let mut info = ActionInfo {
        action_id: "x".repeat(MAX_IDENTIFIER_BYTES),
        effects: Effects::External,
        permissions: vec!["notes.write".into(); MAX_PERMISSIONS],
        resources: vec![7; MAX_RESOURCES],
        scope_restricted: true,
    };
    let last = MAX_PERMISSIONS - 1;
    info.permissions[last] = "p".repeat(MAX_IDENTIFIER_BYTES);
    let mut b = MetadataBoundary(info);
    let report = preview(&d, &b).unwrap();
    assert_eq!(report.actions[1], b.0);
    assert!(report.confirmation_required);
    assert_eq!(request_run_once(&d, &b), Ok(Admission::PendingConfirmation));

    // Each error must identify the injected action, even with a valid prefix.
    d.actions.push("unknown".into());
    b.0.scope_restricted = false;
    let scope = ValidationError::ScopeRestrictionRequired { index: 1 };
    assert_eq!(request_run_once(&d, &b), Err(scope));
    for invalid in [
        String::new(),
        "notes write".into(),
        "p".repeat(MAX_IDENTIFIER_BYTES + 1),
    ] {
        b.0.permissions[last] = invalid;
        let error = ValidationError::InvalidMetadata { index: 1 };
        assert_eq!(preview(&d, &b).unwrap_err(), error);
        assert_eq!(request_run_once(&d, &b), Err(error));
    }
}
#[test]
fn later_unknown_action_cannot_produce_partial_preview() {
    let mut d = draft();
    d.actions.push("unknown".into());
    assert_eq!(
        preview(&d, &boundary()).unwrap_err(),
        ValidationError::Action {
            index: 1,
            reason: BoundaryError::UnknownAction
        }
    );
}
#[test]
fn maximum_workflow_is_accepted_and_disabled_malformed_drafts_are_inert() {
    let b = boundary();
    let mut d = draft();
    d.actions = vec!["notes.create".into(); MAX_ACTIONS];
    assert_eq!(preview(&d, &b).unwrap().actions.len(), MAX_ACTIONS);
    d.enabled = false;
    d.actions.push("unknown".into());
    assert_eq!(request_run_once(&d, &b).unwrap(), Admission::Disabled);
    assert_eq!(b.calls.get(), MAX_ACTIONS);
}
#[test]
fn success_requires_exactly_one_successful_final_outcome_per_expected_step() {
    let approval_run_ref = ApprovalRunRef::new("approval/exhaustive").unwrap();
    let choices = [
        StepOutcome::Succeeded,
        StepOutcome::Failed,
        StepOutcome::Skipped,
        StepOutcome::Pending,
    ];
    // Reuse the same identities for every combination. Only the outcomes
    // and the lengths of the expected and reported prefixes vary.
    let steps: Vec<_> = (0..5)
        .map(|i| StepId::new(format!("step-{i}")).unwrap())
        .collect();
    let mut results: Vec<_> = steps
        .iter()
        .map(|step| StepResult {
            approval_run_ref: approval_run_ref.clone(),
            step_id: step.clone(),
            outcome: StepOutcome::Pending,
        })
        .collect();
    for len in 0..=results.len() {
        let reported = &mut results[..len];
        for mut pattern in 0..choices.len().pow(len as u32) {
            for result in reported.iter_mut() {
                result.outcome = choices[pattern % choices.len()];
                pattern /= choices.len();
            }
            let all_succeeded = reported.iter().all(|r| r.outcome == StepOutcome::Succeeded);
            for expected in 0..steps.len() {
                let summary = summarize_run(&approval_run_ref, &steps[..expected], reported);
                if len > expected {
                    assert_eq!(
                        summary,
                        Err(SummaryError::UnregisteredStep { index: expected }),
                        "expected={expected} outcomes={reported:?}"
                    );
                    continue;
                }
                assert_eq!(
                    summary.unwrap() == RunStatus::Success,
                    expected > 0 && len == expected && all_succeeded,
                    "expected={expected} outcomes={reported:?}"
                );
            }
        }
    }
    let too_many_steps: Vec<_> = (0..=MAX_ACTIONS)
        .map(|index| StepId::new(format!("step-{index}")).unwrap())
        .collect();
    assert_eq!(
        summarize_run(&approval_run_ref, &too_many_steps, &[]),
        Err(SummaryError::TooManyExpectedSteps)
    );
}
