use nagi_sdk::app_contract::{validate_intent, ErrorCode, Intent};
use nagi_sdk::{AppSessionId, Application, HELLO_APP_ID};
use std::io::{self, Read};

mod intent;
use intent::{greeting, APP, HELLO_INTENT};

fn main() -> io::Result<()> {
    let mode = std::env::args().nth(1);
    let declarations: &[_] = match mode.as_deref() {
        None => &[],
        Some("--intent") => &[HELLO_INTENT],
        Some(_) => return Err(io::Error::other("unknown sample mode")),
    };
    let app = Application::new(HELLO_APP_ID, AppSessionId(1));
    io::stdin().read_exact(&mut [0])?;

    // Sample input only. This does not exercise product IPC or dispatch.
    let request = greeting(app.app_id);
    if declarations.is_empty() {
        assert_eq!(
            validate_intent(&request, APP, declarations)
                .unwrap_err()
                .code,
            ErrorCode::UnsupportedIntent
        );
        println!("Hello Nagi SDK {}", app.app_id.0);
    } else {
        validate_intent(&request, APP, declarations).expect("declared greeting");
        let wrong_version = Intent {
            version: 2,
            ..request
        };
        assert_eq!(
            validate_intent(&wrong_version, APP, declarations)
                .unwrap_err()
                .code,
            ErrorCode::UnsupportedIntent
        );
        println!("Hello Nagi SDK {} with public intent", app.app_id.0);
    }
    Ok(())
}
