use libnagi::launch::{GrantCheck, GrantDecision, LaunchPlacement, LaunchRegistry};
use libnagi::security::{AccountStore, Role};
use nagi_installer::{
    AppSdkManifestAdapter, Installer, ManifestAdapter, PackageSource, VirtualFile,
};
use nagi_sdk::app_contract::{
    validate_intent, AppEntrypoint, AppIdentity, AppManifestContract, AppOrigin, AppStateVersion,
    CapabilityRequest, DisplayName, EntrypointKind, ErrorCode, StateCompatibility,
    APP_MANIFEST_SCHEMA_VERSION, EN_US, SDK_CONTRACT_VERSION,
};
use nagi_sdk::{AppSessionId, NodeId, HELLO_APP_ID};
use std::error::Error;
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};

struct SampleChild(Option<Child>);

impl SampleChild {
    fn child(&mut self) -> &mut Child {
        self.0.as_mut().expect("live sample child")
    }

    fn wait_with_output(mut self) -> io::Result<Output> {
        self.0.take().expect("live sample child").wait_with_output()
    }
}

impl Drop for SampleChild {
    fn drop(&mut self) {
        if let Some(child) = &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[path = "../fixtures/intent.rs"]
mod intent;
use intent::{greeting, APP, HELLO_INTENT};
mod signed_package;
const ENTRY: &str = "hello-nagi";
const DECLARED: &str = "files.search";
const UNDECLARED: &[u8] = b"files.move";

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [executable, store] = args.as_slice() else {
        return Err("usage: nagi-m21-sdk-host <sample-executable> <fresh-store>".into());
    };
    let store = Path::new(store);
    std::fs::create_dir(store)?;
    let executable = std::fs::read(executable)?;
    run_sample(&executable, &store.join("basic"), false)?;
    run_sample(&executable, &store.join("intent"), true)?;
    println!("External SDK build, signed package readback, installed native launch, Host grants, and intent opt-in passed.");
    Ok(())
}

fn run_sample(executable: &[u8], store: &Path, enable_intent: bool) -> Result<(), Box<dyn Error>> {
    std::fs::create_dir(store)?;
    let intents: &[_] = if enable_intent { &[HELLO_INTENT] } else { &[] };
    let sdk = AppManifestContract {
        schema_version: APP_MANIFEST_SCHEMA_VERSION,
        sdk_contract_version: SDK_CONTRACT_VERSION,
        identity: AppIdentity::new(APP, "0.1.0", AppOrigin::ThirdParty, None)
            .expect("fixture identity"),
        display_name: DisplayName {
            en_us: "Hello Nagi",
            ja_jp: None,
        },
        supported_locales: &[EN_US],
        icon: None,
        entrypoint: AppEntrypoint {
            kind: EntrypointKind::Native,
            target: ENTRY,
        },
        resources: &[],
        intents,
        requested_capabilities: &[CapabilityRequest {
            id: DECLARED,
            purpose_key: None,
        }],
        background_services: &[],
        state: StateCompatibility {
            current: AppStateVersion(1),
            minimum_readable: AppStateVersion(1),
        },
    };
    sdk.validate_detailed().expect("public SDK manifest");
    let request = greeting(sdk.identity.app_id());
    let greeting_opted_in = match validate_intent(&request, sdk.identity.identifier(), sdk.intents)
    {
        Ok(_) => true,
        Err(error) if error.code == ErrorCode::UnsupportedIntent => false,
        Err(error) => return Err(format!("unexpected manifest intent result: {error:?}").into()),
    };
    assert_eq!(
        greeting_opted_in, enable_intent,
        "installer input intent opt-in"
    );
    let verified = signed_package::install_and_reopen(executable, &sdk, &store.join("signed"))?;
    let metadata = AppSdkManifestAdapter.adapt(&sdk)?;
    let installer = Installer::open(store)?;
    let installed = installer.install(PackageSource::from_virtual_files(
        metadata,
        vec![VirtualFile {
            path: ENTRY.into(),
            contents: verified.executable.clone(),
            executable: true,
        }],
    )?)?;
    drop(installer);
    let installer = Installer::open(store)?;
    assert_eq!(installer.installed(APP)?, Some(installed.clone()));
    assert_eq!(installed.required_capabilities, [DECLARED]);
    assert_eq!(installed.app_id, sdk.identity.identifier());

    // This registry observes the verified declaration in a synthetic Host Session.
    let mut registry = LaunchRegistry::new();
    let app_id = registry
        .register_manifest(verified.declaration)
        .expect("app registration");
    assert_eq!(app_id, sdk.identity.app_id());
    assert_eq!(app_id, HELLO_APP_ID);
    // The Host fixture creates a fresh account for each run.
    let mut random = [0_u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
    let fixture_account_input = format!("{:032x}", u128::from_le_bytes(random));
    let mut accounts = AccountStore::new();
    accounts
        .add_account(b"fixture", Role::Standard, fixture_account_input.as_bytes())
        .expect("fixture account");
    let user = accounts
        .authenticate(b"fixture", fixture_account_input.as_bytes())
        .expect("fixture session");
    let installed_entry = installer.package_path(&installed)?.join(ENTRY);
    assert_eq!(std::fs::read(&installed_entry)?, verified.executable);
    let mut command = Command::new(installed_entry);
    if greeting_opted_in {
        command.arg("--intent");
    }
    command.stdin(Stdio::piped()).stdout(Stdio::piped());
    let greeting = format!("Hello Nagi SDK {}", app_id.0);
    let expected = if enable_intent {
        format!("{greeting} with public intent")
    } else {
        greeting
    };
    // The replacement process gets a fresh Host registry session. The
    // prior session's one-time answer must not carry over to this launch.
    for session_id in [AppSessionId(1), AppSessionId(2)] {
        let placement = LaunchPlacement {
            app_session_id: session_id,
            node_id: NodeId(1),
            workspace_id: None,
        };
        registry
            .check_launch(app_id, placement)
            .expect("launch precheck");
        let mut child = SampleChild(Some(command.spawn()?));
        let pid = child.child().id();
        let record = registry
            .record_launch(pid, app_id, placement)
            .expect("live launch");
        assert_eq!(
            registry.check_grant(app_id, session_id, DECLARED.as_bytes()),
            GrantCheck::ConsentRequired
        );
        assert_eq!(
            registry.request_consent(app_id, session_id, UNDECLARED),
            Err(GrantCheck::NotDeclared)
        );
        assert_eq!(registry.next_consent_request(), None);
        let mut request = registry
            .request_consent(app_id, session_id, DECLARED.as_bytes())
            .expect("declared capability requests consent");
        assert_eq!(request.app_session_id, session_id);
        assert_eq!(registry.next_consent_request(), Some(request));
        if session_id == AppSessionId(2) {
            registry
                .resolve_consent(&user, &request, None)
                .expect("dismiss the prompt for the replacement launch");
            assert_eq!(registry.next_consent_request(), None);
            assert_eq!(
                registry.check_grant(app_id, session_id, DECLARED.as_bytes()),
                GrantCheck::ConsentRequired
            );
            request = registry
                .request_consent(app_id, session_id, DECLARED.as_bytes())
                .expect("dismissed consent can be requested again");
            assert_eq!(request.app_session_id, session_id);
            assert_eq!(registry.next_consent_request(), Some(request));
        }
        registry
            .resolve_consent(&user, &request, Some(GrantDecision::AllowOnce(session_id)))
            .expect("fixture consents to this launch");
        assert_eq!(registry.next_consent_request(), None);
        assert_eq!(
            registry.check_grant(app_id, session_id, DECLARED.as_bytes()),
            GrantCheck::Granted,
            "each launch needs its own completed consent"
        );
        assert_eq!(
            registry.check_grant(app_id, session_id, UNDECLARED),
            GrantCheck::NotDeclared
        );
        child
            .child()
            .stdin
            .take()
            .expect("sample input")
            .write_all(b"\n")?;
        let output = child.wait_with_output()?;
        assert!(output.status.success(), "sample exit {}", output.status);
        assert_eq!(String::from_utf8(output.stdout)?.trim_end(), expected);
        assert_eq!(registry.record_exit(pid), Some(record));
        assert_eq!(
            registry.check_grant(app_id, session_id, DECLARED.as_bytes()),
            GrantCheck::NotLive
        );
    }
    Ok(())
}
