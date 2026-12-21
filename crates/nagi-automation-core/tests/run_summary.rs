use nagi_automation_core::*;

fn approval_run_ref(value: &str) -> ApprovalRunRef {
    ApprovalRunRef::new(value).unwrap()
}

fn step_id(value: &str) -> StepId {
    StepId::new(value).unwrap()
}

fn step_result(run_ref: &ApprovalRunRef, step_id: &StepId, outcome: StepOutcome) -> StepResult {
    StepResult {
        approval_run_ref: run_ref.clone(),
        step_id: step_id.clone(),
        outcome,
    }
}

#[test]
fn maximum_run_checks_the_last_results_before_aggregating_outcomes() {
    let run = approval_run_ref("approval/full");
    let steps: Vec<_> = (0..MAX_ACTIONS)
        .map(|i| step_id(&format!("step/{i}")))
        .collect();
    let mut results: Vec<_> = steps
        .iter()
        .map(|id| step_result(&run, id, StepOutcome::Succeeded))
        .collect();
    let last = MAX_ACTIONS - 1;
    let summarize = |results: &[StepResult]| summarize_run(&run, &steps, results);
    assert_eq!(summarize(&results[..last]), Ok(RunStatus::Pending));
    assert_eq!(summarize(&results), Ok(RunStatus::Success));

    // A recovery barrier at the front cannot hide a malformed tail.
    results[0].outcome = StepOutcome::RecoveryRequired;
    assert_eq!(summarize(&results), Ok(RunStatus::RecoveryRequired));
    results.swap(last - 1, last);
    assert_eq!(
        summarize(&results),
        Err(SummaryError::OutOfOrderStepResult { index: last - 1 })
    );
    results.swap(last - 1, last);
    results[last].step_id = steps[0].clone();
    assert_eq!(
        summarize(&results),
        Err(SummaryError::DuplicateStepResult { index: last })
    );
    results[last].step_id = step_id("unregistered");
    assert_eq!(
        summarize(&results),
        Err(SummaryError::UnregisteredStep { index: last })
    );
    results[last].approval_run_ref = approval_run_ref("approval/other");
    assert_eq!(
        summarize(&results),
        Err(SummaryError::WrongApprovalRunRef { index: last })
    );

    let mut duplicate = steps.clone();
    duplicate[last] = steps[0].clone();
    assert_eq!(
        summarize_run(&run, &duplicate, &results),
        Err(SummaryError::DuplicateExpectedStep { index: last })
    );
}

#[test]
fn run_summary_requires_this_approval_run_and_exact_unique_registered_step_order() {
    check_run_identity(
        ["approval/run-1", "approval/run-2"],
        ["step/1", "step/2", "unregistered"],
    );

    // Core IDs may exceed the scheduler limit. Even the case of the final byte matters.
    let prefix = "x".repeat(MAX_IDENTIFIER_BYTES - 1);
    let [run, other, first, second, unknown] =
        ["R", "r", "S", "s", "U"].map(|end| format!("{prefix}{end}"));
    check_run_identity([&run, &other], [&first, &second, &unknown]);
}

fn check_run_identity(runs: [&str; 2], steps: [&str; 3]) {
    let [run_ref, other_run_ref] = runs.map(approval_run_ref);
    let [first, second, unregistered] = steps.map(step_id);
    let expected = vec![first.clone(), second.clone()];
    let success = vec![
        step_result(&run_ref, &first, StepOutcome::Succeeded),
        step_result(&run_ref, &second, StepOutcome::Succeeded),
    ];

    assert_eq!(
        summarize_run(&run_ref, &expected, &success),
        Ok(RunStatus::Success)
    );
    assert_eq!(
        summarize_run(
            &run_ref,
            &expected,
            &[
                step_result(&run_ref, &first, StepOutcome::Succeeded),
                step_result(&run_ref, &first, StepOutcome::Succeeded),
            ]
        ),
        Err(SummaryError::DuplicateStepResult { index: 1 })
    );
    assert_eq!(
        summarize_run(
            &run_ref,
            &expected,
            &[
                step_result(&run_ref, &first, StepOutcome::Succeeded),
                step_result(&run_ref, &unregistered, StepOutcome::Succeeded),
            ]
        ),
        Err(SummaryError::UnregisteredStep { index: 1 })
    );
    assert_eq!(
        summarize_run(
            &run_ref,
            &expected,
            &[
                step_result(&run_ref, &second, StepOutcome::Succeeded),
                step_result(&run_ref, &first, StepOutcome::Succeeded),
            ]
        ),
        Err(SummaryError::OutOfOrderStepResult { index: 0 })
    );
    assert_eq!(
        summarize_run(
            &run_ref,
            &expected,
            &[step_result(&other_run_ref, &first, StepOutcome::Succeeded)]
        ),
        Err(SummaryError::WrongApprovalRunRef { index: 0 })
    );
    assert_eq!(
        summarize_run(
            &run_ref,
            &expected,
            &[step_result(&run_ref, &first, StepOutcome::Succeeded)]
        ),
        Ok(RunStatus::Pending)
    );
    assert_eq!(
        summarize_run(&run_ref, &[first.clone(), first], &[]),
        Err(SummaryError::DuplicateExpectedStep { index: 1 })
    );
}

