//! Branch workspaces: one folder per branch under `worktreeRoot`, holding a
//! sibling worktree of every repository involved in that branch, and a tmux
//! session with a window per repository plus `agent` and `term`.
//!
//! ```text
//! ~/worktrees/feature/login/api
//! ~/worktrees/feature/login/web
//! ```

mod checkout;
mod prune;
mod tmux;

pub use checkout::checkout;
pub use prune::prune;

use crate::{
    cli::{OpenArgs, WorktreeCmd},
    config, git, project, ui,
    ui::{info, success, tildify},
};
use anyhow::{Context, Result, bail};
use colored::Colorize;
use rusqlite::Connection;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};
use walkdir::WalkDir;

const PREVIOUS_BRANCH_KEY: &str = "pm.previousBranch";

pub fn run(db: &Connection, open_args: OpenArgs, cmd: Option<WorktreeCmd>) -> Result<()> {
    match cmd {
        None => open(db, open_args),
        Some(WorktreeCmd::List) => list(),
        Some(WorktreeCmd::Remove { branch, force }) => remove(branch, force),
        Some(WorktreeCmd::Prune { dry_run, yes }) => prune(dry_run, yes),
    }
}

#[derive(Clone, Debug)]
pub struct Worktree {
    pub path: PathBuf,
    pub branch: Option<String>,
    pub locked: bool,
}

/// A repository and its worktrees, as git reports them.
pub struct Repo {
    pub worktrees: Vec<Worktree>,
    pub primary: Worktree,
    current: Option<Worktree>,
    default_branch: String,
}

impl Repo {
    pub fn discover() -> Result<Self> {
        Self::at(&env::current_dir()?)
    }

