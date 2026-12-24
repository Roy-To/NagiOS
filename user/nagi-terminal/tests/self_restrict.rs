//! Terminal's own seccomp filter (launch design §4.2, tests L-03 and L-04).
//! A filter cannot be removed, so each check runs in a separate process: a
//! copy of this test binary for L-03, and the product executable for L-04.
//! The raw system calls here need unsafe code; it stays in this test file and
//! is not part of the product (`tests/unsafe_guard.rs` covers `src/`).
#![cfg(all(
    target_os = "linux",
    target_arch = "x86_64",
    feature = "linux-product-entry"
))]
#![allow(unsafe_code)]

use nagi_desktop_surface_contract::{
    InputSecurityMode, SurfaceClientConfig, SurfaceInputKind, SurfaceOwnerBinding, SurfaceReady,
    SurfaceServer, DESKTOP_SURFACE_APP_ID,
};
use nagi_sdk::AppId;
use nagi_terminal::product::APP_IDENTIFIER;
use nagi_terminal::self_restrict::{deny_new_programs, DENIED_CALLS};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::Duration;

const CHILD: &str = "NAGI_TERMINAL_SELF_RESTRICT_CHILD";
const PRODUCT: &str = env!("CARGO_BIN_EXE_nagi-terminal-product");

/// The calls the filter refuses, run with harmless arguments, and the error
/// each gave; 0 means the call did not fail.
fn denied_call_errors() -> Vec<i32> {
    let path = c"/bin/true";
    let argv = [path.as_ptr(), std::ptr::null()];
    let envp = [std::ptr::null::<libc::c_char>()];
    let errno = |result: libc::c_long| {
        if result < 0 {
            std::io::Error::last_os_error().raw_os_error().unwrap()
        } else {
            0
        }
    };
    // SAFETY: each call reads only the constant strings and arrays above. If
    // a call were allowed, execve and execveat would replace this child
    // process and the parent would see no success line; memfd_create would
    // return a descriptor, which is closed.
    unsafe {
        let execve = errno(libc::syscall(
            libc::SYS_execve,
            path.as_ptr(),
            argv.as_ptr(),
            envp.as_ptr(),
        ));
        let execveat = errno(libc::syscall(
            libc::SYS_execveat,
            libc::AT_FDCWD,
            path.as_ptr(),
            argv.as_ptr(),
            envp.as_ptr(),
            0,
        ));
        let memfd = libc::syscall(libc::SYS_memfd_create, c"t".as_ptr(), 0);
        if memfd >= 0 {
            libc::close(memfd as libc::c_int);
        }
        vec![execve, execveat, errno(memfd)]
    }
}

/// A memory file made with `memfd_create`.
fn new_memory_file() -> std::io::Result<std::os::fd::OwnedFd> {
    use std::os::fd::FromRawFd;
    // SAFETY: memfd_create reads only the constant name; a returned
    // descriptor is new and owned by the result.
    let fd = unsafe { libc::syscall(libc::SYS_memfd_create, c"t".as_ptr(), 0) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `fd` was just returned by the kernel and nothing else owns it.
    Ok(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd as libc::c_int) })
}

/// Runs in the copy of this binary that the parent test starts.
#[test]
fn child_adds_the_filter_and_tries_the_refused_calls() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    deny_new_programs().expect("the filter is added");
    assert_eq!(denied_call_errors(), [libc::EPERM; 3]);
    // Starting a program through the standard library fails too.
    assert!(Command::new("/bin/true").status().is_err());
    // An x32 call is refused, as in PID 1's filters.
    // SAFETY: getpid takes no arguments.
    let x32 = unsafe { libc::syscall(0x4000_0000 | libc::SYS_getpid) };
    assert_eq!(x32, -1);
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::EPERM)
    );
    // Ordinary work still runs: files, time and the process ID.
    let file = std::env::temp_dir().join(format!("nagi-terminal-filter-{}", std::process::id()));
    std::fs::write(&file, b"ok").unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"ok");
    std::fs::remove_file(&file).unwrap();
    assert!(std::time::Instant::now().elapsed() < Duration::from_secs(60));
    assert!(std::process::id() > 0);
    println!("filter-checked");
}