#[test]
fn mid_run_failure_does_not_imply_rollback_of_completed_steps() {
    let run = approval_run_ref("approval/partial");
    let steps = ["edit", "publish", "archive", "notify"].map(step_id);
    let mut results = vec![
        step_result(&run, &steps[0], StepOutcome::Succeeded),
        step_result(&run, &steps[1], StepOutcome::Succeeded),
        step_result(&run, &steps[2], StepOutcome::Failed),
    ];
    // Missing, explicitly skipped and completed safe work are distinct reports.
    assert_eq!(
        summarize_run(&run, &steps, &results),
        Ok(RunStatus::Pending)
    );
    for tail in [StepOutcome::Skipped, StepOutcome::Succeeded] {
        results.push(step_result(&run, &steps[3], tail));
        assert_eq!(
            summarize_run(&run, &steps, &results),
            Ok(RunStatus::Partial)
        );
        results.pop();
    }

    // Recovery is a barrier even with a missing tail. A second result for an
    // earlier step cannot be used to retract its success or clear that barrier.
    results[2].outcome = StepOutcome::RecoveryRequired;
    assert_eq!(
        summarize_run(&run, &steps, &results),
        Ok(RunStatus::RecoveryRequired)
    );
    results.push(step_result(&run, &steps[0], StepOutcome::Cancelled));
    assert_eq!(
        summarize_run(&run, &steps, &results),
        Err(SummaryError::DuplicateStepResult { index: 3 })
    );
}

#[test]
fn structural_summary_errors_precede_recovery_required_outcomes() {
    let run_ref = approval_run_ref("approval/run-structural");
    let other_run_ref = approval_run_ref("approval/run-other");
    let first = step_id("step/1");
    let second = step_id("step/2");
    let expected = vec![first.clone(), second.clone()];
    let recovery_first = step_result(&run_ref, &first, StepOutcome::RecoveryRequired);

    assert_eq!(
        summarize_run(
            &run_ref,
            &expected,
            &[
                recovery_first.clone(),
                step_result(&other_run_ref, &second, StepOutcome::Succeeded),
            ]
        ),
        Err(SummaryError::WrongApprovalRunRef { index: 1 })
    );
    assert_eq!(
        summarize_run(
            &run_ref,
            &expected,
            &[
                recovery_first.clone(),
                step_result(&run_ref, &step_id("unregistered"), StepOutcome::Succeeded),
            ]
        ),
        Err(SummaryError::UnregisteredStep { index: 1 })
    );
    assert_eq!(
        summarize_run(
            &run_ref,
            &expected,
            &[
                recovery_first,
                step_result(&run_ref, &first, StepOutcome::Succeeded),
            ]
        ),
        Err(SummaryError::DuplicateStepResult { index: 1 })
    );
    assert_eq!(
        summarize_run(
            &run_ref,
            &expected,
            &[step_result(
                &run_ref,
                &second,
                StepOutcome::RecoveryRequired,
            )]
        ),
        Err(SummaryError::OutOfOrderStepResult { index: 0 })
    );
}

