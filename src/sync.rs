use std::path::PathBuf;
use std::process::Stdio;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};

use crate::git::{ConsoleEvent, Repo, stream, streamed_output};

#[derive(Clone, Debug, PartialEq)]
pub enum SyncEvent {
    Fetching,
    Fetched { error: Option<String> },
    Pushing { force: bool },
    Pushed { force: bool, error: Option<String> },
    Console(ConsoleEvent),
    Changed,
}

pub enum SyncCommand {
    FetchNow,
    Push { force: bool },
    Rebaseline,
}

pub fn fetch_all(repo: &Repo) -> Result<()> {
    run_remote(
        repo,
        &["fetch", "--all", "--prune", "--progress"],
        "git fetch failed",
    )
}

pub fn push(repo: &Repo, force: bool) -> Result<()> {
    let Ok(branch) = repo.run(&["symbolic-ref", "--short", "-q", "HEAD"]) else {
        bail!("HEAD is detached, there is no branch to push");
    };
    let branch = branch.trim().to_string();
    let mut args = vec!["push".to_string(), "--progress".to_string()];
    if force {
        args.push("--force-with-lease".to_string());
    }
    let has_upstream = repo
        .run(&["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"])
        .is_ok();
    if !has_upstream {
        args.extend(["--set-upstream".to_string(), push_remote(repo)?, branch]);
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    run_remote(repo, &args, "git push failed")
}

fn push_remote(repo: &Repo) -> Result<String> {
    if let Ok(remote) = repo.run(&["config", "--get", "remote.pushDefault"]) {
        return Ok(remote.trim().to_string());
    }
    let remotes = repo.run(&["remote"])?;
    let names: Vec<&str> = remotes
        .lines()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect();
    match names
        .iter()
        .find(|name| **name == "origin")
        .or(names.first())
    {
        Some(name) => Ok(name.to_string()),
        None => bail!("no remote to push to"),
    }
}

fn run_remote(repo: &Repo, args: &[&str], fallback: &str) -> Result<()> {
    let ssh = repo
        .run(&["config", "--get", "core.sshCommand"])
        .map(|command| command.trim().to_string())
        .unwrap_or_else(|_| "ssh".to_string());
    let output = streamed_output(
        crate::git::command(&repo.root, args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_SSH_COMMAND", format!("{ssh} -o BatchMode=yes"))
            .stdin(Stdio::null()),
        args,
    )?;
    if output.status.success() {
        return Ok(());
    }
    bail!(
        "{}",
        error_line(&String::from_utf8_lossy(&output.stderr), fallback)
    )
}

pub fn error_line(stderr: &str, fallback: &str) -> String {
    let lines: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let line = lines
        .iter()
        .find(|line| line.starts_with('!'))
        .or_else(|| {
            lines
                .iter()
                .find(|line| line.starts_with("error:") || line.starts_with("fatal:"))
        })
        .or(lines.first())
        .copied()
        .unwrap_or(fallback);
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn signature(repo: &Repo) -> String {
    let refs = repo
        .run(&["for-each-ref", "--format=%(refname) %(objectname)"])
        .unwrap_or_default();
    let head = repo.run(&["rev-parse", "HEAD"]).unwrap_or_default();
    let branch = repo
        .run(&["symbolic-ref", "-q", "HEAD"])
        .unwrap_or_default();
    format!("{refs}\n{head}{branch}")
}

pub fn fetch_due(last_fetch: Option<Instant>, now: Instant, interval: Duration) -> bool {
    last_fetch.is_none_or(|last| now.duration_since(last) >= interval)
}

fn console(events: &Sender<SyncEvent>) -> impl Fn(ConsoleEvent) + 'static {
    let events = events.clone();
    move |event| {
        let _ = events.send(SyncEvent::Console(event));
    }
}

pub struct SyncWorker {
    pub commands: Sender<SyncCommand>,
    pub events: Receiver<SyncEvent>,
}

impl SyncWorker {
    pub fn start(repo_root: PathBuf, poll: Duration, fetch_interval: Duration) -> SyncWorker {
        let (commands, command_receiver) = channel();
        let (event_sender, events) = channel();
        thread::spawn(move || {
            let repo = Repo { root: repo_root };
            let mut baseline = signature(&repo);
            let mut last_fetch: Option<Instant> = None;
            loop {
                let fetch_now = match command_receiver.recv_timeout(poll) {
                    Ok(SyncCommand::FetchNow) => true,
                    Ok(SyncCommand::Push { force }) => {
                        if event_sender.send(SyncEvent::Pushing { force }).is_err() {
                            return;
                        }
                        let outcome = stream(console(&event_sender), || push(&repo, force));
                        let error = outcome.err().map(|error| format!("{error:#}"));
                        if event_sender
                            .send(SyncEvent::Pushed { force, error })
                            .is_err()
                        {
                            return;
                        }
                        false
                    }
                    Ok(SyncCommand::Rebaseline) => {
                        baseline = signature(&repo);
                        continue;
                    }
                    Err(RecvTimeoutError::Timeout) => false,
                    Err(RecvTimeoutError::Disconnected) => return,
                };
                if fetch_now || fetch_due(last_fetch, Instant::now(), fetch_interval) {
                    if event_sender.send(SyncEvent::Fetching).is_err() {
                        return;
                    }
                    let outcome = if fetch_now {
                        stream(console(&event_sender), || fetch_all(&repo))
                    } else {
                        fetch_all(&repo)
                    };
                    let error = outcome.err().map(|error| format!("{error:#}"));
                    last_fetch = Some(Instant::now());
                    if event_sender.send(SyncEvent::Fetched { error }).is_err() {
                        return;
                    }
                }
                let current = signature(&repo);
                if current != baseline {
                    baseline = current;
                    if event_sender.send(SyncEvent::Changed).is_err() {
                        return;
                    }
                }
            }
        });
        SyncWorker { commands, events }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fetch_is_due_at_start_and_after_the_interval() {
        let now = Instant::now();
        let minute = Duration::from_secs(60);
        assert!(fetch_due(None, now, minute));
        assert!(!fetch_due(Some(now - Duration::from_secs(30)), now, minute));
        assert!(fetch_due(Some(now - Duration::from_secs(61)), now, minute));
    }

    #[test]
    fn a_rejected_push_reports_the_rejection_line() {
        let stderr = "To github.com:owner/repo.git\n ! [rejected]        main -> main (fetch first)\nerror: failed to push some refs to 'github.com:owner/repo.git'\n";
        assert_eq!(
            error_line(stderr, "git push failed"),
            "! [rejected] main -> main (fetch first)"
        );
    }

    #[test]
    fn a_fatal_error_is_reported_before_the_hints() {
        let stderr = "fatal: unable to access remote\nhint: check your network\n";
        assert_eq!(error_line(stderr, "x"), "fatal: unable to access remote");
        assert_eq!(error_line("", "git push failed"), "git push failed");
    }
}
