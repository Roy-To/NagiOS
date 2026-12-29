#![cfg(unix)]

use std::fs;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::Command;

use nagi_cli::diagnostics::{
    ClosureHealthCheck, CrashCapture, CrashRecord, CrashSink, DiagnosticEvent, EvidenceKind,
    FailureClass, HealthCheckRegistry, OverallStatus, Severity, VerificationCheckResult,
    VerificationReport,
};

const EVENT: &str = "HOST.CHILD.ABORTED";
const CHECK: &str = "host-crash-readback";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct FileCrashSink(PathBuf);

impl CrashSink for FileCrashSink {
    fn persist(&mut self, record: &CrashRecord) -> Result<(), String> {
        let json = record.to_json().map_err(|error| error.to_string())?;
        fs::write(&self.0, json).map_err(|error| error.to_string())
    }
}

#[test]
fn host_child_abort_produces_readable_crash_and_health_snapshots() {
    let scratch_path = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("host-crash-snapshot-{}", std::process::id()));
    fs::create_dir_all(scratch_path.parent().expect("test output parent")).unwrap();
    fs::create_dir(&scratch_path).expect("create private test directory");
    let scratch = Scratch(scratch_path);

    // Only this synthetic child terminates. Disable core dumps before it aborts.
    let status = Command::new("/bin/sh")
        .args(["-c", "ulimit -c 0 && kill -s ABRT \"$$\""])
        .current_dir(&scratch.0)
        .status()
        .expect("wait for synthetic child");
    assert_eq!(status.signal(), Some(6), "the OS reported SIGABRT");

    let crash_path = scratch.0.join("crash.json");
    let mut capture = CrashCapture::new(FileCrashSink(crash_path), 1);
    capture.observe(
        DiagnosticEvent::new(
            Severity::Info,
            "host",
            "HOST.CHILD.STARTED",
            "Started synthetic diagnostic child",
        )
        .expect("construct start diagnostic"),
    );
    capture
        .capture_fatal(
            "fixture-child",
            None,
            DiagnosticEvent::new(Severity::Fatal, "host", EVENT, "Synthetic child aborted")
                .expect("construct fatal diagnostic"),
            None,
        )
        .expect("persist bounded crash snapshot");

    let mut health = HealthCheckRegistry::default();
    health
        .register(ClosureHealthCheck::new(
            CHECK,
            "diagnostics",
            |context: &nagi_cli::diagnostics::VerificationContext| {
                let json = fs::read_to_string(context.repository_root.join("crash.json"))
                    .expect("read persisted crash snapshot");
                let record = CrashRecord::from_json(&json).expect("parse crash snapshot");
                assert_eq!(record.component(), "fixture-child");
                assert_eq!(record.fatal_event().event_code, EVENT);
                assert_eq!(record.fatal_event().severity, Severity::Fatal);
                assert_eq!(record.recent_context().len(), 1);
                vec![VerificationCheckResult::fail(
                    CHECK,
                    "diagnostics",
                    "Synthetic child health",
                    EvidenceKind::Host,
                    FailureClass::Unknown,
                    "Synthetic child failed and its crash was read back",
                    vec![EVENT.to_owned()],
                )]
            },
        ))
        .expect("register crash readback health check");
    let report = health.execute(&scratch.0, Some("diagnostics".into()), None);
    let health_path = scratch.0.join("health.json");
    fs::write(
        &health_path,
        report.to_json().expect("encode health snapshot"),
    )
    .unwrap();
    let recorded = fs::read_to_string(health_path).expect("read persisted health snapshot");
    let recorded = VerificationReport::from_json(&recorded).expect("parse health snapshot");
    assert_eq!(recorded.outcome, OverallStatus::Fail);
    assert_eq!(recorded.checks.len(), 1);
    assert_eq!(recorded.checks[0].id, CHECK);
    assert_eq!(recorded.checks[0].evidence, [EVENT]);
}