#[test]
fn repeated_failures_keep_their_cause_only_when_all_non_skipped_failures_agree() {
    use StepOutcome::{Cancelled, Pending, RecoveryRequired, Skipped, Succeeded, TimedOut};

    let run = approval_run_ref("approval/mixed");
    let steps = ["a", "b", "c", "d", "e"].map(step_id);
    for (cause, other, status) in [
        (Cancelled, TimedOut, RunStatus::Cancelled),
        (TimedOut, Cancelled, RunStatus::TimedOut),
    ] {
        // A repeated cause after the other failure must not erase the disagreement.
        for (mut outcomes, expected) in [
            ([cause, Skipped, cause, Skipped, cause], status),
            ([cause, Skipped, other, Skipped, cause], RunStatus::Failed),
            (
                [cause, Succeeded, other, Skipped, cause],
                RunStatus::Partial,
            ),
            (
                [cause, Succeeded, other, Pending, cause],
                RunStatus::Pending,
            ),
            (
                [cause, RecoveryRequired, other, Pending, cause],
                RunStatus::RecoveryRequired,
            ),
        ] {
            // Move the outcomes without changing the registered order of step IDs.
            for _ in 0..steps.len() {
                let results: Vec<_> = steps
                    .iter()
                    .zip(outcomes)
                    .map(|(step, outcome)| step_result(&run, step, outcome))
                    .collect();
                assert_eq!(
                    summarize_run(&run, &steps, &results),
                    Ok(expected),
                    "{outcomes:?}"
                );
                outcomes.rotate_left(1);
            }
        }
    }
}

#[test]
fn recovery_required_precedence_covers_every_pair_of_step_outcomes() {
    let run_ref = approval_run_ref("approval/run-3");
    let first = step_id("step/1");
    let second = step_id("step/2");
    let expected = vec![first.clone(), second.clone()];

    assert_eq!(summarize_run(&run_ref, &[], &[]), Ok(RunStatus::Skipped));
    assert_eq!(
        summarize_run(&run_ref, &expected, &[]),
        Ok(RunStatus::Pending)
    );
    assert_eq!(
        summarize_run(
            &run_ref,
            &expected,
            &[step_result(&run_ref, &first, StepOutcome::RecoveryRequired)]
        ),
        Ok(RunStatus::RecoveryRequired)
    );

    let outcomes = [
        StepOutcome::Succeeded,
        StepOutcome::Failed,
        StepOutcome::Skipped,
        StepOutcome::Pending,
        StepOutcome::Cancelled,
        StepOutcome::TimedOut,
        StepOutcome::RecoveryRequired,
    ];
    let expected_status = [
        [
            RunStatus::Success,
            RunStatus::Partial,
            RunStatus::Partial,
            RunStatus::Pending,
            RunStatus::Partial,
            RunStatus::Partial,
            RunStatus::RecoveryRequired,
        ],
        [
            RunStatus::Partial,
            RunStatus::Failed,
            RunStatus::Failed,
            RunStatus::Pending,
            RunStatus::Failed,
            RunStatus::Failed,
            RunStatus::RecoveryRequired,
        ],
        [
            RunStatus::Partial,
            RunStatus::Failed,
            RunStatus::Skipped,
            RunStatus::Pending,
            RunStatus::Cancelled,
            RunStatus::TimedOut,
            RunStatus::RecoveryRequired,
        ],
        [
            RunStatus::Pending,
            RunStatus::Pending,
            RunStatus::Pending,
            RunStatus::Pending,
            RunStatus::Pending,
            RunStatus::Pending,
            RunStatus::RecoveryRequired,
        ],
        [
            RunStatus::Partial,
            RunStatus::Failed,
            RunStatus::Cancelled,
            RunStatus::Pending,
            RunStatus::Cancelled,
            RunStatus::Failed,
            RunStatus::RecoveryRequired,
        ],
        [
            RunStatus::Partial,
            RunStatus::Failed,
            RunStatus::TimedOut,
            RunStatus::Pending,
            RunStatus::Failed,
            RunStatus::TimedOut,
            RunStatus::RecoveryRequired,
        ],
        [
            RunStatus::RecoveryRequired,
            RunStatus::RecoveryRequired,
            RunStatus::RecoveryRequired,
            RunStatus::RecoveryRequired,
            RunStatus::RecoveryRequired,
            RunStatus::RecoveryRequired,
            RunStatus::RecoveryRequired,
        ],
    ];

    let summarize_pair = |first_outcome, second_outcome| {
        summarize_run(
            &run_ref,
            &expected,
            &[
                step_result(&run_ref, &first, first_outcome),
                step_result(&run_ref, &second, second_outcome),
            ],
        )
    };
    for (first_index, first_outcome) in outcomes.iter().copied().enumerate() {
        for (second_index, second_outcome) in outcomes.iter().copied().enumerate() {
            assert_eq!(
                summarize_pair(first_outcome, second_outcome),
                Ok(expected_status[first_index][second_index]),
                "outcomes={first_outcome:?}+{second_outcome:?}"
            );
        }
    }

    // Preserve the explicit contract: skipped work is not a successful step.
    assert_eq!(
        summarize_pair(StepOutcome::Succeeded, StepOutcome::Skipped),
        Ok(RunStatus::Partial)
    );
}

