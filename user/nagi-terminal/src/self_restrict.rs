//! Terminal's own seccomp filter, added at process entry (launch design §4.2
//! and §4.3 in `docs/architecture/terminal-0.2-launch-design.md`, Q1 option
//! A). Terminal never starts a program, so once the filter is on, `execve`,
//! `execveat` and `memfd_create` fail with `EPERM`. Without `memfd_create` a
//! program cannot be written into memory and started with `execveat`; the
//! storage area and tmpfs are already `noexec`.
//!
//! PID 1 has already set `PR_SET_NO_NEW_PRIVS` and installed the app filters.
//! This filter only adds refusals: the kernel runs every installed filter and
//! keeps the strictest result, and a filter cannot be removed once added.
//!
//! As in PID 1's app filters, a call that is not the x86-64 ABI ends the
//! process, and an x32 call is refused. Unsafe code is allowed only in
//! [`deny_new_programs`] (`tests/unsafe_guard.rs` checks this).

use std::io;

const AUDIT_ARCH_X86_64: u32 = 0xc000_003e;
const X32_SYSCALL_BIT: u32 = 0x4000_0000;
const SECCOMP_RET_KILL_PROCESS: u32 = 0x8000_0000;
const SECCOMP_RET_ERRNO: u32 = 0x0005_0000;
const SECCOMP_RET_ALLOW: u32 = 0x7fff_0000;
const SECCOMP_MODE_FILTER: libc::c_int = 2;

const BPF_LD_W_ABS: u16 = 0x20;
const BPF_JMP_JEQ_K: u16 = 0x15;
const BPF_JMP_JSET_K: u16 = 0x45;
const BPF_RET_K: u16 = 0x06;
/// Offsets of `seccomp_data`: the call number, then the architecture.
const DATA_NR: u32 = 0;
const DATA_ARCH: u32 = 4;

/// The calls this filter refuses.
pub const DENIED_CALLS: [u32; 3] = [
    libc::SYS_execve as u32,
    libc::SYS_execveat as u32,
    libc::SYS_memfd_create as u32,
];

const fn op(code: u16, jt: u8, jf: u8, k: u32) -> libc::sock_filter {
    libc::sock_filter { code, jt, jf, k }
}

const REFUSE: u32 = SECCOMP_RET_ERRNO | libc::EPERM as u32;

/// The program. Each `jeq` of a denied call jumps to the last instruction.
const FILTER: [libc::sock_filter; 11] = [
    op(BPF_LD_W_ABS, 0, 0, DATA_ARCH),
    op(BPF_JMP_JEQ_K, 1, 0, AUDIT_ARCH_X86_64),
    op(BPF_RET_K, 0, 0, SECCOMP_RET_KILL_PROCESS),
    op(BPF_LD_W_ABS, 0, 0, DATA_NR),
    op(BPF_JMP_JSET_K, 0, 1, X32_SYSCALL_BIT),
    op(BPF_RET_K, 0, 0, REFUSE),
    op(BPF_JMP_JEQ_K, 3, 0, DENIED_CALLS[0]),
    op(BPF_JMP_JEQ_K, 2, 0, DENIED_CALLS[1]),
    op(BPF_JMP_JEQ_K, 1, 0, DENIED_CALLS[2]),
    op(BPF_RET_K, 0, 0, SECCOMP_RET_ALLOW),
    op(BPF_RET_K, 0, 0, REFUSE),
];

/// Adds the filter to this process and checks that seccomp filtering is on.
/// The product calls it first in `main`, before any thread starts and before
/// it reads the surface stream; when it fails, the product stops with code 1
/// and draws nothing, so Terminal never runs without it.
#[allow(unsafe_code)]
pub fn deny_new_programs() -> io::Result<()> {
    if !cfg!(target_arch = "x86_64") {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the filter is written for x86-64 only",
        ));
    }
    let program = libc::sock_fprog {
        len: FILTER.len() as libc::c_ushort,
        filter: FILTER.as_ptr().cast_mut(),
    };
    // SAFETY: prctl and seccomp read only their integer arguments and
    // `program`, which points at the constant filter and outlives the call.
    // The kernel copies the filter before seccomp returns.
    unsafe {
        if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
            return Err(io::Error::last_os_error());
        }
        let added = libc::syscall(
            libc::SYS_seccomp,
            libc::SECCOMP_SET_MODE_FILTER,
            libc::SECCOMP_FILTER_FLAG_TSYNC,
            &program as *const libc::sock_fprog,
        );
        if added != 0 {
            // With TSYNC a positive result names a thread that could not
            // take the filter; the filter was not added.
            return Err(if added < 0 {
                io::Error::last_os_error()
            } else {
                io::Error::other("another thread could not take the filter")
            });
        }
        if libc::prctl(libc::PR_GET_SECCOMP, 0, 0, 0, 0) != SECCOMP_MODE_FILTER {
            return Err(io::Error::other("seccomp filtering is not on"));
        }
    }
    Ok(())
}
