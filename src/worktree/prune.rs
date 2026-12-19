//! `p wt prune`: remove linked worktrees whose pull request is merged or
//! closed. Anything uncertain is kept: locked, in use, dirty, no PR, an open
//! PR, commits the PR doesn't have, or ignored files that would be lost.
//! Branches are always kept.

use super::{Repo, Worktree, remove_worktree, workspaces};
use crate::{git, github, ui, ui::tildify};
use anyhow::Result;
use colored::Colorize;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// Ignored files that tools regenerate, so losing them is fine.
const GENERATED: &[&str] = &[
    ".DS_Store",
    ".cache",
    ".direnv",
    ".eslintcache",
    ".next",
    ".turbo",
    "coverage",
    "dist",
    "node_modules",
    "target",
];

#[derive(Default)]
struct Facts {
    branch: Option<String>,
    locked: bool,
    in_use: bool,
    dirty: bool,
    local_files: Vec<String>,
    /// (number, state, contains our HEAD)
    pull_requests: Vec<(u64, String, bool)>,
}

/// Decide whether a worktree is finished; `Ok` means remove.
fn decide(f: &Facts) -> Result<String, String> {
    if f.locked {
        return Err("locked".into());
    }
    if f.in_use {
        return Err("in use by a running process".into());
    }
    if f.dirty {
        return Err("uncommitted changes".into());
    }
    if f.branch.is_none() {
        return Err("no branch".into());
    }
    if let Some((n, ..)) = f.pull_requests.iter().find(|(_, s, _)| s == "OPEN") {
        return Err(format!("PR #{n} is open"));
    }
    if f.pull_requests.is_empty() {
        return Err("no PR".into());
    }
    let Some((n, state, _)) = f.pull_requests.iter().find(|(.., has)| *has) else {
        return Err("has commits that aren't in its PR".into());
    };
    if !f.local_files.is_empty() {
        return Err(format!("local files: {}", f.local_files.join(", ")));
    }
    Ok(format!("PR #{n} {}", state.to_lowercase()))
}

pub fn prune(dry_run: bool, yes: bool) -> Result<()> {
    // Every repository with a workspace, plus the one we're in.
    let mut repos: BTreeMap<PathBuf, Repo> = BTreeMap::new();
    let dirs = workspaces().into_iter().flat_map(|ws| ws.worktrees);
    for dir in dirs.chain(std::env::current_dir().ok()) {
        if let Ok(repo) = Repo::at(&dir) {
            repos.entry(repo.primary.path.clone()).or_insert(repo);
        }
    }
    let cwds = process_cwds();
    let candidates: Vec<(&Repo, &Worktree)> = repos
        .values()
        .flat_map(|r| r.worktrees.iter().map(move |w| (r, w)))
        .filter(|(r, w)| !r.is_primary(w) && w.path.exists())
        .collect();
    if candidates.is_empty() {
        ui::info("no linked worktrees");
        return Ok(());
    }
    ui::progress(&format!(
        "checking {} worktrees and their PRs",
        candidates.len()
    ));
    let decisions: Vec<Result<String, String>> = std::thread::scope(|scope| {
        let handles: Vec<_> = candidates
            .iter()
            .map(|(repo, wt)| scope.spawn(|| facts(repo, wt, &cwds).map(|f| decide(&f))))
            .collect();
        handles
            .into_iter()
            .map(|h| match h.join() {
                Ok(Ok(decision)) => decision,
                Ok(Err(e)) => Err(format!("could not check: {e}")),
                Err(_) => Err("could not check".into()),
            })
            .collect()
    });

    let mut remove = Vec::new();
    for ((repo, wt), decision) in candidates.iter().zip(&decisions) {
        let (mark, why) = match decision {
            Ok(why) => {
                remove.push((repo, wt));
                ("remove".red(), why)
            }
            Err(why) => ("keep".dimmed(), why),
        };
        println!("{mark:>6}  {}  {}", tildify(&wt.path), why.dimmed());
    }
    if remove.is_empty() {
        ui::info("nothing to prune");
        return Ok(());
    }
    if dry_run {
        return Ok(());
    }
    let prompt = format!("Remove {} worktrees? Branches are kept.", remove.len());
    if !yes && !(ui::can_prompt_interactively() && ui::confirm_yes_no(&prompt, false)?) {
        return Ok(());
    }
    for (repo, wt) in remove {
        // Without --force, git itself refuses if the worktree changed since.
        match remove_worktree(&repo.primary.path, &wt.path, false) {
            Ok(()) => ui::success(&format!("removed {}", tildify(&wt.path))),
            Err(e) => ui::warn(&format!("{e:#}")),
        }
    }
    Ok(())
}

