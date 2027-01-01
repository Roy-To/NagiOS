use std::{
    ffi::{c_char, c_int, c_void},
    fs::File,
    os::fd::AsRawFd,
    sync::atomic::{AtomicBool, Ordering},
};

use nagi_local_ai_channel::{Failure, MAX_ANSWER_BYTES, MAX_MEASURED_TOKENS};

const NATIVE_INVALID_REQUEST: c_int = -2;
const NATIVE_OUTPUT_TOO_LARGE: c_int = -3;

pub struct Answer {
    pub text: String,
    pub generated_tokens: u8,
}

extern "C" {
    fn nagi_llama_generate(
        fd: c_int,
        expected_size: u64,
        prompt: *const c_char,
        len: c_int,
        output: *mut c_char,
        capacity: usize,
        written: *mut usize,
        cancelled: extern "C" fn(*const c_void) -> bool,
        cancel_state: *const c_void,
    ) -> c_int;
}

extern "C" fn cancellation_requested(state: *const c_void) -> bool {
    // The bridge invokes this only before the original synchronous call returns.
    unsafe { &*state.cast::<AtomicBool>() }.load(Ordering::Acquire)
}

pub fn infer(
    file: File,
    expected_size: u64,
    prompt: String,
    cancel: &AtomicBool,
) -> Result<Answer, Failure> {
    let len = c_int::try_from(prompt.len()).map_err(|_| Failure::InvalidRequest)?;
    if prompt.trim().is_empty() {
        return Err(Failure::InvalidRequest);
    }
    let mut output = vec![0u8; MAX_ANSWER_BYTES];
    let mut written = 0;
    // The bridge duplicates the borrowed file descriptor. All pointers are
    // valid throughout the synchronous call and the answer buffer is bounded.
    let tokens = unsafe {
        nagi_llama_generate(
            file.as_raw_fd(),
            expected_size,
            prompt.as_ptr().cast(),
            len,
            output.as_mut_ptr().cast(),
            output.len(),
            &mut written,
            cancellation_requested,
            std::ptr::from_ref(cancel).cast(),
        )
    };
    if cancel.load(Ordering::Acquire) {
        return Err(Failure::Cancelled);
    }
    if tokens == NATIVE_INVALID_REQUEST {
        return Err(Failure::InvalidRequest);
    }
    if tokens == NATIVE_OUTPUT_TOO_LARGE {
        return Err(Failure::OutputTooLarge);
    }
    let generated_tokens = u8::try_from(tokens).map_err(|_| Failure::EngineExited)?;
    if !(1..=MAX_MEASURED_TOKENS).contains(&generated_tokens)
        || written == 0
        || written > output.len()
    {
        return Err(Failure::EngineExited);
    }
    output.truncate(written);
    let answer = String::from_utf8(output).map_err(|_| Failure::EngineExited)?;
    if answer.trim().is_empty() {
        return Err(Failure::EngineExited);
    }
    Ok(Answer {
        text: answer,
        generated_tokens,
    })
}
