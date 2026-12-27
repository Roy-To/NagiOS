use libnagi::launch::{AppManifest, GrantCheck, GrantDecision, LaunchPlacement, LaunchRegistry};
use libnagi::security::{AccountStore, Role};
use nagi_installer::{
    AppSdkManifestAdapter, Installer, ManifestAdapter, PackageSource, VirtualFile,
};
use nagi_sdk::app_contract::{
    AppEntrypoint, AppIdentity, AppManifestContract, AppOrigin, AppStateVersion, CapabilityRequest,
    DisplayName, EntrypointKind, StateCompatibility, APP_MANIFEST_SCHEMA_VERSION, EN_US,
    SDK_CONTRACT_VERSION,
};
use nagi_sdk::{AppSessionId, NodeId, HELLO_APP_ID};
use std::error::Error;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

const ID: &str = "com.example.hello-nagi";
const ENTRY: &str = "bin/hello-nagi";
const DECLARED: &str = "files.search";
const UNDECLARED: &[u8] = b"files.move";

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [executable, store] = args.as_slice() else {
        return Err("usage: nagi-m21-sdk-host <sample-executable> <fresh-store>".into());
    };
    let store = Path::new(store);
    std::fs::create_dir(store)?;

    let sdk = AppManifestContract {
        schema_version: APP_MANIFEST_SCHEMA_VERSION,
        sdk_contract_version: SDK_CONTRACT_VERSION,
        identity: AppIdentity::new(ID, "0.1.0", AppOrigin::ThirdParty, None)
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
        intents: &[],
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
    let metadata = AppSdkManifestAdapter.adapt(&sdk)?;
    let installer = Installer::open(store)?;
    let installed = installer.install(PackageSource::from_virtual_files(
        metadata,
        vec![VirtualFile {
            path: ENTRY.into(),
            contents: std::fs::read(executable)?,
            executable: true,
        }],
    )?)?;
    drop(installer);
    let installer = Installer::open(store)?;
    assert_eq!(installer.installed(ID)?, Some(installed.clone()));
    assert_eq!(installed.required_capabilities, [DECLARED]);

    // This is the Host launch registry contract. It neither configures a host
    // sandbox nor substitutes for the product's signed launch path.
    let mut registry = LaunchRegistry::new();
    let declaration = AppManifest::from_declaration(
        installed.app_id.as_bytes(),
        installed
            .required_capabilities
            .iter()
            .map(|id| id.as_bytes()),
    )
    .expect("installed launch declaration");
    let app_id = registry
        .register_manifest(declaration)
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
    registry
        .record_decision(&user, app_id, DECLARED.as_bytes(), GrantDecision::Allow)
        .expect("fixture consent");

    let placement = LaunchPlacement {
        app_session_id: AppSessionId(1),
        node_id: NodeId(1),
        workspace_id: None,
    };
    registry
        .check_launch(app_id, placement)
        .expect("launch precheck");
    let mut child = Command::new(installer.package_path(&installed)?.join(ENTRY))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let pid = child.id();
    let record = registry
        .record_launch(pid, app_id, placement)
        .expect("live launch");
    assert_eq!(
        registry.check_grant(app_id, record.app_session_id, DECLARED.as_bytes()),
        GrantCheck::Granted
    );
    assert_eq!(
        registry.check_grant(app_id, record.app_session_id, UNDECLARED),
        GrantCheck::NotDeclared
    );
    child.stdin.take().expect("sample input").write_all(b"\n")?;
    let output = child.wait_with_output()?;
    assert!(output.status.success(), "sample exit {}", output.status);
    assert_eq!(
        String::from_utf8(output.stdout)?.trim_end(),
        format!("Hello Nagi SDK {}", app_id.0)
    );
    assert_eq!(registry.record_exit(pid), Some(record));
    assert_eq!(
        registry.check_grant(app_id, record.app_session_id, DECLARED.as_bytes()),
        GrantCheck::NotLive
    );
    println!("External SDK build, installed native launch, and Host session grants passed.");
    Ok(())
}
