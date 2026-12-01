use std::cell::RefCell;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc::{Sender, channel};
use std::thread;

use anyhow::{Context, Result, bail};

pub mod checkout;
pub mod log;
pub mod refs;
pub mod rewrite;
pub mod show;

pub use checkout::{
    CheckoutPlan, commits_dropped_by_reset, plan_checkout, reset_question, run_checkout,
};
pub use log::{Commit, CommitStream, Person};
pub use refs::{Head, Ref, RefBadge, RefKind, Refs, read_refs, ref_badges};
pub use rewrite::{
    RebaseOutcome, ResetMode, abort_rebase, changed_files, commits_leaving, rebase_in_progress,
    rebase_onto, reset_mode_question, reset_to,
};
pub use show::{ChangedFile, Detail, read_detail};

pub struct Repo {
    pub root: PathBuf,
}

impl Repo {
    pub fn discover(start: &Path) -> Result<Repo> {
        let root = git_output(start, &["rev-parse", "--show-toplevel"])
            .with_context(|| format!("{} is not inside a git repository", start.display()))?;
        Ok(Repo {
            root: PathBuf::from(root.trim()),
        })
    }

    pub fn run(&self, args: &[&str]) -> Result<String> {
        git_output(&self.root, args)
    }

    pub fn exec(&self, args: &[&str]) -> Result<String> {
        let output = streamed_output(&mut command(&self.root, args), args)
            .context("cannot run git, is it installed?")?;
        checked(args, output)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ConsoleEvent {
    Started(String),
    Line { text: String, transient: bool },
    Finished { succeeded: bool },
}

type Sink = Box<dyn Fn(ConsoleEvent)>;

thread_local! {
    static SINK: RefCell<Option<Sink>> = const { RefCell::new(None) };
}

pub fn stream<T>(sink: impl Fn(ConsoleEvent) + 'static, operation: impl FnOnce() -> T) -> T {
    SINK.with(|current| *current.borrow_mut() = Some(Box::new(sink)));
    let result = operation();
    SINK.with(|current| current.borrow_mut().take());
    result
}

fn emit(event: ConsoleEvent) {
    SINK.with(|current| {
        if let Some(sink) = current.borrow().as_ref() {
            sink(event);
        }
    });
}

fn streaming() -> bool {
    SINK.with(|current| current.borrow().is_some())
}

pub fn streamed_output(command: &mut Command, args: &[&str]) -> std::io::Result<Output> {
    if !streaming() {
        return command.output();
    }
    emit(ConsoleEvent::Started(format!("git {}", args.join(" "))));
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let (pieces, received) = channel();
    let (stdout, stderr) = thread::scope(|scope| {
        let stdout = child.stdout.take().map(|pipe| {
            let pieces = pieces.clone();
            scope.spawn(move || forward_lines(pipe, &pieces))
        });
        let stderr = child.stderr.take().map(|pipe| {
            let pieces = pieces.clone();
            scope.spawn(move || forward_lines(pipe, &pieces))
        });
        drop(pieces);
        for (text, transient) in received {
            emit(ConsoleEvent::Line { text, transient });
        }
        let collected = |reader: Option<thread::ScopedJoinHandle<Vec<u8>>>| {
            reader
                .and_then(|reader| reader.join().ok())
                .unwrap_or_default()
        };
        (collected(stdout), collected(stderr))
    });
    let status = child.wait()?;
    emit(ConsoleEvent::Finished {
        succeeded: status.success(),
    });
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

fn forward_lines(mut pipe: impl Read, pieces: &Sender<(String, bool)>) -> Vec<u8> {
    let mut everything = Vec::new();
    let mut line = Vec::new();
    let mut chunk = [0u8; 4096];
    while let Ok(read) = pipe.read(&mut chunk) {
        if read == 0 {
            break;
        }
        everything.extend_from_slice(&chunk[..read]);
        for byte in &chunk[..read] {
            if *byte != b'\n' && *byte != b'\r' {
                line.push(*byte);
                continue;
            }
            if !line.is_empty() {
                let text = String::from_utf8_lossy(&line).into_owned();
                let _ = pieces.send((text, *byte == b'\r'));
                line.clear();
            }
        }
    }
    if !line.is_empty() {
        let _ = pieces.send((String::from_utf8_lossy(&line).into_owned(), false));
    }
    everything
}

pub fn command(dir: &Path, args: &[&str]) -> Command {
    let mut git = Command::new("git");
    git.arg("-C").arg(dir).args(args).env("LC_ALL", "C");
    git
}

fn git_output(dir: &Path, args: &[&str]) -> Result<String> {
    let output = command(dir, args)
        .output()
        .context("cannot run git, is it installed?")?;
    checked(args, output)
}

fn checked(args: &[&str], output: Output) -> Result<String> {
    if !output.status.success() {
        bail!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn init_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        let status = Command::new("git")
            .arg("init")
            .arg("-q")
            .arg(dir.path())
            .status()
            .expect("git init");
        assert!(status.success());
        dir
    }

    #[test]
    fn discover_finds_repository_root_from_subdirectory() {
        let dir = init_repo();
        let nested = dir.path().join("a/b");
        std::fs::create_dir_all(&nested).expect("mkdir");
        let repo = Repo::discover(&nested).expect("discover");
        assert_eq!(
            repo.root.canonicalize().unwrap(),
            dir.path().canonicalize().unwrap()
        );
    }

    #[test]
    fn discover_fails_outside_a_repository() {
        let dir = tempfile::tempdir().expect("tempdir");
        let outside = dir.path().join("plain");
        std::fs::create_dir_all(&outside).expect("mkdir");
        let ceiling = dir.path().to_string_lossy().to_string();
        unsafe { std::env::set_var("GIT_CEILING_DIRECTORIES", ceiling) };
        assert!(Repo::discover(&outside).is_err());
    }

    #[test]
    fn run_returns_stdout_and_reports_failures() {
        let dir = init_repo();
        let repo = Repo {
            root: dir.path().to_path_buf(),
        };
        assert!(
            repo.run(&["rev-parse", "--is-inside-work-tree"])
                .expect("run")
                .trim()
                == "true"
        );
        assert!(repo.run(&["rev-parse", "--verify", "missing-ref"]).is_err());
    }
}
