//! GitHub, through the `gh` CLI: it owns authentication, so `p` never sees a token.

use anyhow::{Context, Result, bail};
use std::{path::Path, process::Command};

fn gh(args: &[&str]) -> Result<String> {
    let out = Command::new("gh")
        .args(args)
        .output()
        .context("failed to run gh; install the GitHub CLI")?;
    if !out.status.success() {
        bail!(
            "gh {} failed: {}",
            args.first().copied().unwrap_or_default(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8(out.stdout)?.trim_end().to_string())
}

/// Whether `gh` is installed and logged in (checked locally, no network).
pub fn logged_in() -> bool {
    Command::new("gh")
        .args(["auth", "token"])
        .output()
        .is_ok_and(|o| o.status.success())
}

pub fn login() -> Result<String> {
    gh(&["api", "user", "--jq", ".login"])
}

/// Every repository the user owns, collaborates on, or sees through an org.
pub fn user_repos() -> Result<Vec<String>> {
    let out = gh(&[
        "api",
        "--paginate",
        "/user/repos?affiliation=owner,collaborator,organization_member&per_page=100",
        "--jq",
        ".[].full_name",
    ])?;
    Ok(out.lines().map(str::to_string).collect())
}

pub fn clone(full_name: &str, target: &Path) -> Result<()> {
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let status = Command::new("gh")
        .args(["repo", "clone", full_name])
        .arg(target)
        .status()
        .context("failed to run gh")?;
    if !status.success() {
        bail!("could not clone {full_name}");
    }
    Ok(())
}

pub fn create_private(full_name: &str, description: Option<&str>) -> Result<()> {
    let mut args = vec!["repo", "create", full_name, "--private"];
    if let Some(d) = description {
        args.extend(["--description", d]);
    }
    gh(&args).map(drop)
}

pub fn rename(full_name: &str, new_name: &str) -> Result<()> {
    gh(&["repo", "rename", new_name, "--repo", full_name, "--yes"]).map(drop)
}

/// A pull request whose head is `branch`.
pub struct PullRequest {
    pub number: u64,
    pub state: String,
    pub head: String,
}

pub fn pull_requests(full_name: &str, branch: &str) -> Result<Vec<PullRequest>> {
    let out = gh(&[
        "pr",
        "list",
        "--repo",
        full_name,
        "--head",
        branch,
        "--state",
        "all",
        "--json",
        "number,state,headRefOid",
        "--jq",
        r#".[] | "\(.number)\t\(.state)\t\(.headRefOid)""#,
    ])?;
    Ok(out
        .lines()
        .filter_map(|line| {
            let mut parts = line.split('\t');
            Some(PullRequest {
                number: parts.next()?.parse().ok()?,
                state: parts.next()?.to_string(),
                head: parts.next()?.to_string(),
            })
        })
        .collect())
}

/// Whether `commit` is part of `head`'s history on GitHub (false if GitHub
/// has never seen `commit`).
pub fn contains(full_name: &str, head: &str, commit: &str) -> bool {
    commit == head
        || gh(&[
            "api",
            &format!("repos/{full_name}/compare/{commit}...{head}"),
            "--jq",
            ".status",
        ])
        .is_ok_and(|s| s == "ahead" || s == "identical")
}
