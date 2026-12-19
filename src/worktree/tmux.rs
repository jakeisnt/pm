//! One tmux session per branch workspace: a window per repository, an
//! `agent` window running the configured agent, and a `term` window, the
//! last two rooted at the workspace so they see every repository.

use crate::ui;
use anyhow::{Result, bail};
use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
};

fn tmux(args: &[&str]) -> Result<String> {
    let out = Command::new("tmux").args(args).output()?;
    if !out.status.success() {
        bail!(
            "tmux {} failed: {}",
            args.first().copied().unwrap_or_default(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn available() -> bool {
    Command::new("tmux")
        .arg("-V")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// tmux reserves `.` and `:` in target names.
pub fn session_name(branch: &str) -> String {
    branch.replace(['.', ':'], "_")
}

/// Open (creating or topping up) the session for `branch`, then attach to it.
pub fn open(branch: &str, repos: &[(String, PathBuf)], root: &Path, agent: &str) -> Result<()> {
    let name = session_name(branch);
    let session = format!("={name}");
    let target = format!("={name}:");
    let s = |p: &Path| p.to_string_lossy().into_owned();

    let (existing, created) = match tmux(&["list-windows", "-t", &session, "-F", "#{window_name}"])
    {
        Ok(out) => (out.lines().map(str::to_string).collect::<Vec<_>>(), false),
        Err(_) => {
            let (first, path) = &repos[0];
            tmux(&[
                "new-session",
                "-d",
                "-s",
                &name,
                "-n",
                first,
                "-c",
                &s(path),
            ])?;
            (vec![first.clone()], true)
        }
    };
    for (repo, path) in repos {
        if !existing.contains(repo) {
            tmux(&[
                "new-window",
                "-d",
                "-t",
                &target,
                "-n",
                repo,
                "-c",
                &s(path),
            ])?;
        }
    }
    if created {
        let id = tmux(&[
            "new-window",
            "-d",
            "-P",
            "-F",
            "#{window_id}",
            "-t",
            &target,
            "-n",
            "agent",
            "-c",
            &s(root),
        ])?;
        tmux(&["send-keys", "-t", &id, agent, "Enter"])?;
        tmux(&[
            "new-window",
            "-d",
            "-t",
            &target,
            "-n",
            "term",
            "-c",
            &s(root),
        ])?;
    }

    if env::var_os("TMUX").is_some() {
        tmux(&["switch-client", "-t", &session]).map(drop)
    } else if ui::can_prompt_interactively() {
        Command::new("tmux")
            .args(["attach-session", "-t", &session])
            .status()?;
        Ok(())
    } else {
        ui::info(&format!("tmux session ready: tmux attach -t {name}"));
        Ok(())
    }
}

pub fn kill(branch: &str) {
    let _ = tmux(&["kill-session", "-t", &format!("={}", session_name(branch))]);
}