fn facts(repo: &Repo, wt: &Worktree, cwds: &[PathBuf]) -> Result<Facts> {
    let real = wt.path.canonicalize()?;
    let mut f = Facts {
        branch: wt.branch.clone(),
        locked: wt.locked,
        in_use: cwds.iter().any(|c| c.starts_with(&real)),
        dirty: !git::is_clean(&wt.path)?,
        local_files: local_files(&wt.path, &repo.primary.path)?,
        ..Facts::default()
    };
    if f.locked || f.in_use || f.dirty {
        return Ok(f);
    }
    let (Some(branch), Some(full_name)) = (&f.branch, git::github_full_name(&repo.primary.path))
    else {
        return Ok(f);
    };
    let head = git::output(&wt.path, &["rev-parse", "HEAD"])?;
    let prs = github::pull_requests(&full_name, branch)?;
    let open = prs.iter().any(|pr| pr.state == "OPEN");
    f.pull_requests = prs
        .into_iter()
        .map(|pr| {
            let has = !open && github::contains(&full_name, &pr.head, &head);
            (pr.number, pr.state, has)
        })
        .collect();
    Ok(f)
}

/// Ignored files that are neither regenerated nor copies of the primary's.
fn local_files(wt: &Path, primary: &Path) -> Result<Vec<String>> {
    let status = git::output(wt, &["status", "--porcelain", "--ignored", "-z"])?;
    Ok(status
        .split('\0')
        .filter_map(|l| l.strip_prefix("!! "))
        .map(|f| f.trim_end_matches('/'))
        .filter(|f| {
            let name = Path::new(f)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            !GENERATED.contains(&name.as_ref()) && !name.ends_with(".tsbuildinfo")
        })
        .filter(|f| {
            let (ours, theirs) = (wt.join(f), primary.join(f));
            !ours.is_symlink()
                && !(ours.is_file()
                    && theirs.is_file()
                    && fs::read(&ours).ok() == fs::read(&theirs).ok())
        })
        .map(str::to_string)
        .collect())
}

/// Working directories of running processes (to spare worktrees in use).
fn process_cwds() -> Vec<PathBuf> {
    if let Ok(procs) = fs::read_dir("/proc") {
        return procs
            .flatten()
            .filter_map(|p| fs::read_link(p.path().join("cwd")).ok())
            .collect();
    }
    // macOS: no /proc. lsof exits 1 when some processes can't be inspected.
    Command::new("lsof")
        .args(["-w", "-d", "cwd", "-Fn"])
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter_map(|l| l.strip_prefix('n'))
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finished() -> Facts {
        Facts {
            branch: Some("feat".into()),
            pull_requests: vec![(7, "MERGED".into(), true)],
            ..Facts::default()
        }
    }

    #[test]
    fn removes_only_when_certain() {
        assert_eq!(decide(&finished()), Ok("PR #7 merged".into()));
        let keep = |f: Facts| decide(&f).unwrap_err();
        assert_eq!(
            keep(Facts {
                dirty: true,
                ..finished()
            }),
            "uncommitted changes"
        );
        assert_eq!(
            keep(Facts {
                pull_requests: vec![],
                ..finished()
            }),
            "no PR"
        );
        assert_eq!(
            keep(Facts {
                pull_requests: vec![(7, "MERGED".into(), false)],
                ..finished()
            }),
            "has commits that aren't in its PR"
        );
        assert_eq!(
            keep(Facts {
                pull_requests: vec![(7, "MERGED".into(), true), (8, "OPEN".into(), false)],
                ..finished()
            }),
            "PR #8 is open"
        );
        assert!(
            keep(Facts {
                local_files: vec![".env.local".into()],
                ..finished()
            })
            .starts_with("local files")
        );
    }
}
