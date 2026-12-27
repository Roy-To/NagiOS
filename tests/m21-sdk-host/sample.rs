use nagi_sdk::{AppSessionId, Application, HELLO_APP_ID};
use std::io::{self, Read};

fn main() -> io::Result<()> {
    let app = Application::new(HELLO_APP_ID, AppSessionId(1));
    io::stdin().read_exact(&mut [0])?;
    println!("Hello Nagi SDK {}", app.app_id.0);
    Ok(())
}