/// L-03: after the filter is added, `execve`, `execveat` and `memfd_create`
/// fail with `EPERM`, and other work goes on.
#[test]
fn the_filter_refuses_starting_programs_and_memory_files() {
    assert_eq!(
        DENIED_CALLS.map(i64::from),
        [libc::SYS_execve, libc::SYS_execveat, libc::SYS_memfd_create]
    );
    // Before the filter, this process can make a memory file, so the child's
    // refusal comes from the filter and not from the host. (execve and
    // execveat are not tried here: they would replace this test process.)
    let memfd =
        std::fs::File::from(new_memory_file().expect("memory files work before the filter"));
    drop(memfd);
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "child_adds_the_filter_and_tries_the_refused_calls",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD, "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("filter-checked"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Starts the product executable with `app` as descriptor 3. When `deny_seccomp`
/// is set, the new process first gets a filter that refuses `seccomp`, so the
/// product cannot add its own.
fn start_product(app: &UnixStream, deny_seccomp: bool) -> std::process::Child {
    static DENY_SECCOMP: [libc::sock_filter; 4] = [
        libc::sock_filter {
            code: 0x20,
            jt: 0,
            jf: 0,
            k: 0,
        },
        libc::sock_filter {
            code: 0x15,
            jt: 0,
            jf: 1,
            k: libc::SYS_seccomp as u32,
        },
        libc::sock_filter {
            code: 0x06,
            jt: 0,
            jf: 0,
            k: 0x0005_0000 | libc::EPERM as u32,
        },
        libc::sock_filter {
            code: 0x06,
            jt: 0,
            jf: 0,
            k: 0x7fff_0000,
        },
    ];
    let fd = app.as_raw_fd();
    let mut command = Command::new(PRODUCT);
    command
        .args(["--locale", "en-US"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    // SAFETY: the closure runs in the new process before exec and makes only
    // async-signal-safe system calls on its own descriptors and the static
    // filter above.
    unsafe {
        command.pre_exec(move || {
            if libc::dup2(fd, 3) < 0 || libc::fcntl(3, libc::F_SETFD, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if deny_seccomp {
                let program = libc::sock_fprog {
                    len: DENY_SECCOMP.len() as libc::c_ushort,
                    filter: DENY_SECCOMP.as_ptr().cast_mut(),
                };
                if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
                    || libc::prctl(
                        libc::PR_SET_SECCOMP,
                        libc::SECCOMP_MODE_FILTER,
                        &program as *const libc::sock_fprog,
                    ) != 0
                {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    command.spawn().unwrap()
}

/// L-04: when the filter cannot be added, the product stops with code 1
/// before it reads descriptor 3, so nothing is drawn.
#[test]
fn the_product_stops_without_drawing_when_the_filter_cannot_be_added() {
    let (app, mut desktop) = UnixStream::pair().unwrap();
    let mut child = start_product(&app, true);
    drop(app);
    // If the product went on without the filter, it would wait on the surface
    // handshake; stop it instead of hanging the test.
    let started = std::time::Instant::now();
    while child.try_wait().unwrap().is_none() {
        if started.elapsed() > Duration::from_secs(20) {
            child.kill().unwrap();
            panic!("the product kept running without its filter");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("seccomp"), "{stderr}");
    // The product's copy of descriptor 3 is closed, and it sent nothing on it.
    desktop
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut sent = Vec::new();
    assert_eq!(desktop.read_to_end(&mut sent).unwrap(), 0);
}

/// The product with its own filter still draws and ends on `exit`.
#[test]
fn the_product_runs_with_its_own_filter() {
    let (app, desktop) = UnixStream::pair().unwrap();
    let ready = SurfaceReady {
        surface_id: 9,
        surface_generation: 1,
        max_width: 320,
        max_height: 200,
    };
    let owner = SurfaceOwnerBinding::new("terminal-test-session", 43, 3, 9, 1).unwrap();
    let config = SurfaceClientConfig {
        app_id: AppId::from_identifier(APP_IDENTIFIER),
        desktop_id: DESKTOP_SURFACE_APP_ID,
        correlation_id: ready.correlation_id(),
    };
    let mut server = SurfaceServer::new(desktop, owner, config, ready).unwrap();
    let child = start_product(&app, false);
    drop(app);
    server.initialize().unwrap();
    server.focus(1).unwrap();
    while server.receive_frame().unwrap() != Some(true) {}
    // e, x, i, t, Enter
    let typed = [18, 45, 23, 20, 28];
    for (n, code) in typed.into_iter().enumerate() {
        // The last Enter ends Terminal, so its release could meet a closed
        // stream; send only the press for it.
        let presses: &[bool] = if n + 1 < typed.len() {
            &[true, false]
        } else {
            &[true]
        };
        for &pressed in presses {
            assert!(server
                .dispatch_input(
                    InputSecurityMode::Ordinary,
                    SurfaceInputKind::Key { code, pressed },
                )
                .unwrap());
        }
        if n + 1 < typed.len() {
            while server.receive_frame().unwrap() != Some(true) {}
        }
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
