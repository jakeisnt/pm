//! `p checkout`: put a branch in the primary checkout, clearing whatever is in
//! the way. Uncommitted work is stashed or moved, never discarded.

use super::{Repo, Worktree, display, leave_to, remove_one, write_cd_file};
use crate::{
    cli::{CheckoutArgs, RemoveArgs},
    git, ui,
    ui::{info, success, tildify, warn},
};
use anyhow::{Context, Result, bail};
use colored::Colorize;
use std::path::Path;

pub fn checkout(args: CheckoutArgs) -> Result<()> {
    let repo = Repo::discover()?;
    let Some(branch) = choose_branch(&repo, args.branch.as_deref())? else {
        return Ok(());
    };
    let primary = &repo.primary;
    repo.remember_previous();

    if primary.branch.as_deref() == Some(branch.as_str()) {
        info(&format!(
            "{} is already checked out in {}",
            branch.bold(),
            tildify(&primary.path)
        ));
        return enter_primary(&repo);
    }

    let mut holder = repo.for_branch(&branch).cloned();
    if holder.as_ref().is_some_and(|wt| !wt.path.exists()) {
        // The directory was deleted by hand; git still thinks it has the branch.
        git::output(&primary.path, &["worktree", "prune"])?;
        holder = None;
    }
    ensure_idle(&primary.path)?;
    if let Some(wt) = &holder {
        ensure_idle(&wt.path)?;
        ensure_unlocked(wt)?;
    }

    let mut stashes = Stashes::default();
    if let Err(e) = switch_primary(&repo, holder.as_ref(), &branch, &mut stashes) {
        undo(primary, holder.as_ref(), &branch, &stashes);
        return Err(e);
    }
    success(&format!(
        "Checked out {} in {}",
        branch.bold(),
        tildify(&primary.path)
    ));
    if let Some(stash) = &stashes.primary {
        let from = primary.branch.as_deref().unwrap_or("detached HEAD");
        info(&format!(
            "Stashed your uncommitted changes from {}; restore them with {}",
            from.bold(),
            format!("git stash apply {}", &stash[..stash.len().min(12)]).bold()
        ));
    }

    if let Some(wt) = &holder {
        if let Some(stash) = &stashes.holder {
            unstash(&primary.path, stash).with_context(|| {
                format!(
                    "changes from {} are still in stash {stash}",
                    tildify(&wt.path)
                )
            })?;
        }
        let opts = RemoveArgs {
            branches: Vec::new(),
            force: false,
            force_delete: false,
            no_delete_branch: true,
            hooks: args.hooks,
        };
        remove_one(&repo, wt, primary, &opts)?;
        if repo.is_current(wt) {
            return leave_to(primary);
        }
    }
    enter_primary(&repo)
}

/// Stashes made along the way, by commit hash.
#[derive(Default)]
struct Stashes {
    primary: Option<String>,
    holder: Option<String>,
}

fn switch_primary(
    repo: &Repo,
    holder: Option<&Worktree>,
    branch: &str,
    stashes: &mut Stashes,
) -> Result<()> {
    let primary = &repo.primary.path;
    // The holder's stash goes on top, because it is the one popped right away.
    stashes.primary = stash(repo, primary, branch)?;
    if let Some(wt) = holder {
        stashes.holder = stash(repo, &wt.path, branch)?;
        git::output(&wt.path, &["switch", "--quiet", "--detach"])?;
    }
    let result = if git::branch_exists(primary, branch) {
        git::output(primary, &["switch", "--quiet", branch])
    } else {
        let upstream = format!("origin/{branch}");
        git::output(
            primary,
            &["switch", "--quiet", "-c", branch, "--track", &upstream],
        )
    };
    if let Err(e) = result {
        // A failing post-checkout hook reports failure after the switch happened.
        let now = git::output(primary, &["branch", "--show-current"])?;
        if now != branch {
            return Err(e);
        }
        warn(&format!("{e:#}"));
    }
    Ok(())
}

/// Put both checkouts back as they were after a failed switch.
fn undo(primary: &Worktree, holder: Option<&Worktree>, branch: &str, stashes: &Stashes) {
    let mut results = Vec::new();
    if let Some(wt) = holder {
        results.push(git::output(&wt.path, &["switch", "--quiet", branch]).map(drop));
        if let Some(s) = &stashes.holder {
            results.push(unstash(&wt.path, s));
        }
    }
    if let Some(s) = &stashes.primary {
        results.push(unstash(&primary.path, s));
    }
    for e in results.into_iter().filter_map(Result::err) {
        warn(&format!("could not fully undo: {e:#}"));
    }
}

fn enter_primary(repo: &Repo) -> Result<()> {
    if !repo.is_current(&repo.primary) && !write_cd_file(&repo.primary.path)? {
        ui::spawn_shell_in(&display(&repo.primary.path))?;
    }
    Ok(())
}

/// Stashing mid-merge or mid-rebase would lose that state, so refuse.
fn ensure_idle(path: &Path) -> Result<()> {
    for marker in [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-merge",
        "rebase-apply",
    ] {
        let file = git::output(path, &["rev-parse", "--git-path", marker])?;
        if path.join(file).exists() {
            bail!(
                "{} is in the middle of a merge, rebase or cherry-pick; finish or abort it first",
                tildify(path)
            );
        }
    }
    Ok(())
}

/// Locked worktrees are in use by something else (often a running agent).
fn ensure_unlocked(wt: &Worktree) -> Result<()> {
    let file = git::output(&wt.path, &["rev-parse", "--git-path", "locked"])?;
    if wt.path.join(file).exists() {
        bail!(
            "worktree {} is locked; release it with {}",
            tildify(&wt.path),
            format!("git worktree unlock '{}'", display(&wt.path)).bold()
        );
    }
    Ok(())
}

