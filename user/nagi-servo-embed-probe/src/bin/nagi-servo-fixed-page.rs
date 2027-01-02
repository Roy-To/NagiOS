fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args_os().nth(1).is_some() {
        return Err("the development Servo worker accepts no arguments".into());
    }
    let mut stdout = std::io::stdout().lock();
    nagi_servo_embed_probe::write_fixed_page_frame(&mut stdout)?;
    std::io::Write::flush(&mut stdout)?;
    Ok(())
}
