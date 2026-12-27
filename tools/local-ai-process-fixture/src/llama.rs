//! Trusted Linux fixture inputs. The test directory must be private and the
//! pinned executable and verified model must stay immutable during the run.

use nagi_local_ai_channel::{Failure, Terminal, MAX_ANSWER_BYTES};
use rustix::fs::{accessat, Access, AtFlags, CWD};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::thread::{self, JoinHandle};

const MODEL_LOCK: &str = include_str!("../../../third_party/models.lock");

fn executable_identity(path: &Path) -> io::Result<(u64, u64)> {
    let metadata = fs::metadata(path)?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o111 == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the fixture needs a regular executable for each CPU profile",
        ));
    }
    accessat(CWD, path, Access::EXEC_OK, AtFlags::EACCESS).map_err(|error| {
        if error == rustix::io::Errno::ACCESS {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "the fixture user needs execute access to the completion executable",
            )
        } else {
            error.into()
        }
    })?;
    Ok((metadata.dev(), metadata.ino()))
}

pub fn validate_completion_pair(baseline: &Path, optimized: &Path) -> io::Result<()> {
    if executable_identity(baseline)? == executable_identity(optimized)? {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the two fixture CPU profiles must refer to distinct executables",
        ));
    }
    Ok(())
}

pub struct Llama {
    executable: PathBuf,
    model: PathBuf,
}

impl Llama {
    #[cfg(test)]
    pub fn missing_fixture_executable() -> Self {
        Self {
            executable: PathBuf::from("/dev/null/fixture-completion"),
            model: PathBuf::from("/dev/null"),
        }
    }

    #[cfg(test)]
    pub fn synthetic_executable(executable: PathBuf) -> Self {
        Self {
            executable,
            model: PathBuf::from("/dev/null"),
        }
    }

