//! Trusted Linux fixture inputs. The test directory must be private and the
//! pinned executable and verified model must stay immutable during the run.

use nagi_local_ai_channel::{Failure, Terminal, MAX_ANSWER_BYTES};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread::{self, JoinHandle};

const MODEL_LOCK: &str = include_str!("../../../third_party/models.lock");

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

    pub fn verify(executable: PathBuf, model: PathBuf) -> io::Result<Self> {
        if !cfg!(target_os = "linux") {
            return Err(io::ErrorKind::Unsupported.into());
        }
        let executable = fs::canonicalize(executable)?;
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
        let input = thread::spawn(move || stdin.write_all(prompt.as_bytes()));
        let output = thread::spawn(move || {
            let mut bytes = Vec::new();
            stdout
                .take(MAX_ANSWER_BYTES as u64 + 1)
                .read_to_end(&mut bytes)?;
            Ok(bytes)
        });
        Ok(Inference {
            child,
            input: Some(input),
            output: Some(output),
        })
    }
}

pub struct Inference {
    child: Child,
    input: Option<JoinHandle<io::Result<()>>>,
    output: Option<JoinHandle<io::Result<Vec<u8>>>>,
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
        let Some(status) = self.child.try_wait()? else {
            return Ok(None);
        };
        let input = self.join_input();
        let output = self.join_output()?;
        let reply = if output.len() > MAX_ANSWER_BYTES {
            Terminal::Failed(Failure::OutputTooLarge)
        } else if !status.success() || input.is_err() {
            eprintln!(
                "completion child status: {status}; input delivered: {}",
                input.is_ok()
            );
            Terminal::Failed(Failure::EngineExited)
        } else {
            match String::from_utf8(output) {
                Ok(text) if !text.trim().is_empty() => Terminal::Answer(text),
                _ => {
                    eprintln!("completion child returned no usable text");
                    Terminal::Failed(Failure::EngineExited)
                }
            }
        };
        Ok(Some(reply))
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
            self.join_output()?;
        }
        Ok(())
    }
}

impl Drop for Inference {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}