#[test]
fn core_step_ids_keep_their_grammar_and_scheduler_ids_require_explicit_validation() {
    let slash_id = step_id("run/step:1");
    assert_eq!(slash_id.as_str(), "run/step:1");
    assert_eq!(
        SchedulerJobId::new(slash_id.as_str()),
        Err(IdentifierError::InvalidCharacter)
    );
    assert!(ApprovalRunRef::new("_approval/run").is_ok());
    assert_eq!(
        SchedulerJobId::new("_not-a-job"),
        Err(IdentifierError::InvalidStart)
    );

    let max_core_id = "a".repeat(MAX_IDENTIFIER_BYTES);
    assert!(StepId::new(max_core_id.clone()).is_ok());
    assert_eq!(
        SchedulerJobId::new(&max_core_id),
        Err(IdentifierError::TooLong)
    );
    assert_eq!(
        StepId::new("a".repeat(MAX_IDENTIFIER_BYTES + 1)),
        Err(IdentifierError::TooLong)
    );

    let max_job_id = "a".repeat(MAX_JOB_IDENTIFIER_BYTES);
    assert_eq!(
        SchedulerJobId::new(&max_job_id).unwrap().as_str(),
        max_job_id
    );
    assert_eq!(
        SchedulerJobId::new(&"a".repeat(MAX_JOB_IDENTIFIER_BYTES + 1)),
        Err(IdentifierError::TooLong)
    );
}

#[test]
fn identifier_grammar_distinguishes_core_and_scheduler_without_normalization() {
    use IdentifierError::{Empty, InvalidCharacter, InvalidStart, TooLong};
    for raw in ["7", "Az09._:-", "run-01.02:step_3"] {
        assert_eq!(ApprovalRunRef::new(raw).unwrap().as_str(), raw);
        assert_eq!(StepId::new(raw).unwrap().as_str(), raw);
        assert_eq!(SchedulerJobId::new(raw).unwrap().as_str(), raw);
    }
    for raw in [".run", "-run", ":run", "_run", "/run"] {
        assert_eq!(ApprovalRunRef::new(raw).unwrap().as_str(), raw);
        assert_eq!(StepId::new(raw).unwrap().as_str(), raw);
        assert_eq!(SchedulerJobId::new(raw), Err(InvalidStart), "{raw:?}");
    }
    for (raw, core_error, scheduler_error) in [
        ("", Empty, Empty),
        (" run", InvalidCharacter, InvalidStart),
        ("run ", InvalidCharacter, InvalidCharacter),
        ("run\n", InvalidCharacter, InvalidCharacter),
        ("凪", InvalidCharacter, InvalidStart),
        ("run凪", InvalidCharacter, InvalidCharacter),
    ] {
        assert_eq!(ApprovalRunRef::new(raw), Err(core_error), "{raw:?}");
        assert_eq!(StepId::new(raw), Err(core_error), "{raw:?}");
        assert_eq!(SchedulerJobId::new(raw), Err(scheduler_error), "{raw:?}");
    }
    // The byte budget is checked before the invalid final character.
    let oversized = format!("{}凪", "a".repeat(MAX_IDENTIFIER_BYTES - 1));
    assert_eq!(ApprovalRunRef::new(&oversized), Err(TooLong));
    assert_eq!(StepId::new(&oversized), Err(TooLong));
    assert_eq!(SchedulerJobId::new(&oversized), Err(TooLong));
}