    pub fn verify(executable: PathBuf, model: PathBuf) -> io::Result<Self> {
        if !cfg!(target_os = "linux") {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let executable = fs::canonicalize(executable)?;
        executable_identity(&executable)?;
        let model = fs::canonicalize(model)?;
        let entry = MODEL_LOCK
            .split_once("[models.granite_4_2_3b]\n")
            .and_then(|(_, rest)| rest.split("\n[").next())
            .ok_or(io::ErrorKind::InvalidData)?;
        let field = |key| {
            entry.lines().find_map(|line| {
                let (name, value) = line.split_once(" = ")?;
                (name == key).then_some(value.trim_matches('"'))
            })
        };
        let size = field("size_bytes")
            .and_then(|size| size.parse::<u64>().ok())
            .ok_or(io::ErrorKind::InvalidData)?;
        let expected = field("sha256").ok_or(io::ErrorKind::InvalidData)?;
        let file = File::open(&model)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() != size {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let digest = Command::new("/usr/bin/sha256sum")
            .env_clear()
            .stdin(file)
            .output()?;
        let digest_text = std::str::from_utf8(&digest.stdout).map_err(io::Error::other)?;
        if !digest.status.success() || digest_text.split_whitespace().next() != Some(expected) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Self { executable, model })
    }

    pub fn start(&self, prompt: String) -> io::Result<Inference> {
        let mut child = Command::new(&self.executable)
            .env_clear()
            .args(["--model"])
            .arg(&self.model)
            .args([
                "--binary-file",
                "/dev/stdin",
                "--no-conversation",
                "--offline",
                "--no-escape",
                "--no-display-prompt",
                "--no-warmup",
                "--no-repack",
                // The pinned completion tool emits generated tokens at output
                // verbosity. Pausing the logger also suppresses those tokens.
                "--log-verbosity",
                "0",
                "--threads",
                "2",
                "--ctx-size",
                "1024",
                "--n-gpu-layers",
                "0",
                "--n-predict",
                "16",
                "--temp",
                "0",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let mut inference = Inference {
            child,
            input: None,
            output: None,
            output_too_large: Arc::new(AtomicBool::new(false)),
        };
        // Install the child guard before either fallible worker creation.
        inference.input =
            Some(thread::Builder::new().spawn(move || stdin.write_all(prompt.as_bytes()))?);
        let reported_limit = inference.output_too_large.clone();
        inference.output =
            Some(thread::Builder::new().spawn(move || capture_output(stdout, &reported_limit))?);
        Ok(inference)
    }
}

fn capture_output(output: impl Read, limit_reached: &AtomicBool) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    output
        .take(MAX_ANSWER_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_ANSWER_BYTES {
        limit_reached.store(true, Ordering::Relaxed);
    }
    Ok(bytes)
}

pub struct Inference {
    child: Child,
    input: Option<JoinHandle<io::Result<()>>>,
    output: Option<JoinHandle<io::Result<Vec<u8>>>>,
    output_too_large: Arc<AtomicBool>,
}

impl Inference {
    fn join_input(&mut self) -> io::Result<()> {
        self.input
            .take()
            .expect("input joined only once")
            .join()
            .map_err(|_| io::ErrorKind::Other)?
    }

    fn join_output(&mut self) -> io::Result<Vec<u8>> {
        self.output
            .take()
            .expect("output joined only once")
            .join()
            .map_err(|_| io::ErrorKind::Other)?
    }

    pub fn result(&mut self) -> io::Result<Option<Terminal>> {
        if self.output_too_large.load(Ordering::Relaxed) {
            self.stop()?;
            return Ok(Some(Terminal::Failed(Failure::OutputTooLarge)));
        }
        let Some(status) = self.child.try_wait()? else {
            return Ok(None);
        };
        let input = self.join_input();
        let output = self.join_output();
        if !status.success() || input.is_err() || output.is_err() {
            eprintln!(
                "completion child status: {status}; input delivered: {}; output read: {}",
                input.is_ok(),
                output.is_ok()
            );
        }
        Ok(Some(completed_reply(status.success(), input, output)))
    }

    pub fn stop(&mut self) -> io::Result<()> {
        if self.child.try_wait()?.is_none() {
            if let Err(error) = self.child.kill() {
                if self.child.try_wait()?.is_none() {
                    return Err(error);
                }
            }
            self.child.wait()?;
        }
        // Stopping may break a pipe while the input writer is still active.
        if self.input.is_some() {
            let _ = self.join_input();
        }
        if self.output.is_some() {
            // Output is discarded on cancellation. An error draining the
            // pipe cannot undo the already confirmed child exit.
            let _ = self.join_output();
        }
        Ok(())
    }
}

fn completed_reply(success: bool, input: io::Result<()>, output: io::Result<Vec<u8>>) -> Terminal {
    let Ok(output) = output else {
        return Terminal::Failed(Failure::EngineExited);
    };
    if output.len() > MAX_ANSWER_BYTES {
        return Terminal::Failed(Failure::OutputTooLarge);
    }
    if !success || input.is_err() {
        return Terminal::Failed(Failure::EngineExited);
    }
    match String::from_utf8(output) {
        Ok(text) if !text.trim().is_empty() => Terminal::Answer(text),
        _ => Terminal::Failed(Failure::EngineExited),
    }
}

impl Drop for Inference {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_profiles_require_two_distinct_regular_executables() {
        let baseline = Path::new("/usr/bin/true");
        let optimized = Path::new("/usr/bin/env");
        assert!(validate_completion_pair(baseline, optimized).is_ok());
        assert_eq!(
            validate_completion_pair(baseline, Path::new("/usr/bin/./true"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            validate_completion_pair(Path::new("/usr/bin"), optimized)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        assert_eq!(
            validate_completion_pair(baseline, Path::new("/dev/null/fixture-completion"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotADirectory
        );
    }

    #[test]
    fn stop_confirms_a_reaped_child_even_if_the_output_pipe_failed() {
        let child = Command::new("/usr/bin/true").spawn().unwrap();
        let mut work = Inference {
            child,
            input: Some(thread::spawn(|| Err(io::ErrorKind::BrokenPipe.into()))),
            output: Some(thread::spawn(|| Err(io::ErrorKind::BrokenPipe.into()))),
            output_too_large: Arc::new(AtomicBool::new(false)),
        };
        work.stop().expect("process is reaped despite pipe error");
        assert!(work.child.try_wait().unwrap().is_some());
        assert!(work.input.is_none());
        assert!(work.output.is_none());
    }

    #[test]
    fn stopping_reaps_a_live_child_with_both_pipes_open() {
        let mut child = Command::new("/bin/sleep")
            .arg("30")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let output_too_large = Arc::new(AtomicBool::new(false));
        let limit = output_too_large.clone();
        let mut work = Inference {
            child,
            input: Some(thread::spawn(move || {
                stdin.write_all(&vec![b'x'; 1024 * 1024])
            })),
            output: Some(thread::spawn(move || capture_output(stdout, &limit))),
            output_too_large,
        };
        let started = std::time::Instant::now();
        assert!(work.child.try_wait().unwrap().is_none());
        work.stop().unwrap();
        assert!(work.child.try_wait().unwrap().is_some());
        assert!(work.input.is_none());
        assert!(work.output.is_none());
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn oversized_output_stops_a_still_running_child() {
        let mut work = Inference {
            child: Command::new("/bin/sleep").arg("10").spawn().unwrap(),
            input: Some(thread::spawn(|| Ok(()))),
            output: None,
            output_too_large: Arc::new(AtomicBool::new(false)),
        };
        let data = vec![b'x'; MAX_ANSWER_BYTES + 2];
        let captured = capture_output(data.as_slice(), &work.output_too_large).unwrap();
        assert_eq!(captured.len(), MAX_ANSWER_BYTES + 1);
        work.output = Some(thread::spawn(move || Ok(captured)));
        assert!(work.child.try_wait().unwrap().is_none());
        assert_eq!(
            work.result().unwrap(),
            Some(Terminal::Failed(Failure::OutputTooLarge))
        );
        assert!(work.child.try_wait().unwrap().is_some());
    }

    #[test]
    fn engine_output_limit_counts_utf8_bytes_and_stops_after_one_extra_byte() {
        let limit_reached = AtomicBool::new(false);
        let answer = format!("{}日", "x".repeat(MAX_ANSWER_BYTES - "日".len()));
        let captured = capture_output(answer.as_bytes(), &limit_reached).unwrap();
        assert_eq!(captured.len(), MAX_ANSWER_BYTES);
        assert!(!limit_reached.load(Ordering::Relaxed));
        assert_eq!(
            completed_reply(true, Ok(()), Ok(captured)),
            Terminal::Answer(answer.clone())
        );

        let mut over_limit = io::Cursor::new(format!("{answer}日本語"));
        let captured = capture_output(&mut over_limit, &limit_reached).unwrap();
        assert!(limit_reached.load(Ordering::Relaxed));
        assert_eq!(over_limit.position(), (MAX_ANSWER_BYTES + 1) as u64);
        assert_eq!(
            completed_reply(true, Ok(()), Ok(captured)),
            Terminal::Failed(Failure::OutputTooLarge)
        );
    }

    #[test]
    fn a_reaped_engine_returns_only_a_bounded_nonempty_answer() {
        assert_eq!(
            completed_reply(true, Ok(()), Err(io::ErrorKind::BrokenPipe.into())),
            Terminal::Failed(Failure::EngineExited)
        );
        for bytes in [vec![0xff], b" \t\n".to_vec()] {
            assert_eq!(
                completed_reply(true, Ok(()), Ok(bytes)),
                Terminal::Failed(Failure::EngineExited)
            );
        }
        assert_eq!(
            completed_reply(true, Ok(()), Ok(vec![b'x'; MAX_ANSWER_BYTES + 1])),
            Terminal::Failed(Failure::OutputTooLarge)
        );
        assert_eq!(
            completed_reply(false, Ok(()), Ok(b"discard".to_vec())),
            Terminal::Failed(Failure::EngineExited)
        );
        assert_eq!(
            completed_reply(true, Ok(()), Ok(b"answer".to_vec())),
            Terminal::Answer("answer".into())
        );
    }
}
