use std::env;
use std::fs;
use std::io;
use std::path::PathBuf;

fn usage() -> ! {
    eprintln!("usage: hello-nagi-package [output] | --stage <directory>");
    std::process::exit(2)
}

fn main() -> io::Result<()> {
    let mut args = env::args_os().skip(1);
    let (output, manifest) = match args.next() {
        Some(flag) if flag == "--stage" => {
            let directory = PathBuf::from(args.next().unwrap_or_else(|| usage()));
            (
                directory.join("hello.napp"),
                Some(directory.join("manifest.json")),
            )
        }
        Some(path) => (PathBuf::from(path), None),
        None => (PathBuf::from("out/artifacts/hello-nagi.napp"), None),
    };
    if args.next().is_some() {
        usage();
    }
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&output, hello_nagi::package_executable())?;
    if let Some(path) = manifest {
        fs::write(&path, hello_nagi::APP_MANIFEST_JSON)?;
        println!("Staged SDK manifest: {}", path.display());
    }
    println!("PASS hello-nagi SDK artifact: {}", output.display());
    Ok(())
}