    /// The repository containing `dir` (any of its worktrees will do).
    pub fn at(dir: &Path) -> Result<Self> {
        let worktrees = parse_worktrees(&git::output(dir, &["worktree", "list", "--porcelain"])?);
        let common_dir = PathBuf::from(git::output(
            dir,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?);
        let primary = worktrees
            .iter()
            .find(|w| Some(w.path.as_path()) == common_dir.parent())
            .or_else(|| worktrees.first())
            .cloned()
            .context("no git worktrees found")?;
        let current = git::repo_root(dir)
            .and_then(|top| worktrees.iter().find(|w| same_path(&w.path, &top)).cloned());
        let default_branch = detect_default_branch(&primary);
        Ok(Self {
            worktrees,
            primary,
            current,
            default_branch,
        })
    }

    pub fn name(&self) -> String {
        file_name(&self.primary.path)
    }

    pub fn for_branch(&self, branch: &str) -> Option<&Worktree> {
        self.worktrees
            .iter()
            .find(|w| w.branch.as_deref() == Some(branch))
    }

    pub fn is_primary(&self, wt: &Worktree) -> bool {
        same_path(&wt.path, &self.primary.path)
    }

    pub fn is_current(&self, wt: &Worktree) -> bool {
        self.current
            .as_ref()
            .is_some_and(|c| same_path(&c.path, &wt.path))
    }

    /// `^` (default branch), `@` (current), `-` (previous), or a branch name.
    pub fn resolve_name(&self, name: &str) -> Result<String> {
        match name {
            "^" => Ok(self.default_branch.clone()),
            "@" => self
                .current
                .as_ref()
                .and_then(|w| w.branch.clone())
                .context("current worktree has no branch"),
            "-" => git::output(
                &self.primary.path,
                &["config", "--get", PREVIOUS_BRANCH_KEY],
            )
            .ok()
            .filter(|s| !s.is_empty())
            .context("no previous branch to go back to"),
            _ => Ok(name.to_string()),
        }
    }

    pub fn remember_previous(&self) {
        if let Some(branch) = self.current.as_ref().and_then(|w| w.branch.as_deref()) {
            let _ = git::output(
                &self.primary.path,
                &["config", "--local", PREVIOUS_BRANCH_KEY, branch],
            );
        }
    }
}

pub fn parse_worktrees(porcelain: &str) -> Vec<Worktree> {
    let mut worktrees = Vec::new();
    let mut current: Option<Worktree> = None;
    for line in porcelain.lines().chain(std::iter::once("")) {
        if line.is_empty() {
            worktrees.extend(current.take());
        } else if let Some(path) = line.strip_prefix("worktree ") {
            current = Some(Worktree {
                path: PathBuf::from(path),
                branch: None,
                locked: false,
            });
        } else if let Some(wt) = current.as_mut() {
            if let Some(branch) = line.strip_prefix("branch refs/heads/") {
                wt.branch = Some(branch.to_string());
            } else if line == "locked" || line.starts_with("locked ") {
                wt.locked = true;
            }
        }
    }
    worktrees
}

fn detect_default_branch(primary: &Worktree) -> String {
    let path = &primary.path;
    if let Ok(head) = git::output(
        path,
        &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
    ) && let Some(branch) = head.strip_prefix("origin/")
        && git::branch_exists(path, branch)
    {
        return branch.to_string();
    }
    for candidate in ["main", "master", "trunk", "develop"] {
        if git::branch_exists(path, candidate) {
            return candidate.to_string();
        }
    }
    primary.branch.clone().unwrap_or_else(|| "main".to_string())
}

/// A branch's folder under the worktree root and the worktrees inside it.
pub struct Workspace {
    pub branch: String,
    pub dir: PathBuf,
    pub worktrees: Vec<PathBuf>,
}

/// Every branch workspace under the worktree root.
pub fn workspaces() -> Vec<Workspace> {
    let root = config::load().worktree_root();
    let mut found: Vec<Workspace> = Vec::new();
    // Linked worktrees have a `.git` file; don't descend into them.
    let mut walk = WalkDir::new(&root)
        .min_depth(2)
        .max_depth(8)
        .sort_by_file_name()
        .into_iter();
    while let Some(Ok(entry)) = walk.next() {
        if !entry.file_type().is_dir() || !entry.path().join(".git").is_file() {
            continue;
        }
        walk.skip_current_dir();
        let wt = entry.into_path();
        let dir = wt.parent().unwrap_or(&root).to_path_buf();
        match found.iter_mut().find(|w| w.dir == dir) {
            Some(ws) => ws.worktrees.push(wt),
            None => found.push(Workspace {
                branch: branch_for(&root, &dir),
                dir,
                worktrees: vec![wt],
            }),
        }
    }
    found.sort_by(|a, b| a.branch.cmp(&b.branch));
    found
}

fn branch_for(root: &Path, dir: &Path) -> String {
    let rel = dir.strip_prefix(root).unwrap_or(dir);
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// The workspace containing the current directory, if any.
fn current_workspace() -> Option<Workspace> {
    let cwd = env::current_dir().ok()?.canonicalize().ok()?;
    workspaces()
        .into_iter()
        .find(|ws| ws.dir.canonicalize().is_ok_and(|d| cwd.starts_with(d)))
}

/// Create or reuse a branch's worktrees, then open its tmux session (or `cd`).
fn open(db: &Connection, args: OpenArgs) -> Result<()> {
    let branch = match args.branch.clone() {
        Some(branch) => Some(branch),
        None => pick_workspace()?,
    };
    let Some(branch) = branch else {
        return Ok(());
    };
    let root = config::load().worktree_root();
    let dir = root.join(&branch);
    let existing = workspaces().into_iter().find(|ws| ws.dir == dir);

    let repos: Vec<Repo> = if !args.repos.is_empty() {
        args.repos
            .iter()
            .map(|name| {
                let p = project::resolve(db, name)?
                    .with_context(|| format!("no project found for {name}"))?;
                Repo::at(Path::new(&p.path))
            })
            .collect::<Result<_>>()?
    } else if let Some(ws) = &existing {
        ws.worktrees
            .iter()
            .map(|wt| Repo::at(wt))
            .collect::<Result<_>>()?
    } else {
        vec![Repo::discover().context(
            "not inside a repository; name the repositories, e.g. `p wt <branch> api web`",
        )?]
    };

    let mut windows = Vec::new();
    for repo in &repos {
        windows.push((
            repo.name(),
            add_worktree(repo, &branch, &dir, args.base.as_deref())?,
        ));
    }

    // The branch may live outside the workspace (e.g. in a primary checkout).
    let dir = if dir.exists() {
        dir
    } else {
        windows[0].1.clone()
    };
    if args.no_tmux || !tmux::available() {
        let target = match windows.as_slice() {
            [(_, only)] => only.clone(),
            _ => dir,
        };
        return ui::enter(&target);
    }
    tmux::open(&branch, &windows, &dir, config::load().agent())
}

/// The worktree for `branch` in `repo`, created at `<dir>/<repo>` if missing.
fn add_worktree(repo: &Repo, branch: &str, dir: &Path, base: Option<&str>) -> Result<PathBuf> {
    if let Some(wt) = repo.for_branch(branch) {
        if !wt.path.starts_with(dir) {
            info(&format!(
                "{} is already checked out in {}; using that",
                branch.bold(),
                tildify(&wt.path)
            ));
        }
        return Ok(wt.path.clone());
    }
    let target = dir.join(repo.name());
    if target.exists() {
        bail!(
            "{} exists but isn't a worktree of {branch}",
            tildify(&target)
        );
    }
    fs::create_dir_all(dir)?;
    let target_str = target.to_string_lossy();
    let primary = &repo.primary.path;
    if git::branch_exists(primary, branch) || git::remote_branch_exists(primary, branch) {
        // git turns `origin/<branch>` into a tracking branch when there's no local one.
        git::output(primary, &["worktree", "add", &target_str, branch])?;
        success(&format!("{}: worktree for {}", repo.name(), branch.bold()));
    } else {
        let base = match base {
            Some(b) => repo.resolve_name(b)?,
            None => repo.default_branch.clone(),
        };
        git::output(
            primary,
            &["worktree", "add", "-b", branch, &target_str, &base],
        )?;
        success(&format!(
            "{}: new branch {} from {}",
            repo.name(),
            branch.bold(),
            base
        ));
    }
    copy_env_files(primary, &target)?;
    Ok(target)
}

/// Bring over the untracked `.env*` files a fresh checkout lacks, and let
/// direnv load the worktree's `.envrc`.
fn copy_env_files(from: &Path, to: &Path) -> Result<()> {
    for entry in fs::read_dir(from)?.flatten() {
        let name = entry.file_name();
        let dest = to.join(&name);
        if name.to_string_lossy().starts_with(".env") && entry.path().is_file() && !dest.exists() {
            fs::copy(entry.path(), &dest)?;
        }
    }
    if to.join(".envrc").exists() {
        let _ = Command::new("direnv").arg("allow").arg(to).status();
    }
    Ok(())
}

fn pick_workspace() -> Result<Option<String>> {
    let all = workspaces();
    if all.is_empty() {
        bail!("no branch workspaces yet; create one with `p wt <branch>`");
    }
    if !ui::can_prompt_interactively() {
        bail!("no branch given");
    }
    let lines: Vec<String> = all
        .iter()
        .map(|ws| {
            let repos: Vec<String> = ws.worktrees.iter().map(|w| file_name(w)).collect();
            format!(
                "{}\t{}\t{}",
                ui::style_name(&ws.branch),
                ui::style_path(&repos.join(" ")),
                ws.branch
            )
        })
        .collect();
    Ok(
        ui::fuzzy_select("Select workspace>", &lines.join("\n"), None)?
            .and_then(|line| line.rsplit('\t').next().map(str::to_string)),
    )
}

fn list() -> Result<()> {
    let all = workspaces();
    if all.is_empty() {
        info("no branch workspaces; create one with `p wt <branch>`");
    }
    let width = all.iter().map(|ws| ws.branch.len()).max().unwrap_or(0);
    for ws in all {
        let repos: Vec<String> = ws
            .worktrees
            .iter()
            .map(|wt| {
                let name = file_name(wt);
                match git::is_clean(wt) {
                    Ok(true) => name,
                    Ok(false) => format!("{name}{}", "*".yellow()),
                    Err(_) => format!("{name}{}", "?".red()),
                }
            })
            .collect();
        println!(
            "{}  {}",
            ui::style_name(&format!("{:width$}", ws.branch)),
            repos.join(" ")
        );
    }
    Ok(())
}

fn remove(branch: Option<String>, force: bool) -> Result<()> {
    let ws = match branch {
        Some(branch) => {
            let dir = config::load().worktree_root().join(&branch);
            workspaces()
                .into_iter()
                .find(|ws| ws.dir == dir)
                .with_context(|| format!("no workspace for {branch}"))?
        }
        None => current_workspace().context("not inside a workspace; name the branch")?,
    };
    // Afterwards, return to the primary checkout of the repo we were in.
    let cwd = env::current_dir().ok().and_then(|c| c.canonicalize().ok());
    let inside = |dir: &Path| {
        cwd.as_ref()
            .is_some_and(|c| dir.canonicalize().is_ok_and(|d| c.starts_with(d)))
    };
    let was_inside = inside(&ws.dir);
    // Check them all first, so a refusal leaves the workspace whole.
    if !force {
        for wt in &ws.worktrees {
            if !git::is_clean(wt)? {
                bail!(
                    "{} has uncommitted changes; commit them or pass --force",
                    tildify(wt)
                );
            }
        }
    }
    let mut back_to = None;
    for wt in &ws.worktrees {
        let repo = Repo::at(wt)?;
        if inside(wt) || back_to.is_none() {
            back_to = Some(repo.primary.path.clone());
        }
        remove_worktree(&repo.primary.path, wt, force)?;
        success(&format!("removed {}", tildify(wt)));
    }
    tmux::kill(&ws.branch);
    info(&format!("kept branch {}", ws.branch.bold()));
    match back_to {
        Some(p) if was_inside => ui::enter(&p),
        _ => Ok(()),
    }
}

/// `git worktree remove`, then tidy up any workspace folders left empty.
pub fn remove_worktree(primary: &Path, wt: &Path, force: bool) -> Result<()> {
    let path = wt.to_string_lossy();
    let mut args = vec!["worktree", "remove", path.as_ref()];
    if force {
        args.push("--force");
    }
    git::output(primary, &args)?;
    let root = config::load().worktree_root();
    let mut dir = wt.parent();
    while let Some(d) = dir {
        if d == root || !d.starts_with(&root) {
            break;
        }
        let _ = fs::remove_file(d.join(".DS_Store"));
        if fs::remove_dir(d).is_err() {
            break; // not empty
        }
        dir = d.parent();
    }
    Ok(())
}

pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_porcelain_worktrees() {
        let porcelain = "worktree /code/pm\nHEAD abc\nbranch refs/heads/main\n\nworktree /code/pm.feat\nHEAD def\ndetached\nlocked agent running\n";
        let wts = parse_worktrees(porcelain);
        assert_eq!(wts.len(), 2);
        assert_eq!(wts[0].branch.as_deref(), Some("main"));
        assert!(!wts[0].locked);
        assert_eq!(wts[1].branch, None);
        assert!(wts[1].locked);
    }

    #[test]
    fn branch_names_come_from_nested_folders() {
        let root = Path::new("/w");
        assert_eq!(
            branch_for(root, Path::new("/w/feature/login")),
            "feature/login"
        );
        assert_eq!(branch_for(root, Path::new("/w/fix")), "fix");
    }
}
