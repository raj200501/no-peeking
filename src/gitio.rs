//! Thin wrapper around git plumbing commands.
//!
//! Every call goes through [`Git::command`], which pins the environment so
//! that the result depends only on the repository on disk: replace refs are
//! ignored, missing objects are never fetched, nothing takes a lock or prompts.
//! Output is consumed as a stream, one line or one object at a time.

use std::ffi::OsString;
use std::fmt;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// A git object id (SHA-1 or SHA-256) in binary form.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Oid {
    len: u8,
    bytes: [u8; 32],
}

impl Oid {
    pub fn parse(hex: &[u8]) -> Option<Oid> {
        if hex.len() != 40 && hex.len() != 64 {
            return None;
        }
        let mut bytes = [0u8; 32];
        for (i, pair) in hex.chunks(2).enumerate() {
            let hi = (pair[0] as char).to_digit(16)?;
            let lo = (pair[1] as char).to_digit(16)?;
            bytes[i] = (hi * 16 + lo) as u8;
        }
        Some(Oid {
            len: (hex.len() / 2) as u8,
            bytes,
        })
    }

    pub fn hex(&self) -> String {
        let mut out = String::with_capacity(self.len as usize * 2);
        for byte in &self.bytes[..self.len as usize] {
            out.push_str(&format!("{byte:02x}"));
        }
        out
    }
}

impl fmt::Debug for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.hex())
    }
}

impl fmt::Display for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.hex())
    }
}

#[derive(Debug)]
pub struct GitError {
    pub args: String,
    pub message: String,
}

impl fmt::Display for GitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "git {}: {}", self.args, self.message)
    }
}

impl std::error::Error for GitError {}

impl From<GitError> for String {
    fn from(err: GitError) -> String {
        err.to_string()
    }
}

/// Pin the environment of a git invocation.
pub fn harden(cmd: &mut Command) {
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_NAMESPACE",
        "GIT_COMMON_DIR",
    ] {
        cmd.env_remove(key);
    }
    cmd.env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_PAGER", "cat")
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_COUNT", "3")
        .env("GIT_CONFIG_KEY_0", "safe.directory")
        .env("GIT_CONFIG_VALUE_0", "*")
        .env("GIT_CONFIG_KEY_1", "core.fsmonitor")
        .env("GIT_CONFIG_VALUE_1", "false")
        .env("GIT_CONFIG_KEY_2", "gc.auto")
        .env("GIT_CONFIG_VALUE_2", "0");
}

/// A repository addressed either by a directory (`git -C dir`) or by its git
/// directory (`git --git-dir=dir`), the latter for stores without a work tree.
#[derive(Debug, Clone)]
pub struct Git {
    dir: PathBuf,
    bare: bool,
}

impl Git {
    pub fn new(dir: impl Into<PathBuf>) -> Git {
        Git {
            dir: dir.into(),
            bare: false,
        }
    }

    pub fn git_dir(dir: impl Into<PathBuf>) -> Git {
        Git {
            dir: dir.into(),
            bare: true,
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The arguments a reviewer would type to address this repository.
    pub fn display_prefix(&self) -> String {
        if self.bare {
            format!(
                "git --git-dir={}",
                crate::util::shell_quote(&self.dir.to_string_lossy())
            )
        } else {
            format!(
                "git -C {}",
                crate::util::shell_quote(&self.dir.to_string_lossy())
            )
        }
    }

    pub fn command(&self) -> Command {
        let mut cmd = Command::new("git");
        if self.bare {
            let mut arg = OsString::from("--git-dir=");
            arg.push(&self.dir);
            cmd.arg(arg);
        } else {
            cmd.arg("-C").arg(&self.dir);
        }
        harden(&mut cmd);
        cmd
    }

    fn error(args: &[&str], message: impl Into<String>) -> GitError {
        GitError {
            args: args.join(" "),
            message: message.into(),
        }
    }

    /// Run to completion and return stdout; a non-zero exit is an error.
    pub fn run(&self, args: &[&str]) -> Result<Vec<u8>, GitError> {
        let output = self
            .command()
            .args(args)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| Self::error(args, format!("cannot run git: {e}")))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(Self::error(args, stderr.trim().to_string()));
        }
        Ok(output.stdout)
    }