/// Stash everything uncommitted in `path`, returning the stash's commit.
/// Worktrees nested inside it (e.g. `.claude/worktrees/`) are left alone.
fn stash(repo: &Repo, path: &Path, branch: &str) -> Result<Option<String>> {
    let nested: Vec<String> = repo
        .worktrees
        .iter()
        .filter_map(|wt| wt.path.strip_prefix(path).ok())
        .filter(|rel| !rel.as_os_str().is_empty())
        .map(|rel| format!(":(exclude,literal){}", display(rel)))
        .collect();
    let with_paths = |args: &[&str]| {
        let mut args = args.to_vec();
        if !nested.is_empty() {
            args.extend(["--", "."]);
            args.extend(nested.iter().map(String::as_str));
        }
        git::output(path, &args)
    };
    if with_paths(&["status", "--porcelain", "--untracked-files=all"])?.is_empty() {
        return Ok(None);
    }
    let top = || git::output(path, &["rev-parse", "--verify", "-q", "refs/stash"]).ok();
    let before = top();
    let message = format!("p checkout {branch}");
    with_paths(&["stash", "push", "-u", "-m", &message])?;
    let after = top();
    if before == after {
        bail!("git stash did not create a stash for {}", path.display());
    }
    Ok(after)
}

/// Apply a stash and drop it, if nothing else has been stashed since.
fn unstash(path: &Path, stash: &str) -> Result<()> {
    git::output(path, &["stash", "apply", "--index", stash])?;
    if git::output(path, &["rev-parse", "refs/stash"])? == stash {
        git::output(path, &["stash", "drop", "--quiet"])?;
    } else {
        warn(&format!("applied stash {stash} but left it in the list"));
    }
    Ok(())
}

/// Resolve the named branch, or fuzzy-find one (prefilled if the name is unknown).
fn choose_branch(repo: &Repo, name: Option<&str>) -> Result<Option<String>> {
    if let Some(name) = name {
        let branch = repo.resolve_name(name)?;
        let dir = &repo.primary.path;
        if git::branch_exists(dir, &branch) || git::remote_branch_exists(dir, &branch) {
            return Ok(Some(branch));
        }
        if !ui::can_prompt_interactively() {
            bail!("branch not found: {branch}");
        }
    } else if !ui::can_prompt_interactively() {
        bail!("no branch given; pass a branch name or run interactively");
    }

    let refs = git::output(
        &repo.primary.path,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname)%09%(committerdate:relative)%09%(contents:subject)",
            "refs/heads",
            "refs/remotes/origin",
        ],
    )?;
    let branches = parse_refs(&refs);
    let width = branches.iter().map(|b| b.name.len()).max().unwrap_or(0);
    let lines: Vec<String> = branches
        .iter()
        .map(|b| {
            let wt = repo.for_branch(b.name);
            let marker = match wt {
                Some(w) if repo.is_primary(w) => "^",
                Some(_) => "+",
                None if b.remote => "/",
                None => " ",
            };
            let place = match wt {
                Some(w) => format!("  {}", tildify(&w.path)),
                None if b.remote => "  origin".to_string(),
                None => String::new(),
            };
            let detail = format!("{}  {}{place}", b.age, b.subject);
            format!(
                "{} {}\t{}\t{}",
                marker.bright_magenta(),
                ui::style_name(&format!("{:width$}", b.name)),
                detail.dimmed(),
                b.name
            )
        })
        .collect();
    let prompt = format!("Check out branch ({})>", repo.name());
    let picked = ui::fuzzy_select_by_name(&prompt, &lines.join("\n"), name)?;
    Ok(picked.and_then(|line| line.rsplit('\t').next().map(str::to_string)))
}

#[derive(Debug, PartialEq)]
struct BranchRef<'a> {
    name: &'a str,
    age: &'a str,
    subject: String,
    remote: bool,
}

/// Local branches plus those only on origin, in the order given.
fn parse_refs(refs: &str) -> Vec<BranchRef<'_>> {
    let mut branches: Vec<BranchRef> = refs
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            let refname = parts.next()?;
            let (name, remote) = match refname.strip_prefix("refs/heads/") {
                Some(name) => (name, false),
                None => (refname.strip_prefix("refs/remotes/origin/")?, true),
            };
            (!remote || name != "HEAD").then(|| BranchRef {
                name,
                remote,
                age: parts.next().unwrap_or_default(),
                // Tabs separate picker columns.
                subject: parts.next().unwrap_or_default().replace('\t', " "),
            })
        })
        .collect();
    let local: std::collections::HashSet<&str> = branches
        .iter()
        .filter(|b| !b.remote)
        .map(|b| b.name)
        .collect();
    branches.retain(|b| !b.remote || !local.contains(b.name));
    branches
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_local_branches_and_only_unfetched_remote_ones() {
        let refs = "refs/remotes/origin/new\t1 day ago\ta\tb\n\
                    refs/heads/feat/x\t2 days ago\tx\n\
                    refs/remotes/origin/feat/x\t2 days ago\tx\n\
                    refs/remotes/origin/HEAD\t3 days ago\ty\n";
        let found = parse_refs(refs);
        let names: Vec<_> = found.iter().map(|b| (b.name, b.remote)).collect();
        assert_eq!(names, [("new", true), ("feat/x", false)]);
        assert_eq!(found[0].subject, "a b");
    }
}