    /// Like [`Git::run`], with the payload written to stdin.
    pub fn run_input(&self, args: &[&str], input: &[u8]) -> Result<Vec<u8>, GitError> {
        let mut child = self
            .command()
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| Self::error(args, format!("cannot run git: {e}")))?;
        let mut stdin = child.stdin.take().expect("stdin is piped");
        let payload = input.to_vec();
        let writer = std::thread::spawn(move || {
            let _ = stdin.write_all(&payload);
        });
        let output = child
            .wait_with_output()
            .map_err(|e| Self::error(args, e.to_string()))?;
        let _ = writer.join();
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(Self::error(args, stderr.trim().to_string()));
        }
        Ok(output.stdout)
    }

    /// Trimmed stdout when the command succeeds and prints something.
    pub fn text(&self, args: &[&str]) -> Option<String> {
        let out = self.run(args).ok()?;
        let text = String::from_utf8_lossy(&out).trim().to_string();
        if text.is_empty() {
            None
        } else {
            Some(text)
        }
    }

    /// True when the directory is the top of a work tree (it has its own
    /// `.git` entry) or, for a store addressed by its git directory, when git
    /// can open it. A directory that merely sits inside some other
    /// repository does not count: its parent's history is not its own.
    pub fn is_repo(&self) -> bool {
        (self.bare || self.dir.join(".git").exists())
            && self.run(&["rev-parse", "--git-dir"]).is_ok()
    }

    /// Stream stdout line by line. `input`, when given, is fed to stdin from
    /// a separate thread so that neither side can block the other.
    pub fn lines<F>(
        &self,
        args: &[&str],
        input: Option<Vec<u8>>,
        mut each: F,
    ) -> Result<(), GitError>
    where
        F: FnMut(&[u8]),
    {
        self.lines_until(args, input, |line| {
            each(line);
            true
        })
    }

    /// Like `lines`, but the command is stopped as soon as `each` returns
    /// false: the caller has what it was looking for, and the rest of a long
    /// walk is not worth waiting for.
    pub fn lines_until<F>(
        &self,
        args: &[&str],
        input: Option<Vec<u8>>,
        mut each: F,
    ) -> Result<(), GitError>
    where
        F: FnMut(&[u8]) -> bool,
    {
        let mut child = self
            .command()
            .args(args)
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| Self::error(args, format!("cannot run git: {e}")))?;
        let writer = input.map(|payload| {
            let mut stdin = child.stdin.take().expect("stdin is piped");
            std::thread::spawn(move || {
                let _ = stdin.write_all(&payload);
            })
        });
        let stdout = child.stdout.take().expect("stdout is piped");
        let mut reader = BufReader::with_capacity(1 << 16, stdout);
        let mut line = Vec::with_capacity(256);
        let mut stopped = false;
        loop {
            line.clear();
            let read = match reader.read_until(b'\n', &mut line) {
                Ok(read) => read,
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(Self::error(args, e.to_string()));
                }
            };
            if read == 0 {
                break;
            }
            if line.last() == Some(&b'\n') {
                line.pop();
            }
            if !each(&line) {
                stopped = true;
                break;
            }
        }
        if stopped {
            drop(reader);
            let _ = child.kill();
        }
        if let Some(handle) = writer {
            let _ = handle.join();
        }
        let status = child.wait().map_err(|e| Self::error(args, e.to_string()))?;
        if !stopped && !status.success() {
            return Err(Self::error(args, format!("exited with {status}")));
        }
        Ok(())
    }

    /// Stream object contents through one `cat-file --batch` process.
    ///
    /// Objects larger than `max_size` are skipped without being buffered;
    /// missing objects are skipped silently.
    pub fn cat_batch<F>(&self, ids: Vec<Oid>, max_size: u64, mut each: F) -> Result<(), GitError>
    where
        F: FnMut(&Oid, &[u8], &[u8]),
    {
        let args = ["cat-file", "--batch"];
        if ids.is_empty() {
            return Ok(());
        }
        let mut child = self
            .command()
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| Self::error(&args, format!("cannot run git: {e}")))?;
        let stdin = child.stdin.take().expect("stdin is piped");
        let writer = std::thread::spawn(move || {
            let mut out = BufWriter::new(stdin);
            for id in ids {
                if writeln!(out, "{}", id.hex()).is_err() {
                    break;
                }
            }
            let _ = out.flush();
        });
        let stdout = child.stdout.take().expect("stdout is piped");
        let mut reader = BufReader::with_capacity(1 << 16, stdout);
        let mut header = Vec::with_capacity(128);
        let mut data: Vec<u8> = Vec::new();
        let io_err = |e: io::Error| Self::error(&args, e.to_string());
        loop {
            header.clear();
            if reader.read_until(b'\n', &mut header).map_err(io_err)? == 0 {
                break;
            }
            let text = &header[..header.len().saturating_sub(1)];
            let mut parts = text.split(|b| *b == b' ');
            let (Some(id), Some(kind)) = (parts.next(), parts.next()) else {
                continue;
            };
            let Some(size) = parts
                .next()
                .and_then(|s| std::str::from_utf8(s).ok())
                .and_then(|s| s.parse::<u64>().ok())
            else {
                continue; // "<id> missing"
            };
            if size > max_size {
                io::copy(&mut reader.by_ref().take(size + 1), &mut io::sink()).map_err(io_err)?;
                continue;
            }
            data.resize(size as usize, 0);
            reader.read_exact(&mut data).map_err(io_err)?;
            let mut newline = [0u8; 1];
            reader.read_exact(&mut newline).map_err(io_err)?;
            if let Some(oid) = Oid::parse(id) {
                each(&oid, kind, &data);
            }
        }
        let _ = writer.join();
        let _ = child.wait();
        Ok(())
    }

    /// Object id git would give `content` as a blob in this repository.
    pub fn hash_object(&self, content: &[u8]) -> Option<String> {
        let out = self
            .run_input(&["hash-object", "-t", "blob", "--stdin"], content)
            .ok()?;
        let id = String::from_utf8_lossy(&out).trim().to_string();
        Oid::parse(id.as_bytes()).map(|_| id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oid_round_trip() {
        let hex = "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391";
        let oid = Oid::parse(hex.as_bytes()).unwrap();
        assert_eq!(oid.hex(), hex);
        assert!(Oid::parse(b"e69de29").is_none());
        assert!(Oid::parse(b"zz9de29bb2d1d6434b8b29ae775ad8c2e48c5391").is_none());
        let long = "a".repeat(64);
        assert_eq!(Oid::parse(long.as_bytes()).unwrap().hex(), long);
    }

    #[test]
    fn hash_object_matches_known_empty_blob() {
        let tmp = crate::util::TempDir::new("gitio").unwrap();
        let git = Git::new(tmp.path());
        assert_eq!(
            git.hash_object(b"").as_deref(),
            Some("e69de29bb2d1d6434b8b29ae775ad8c2e48c5391")
        );
        assert!(!git.is_repo());
    }

    #[test]
    fn a_stream_can_be_stopped_before_the_command_ends() {
        let tmp = crate::util::TempDir::new("gitio-until").unwrap();
        let git = Git::new(tmp.path());
        git.run(&["init", "-q"]).unwrap();
        for subject in ["one", "two", "three"] {
            git.run(&[
                "-c",
                "user.name=Dev",
                "-c",
                "user.email=dev@example.com",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                subject,
            ])
            .unwrap();
        }
        let mut all: Vec<Vec<u8>> = Vec::new();
        git.lines(&["log", "--format=%s"], None, |line| {
            all.push(line.to_vec())
        })
        .unwrap();
        assert_eq!(all, [b"three".to_vec(), b"two".to_vec(), b"one".to_vec()]);

        // Stopping after the first line is not a failure of the command.
        let mut seen: Vec<Vec<u8>> = Vec::new();
        let stopped = git.lines_until(&["log", "--format=%s"], None, |line| {
            seen.push(line.to_vec());
            false
        });
        assert!(stopped.is_ok());
        assert_eq!(seen, [b"three".to_vec()]);

        // A command that fails by itself is still an error.
        let failed = git.lines_until(&["log", "no-such-revision"], None, |_| true);
        assert!(failed.is_err());
    }
}
