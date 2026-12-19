mod cli;
mod config;
mod db;
mod git;
mod github;
mod project;
mod shell;
mod sync;
mod ui;
mod worktree;

use anyhow::{Context, Result, bail};
use clap::Parser;
use cli::{Cli, Commands};
use colored::Colorize;
use project::Project;
use rusqlite::Connection;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn main() {
    if let Err(e) = run() {
        eprintln!("{} {e:#}", "error:".red().bold());
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Some(Commands::Hook { shell, install }) => return shell::hook(shell, install),
        Some(Commands::Checkout { branch }) => return worktree::checkout(branch),
        _ => {}
    }

    let db = db::open()?;
    if !matches!(cli.command, Some(Commands::Index { .. })) {
        // Never fails a command: a stale index is still useful.
        if let Err(e) = sync::refresh_in_background(&db) {
            ui::warn(&format!("background sync not started: {e:#}"));
        }
    }

    match cli.command {
        None => jump(&db, cli),
        Some(Commands::List { json }) => list(&db, json),
        Some(Commands::Create { name, description }) => create(&db, &name, description),
        Some(Commands::Rename { old_name, new_name }) => rename_cmd(&db, &old_name, &new_name),
        Some(Commands::Remove { path, force }) => remove_cmd(&db, path, force),
        Some(Commands::Worktree { open, command }) => worktree::run(&db, open, command),
        Some(Commands::Index { background }) => {
            match sync::run(&db, !background)? {
                Some(synced) if !background => sync::report(&synced),
                None if !background => ui::info("a sync is already running"),
                _ => {}
            }
            Ok(())
        }
        Some(Commands::Hook { .. } | Commands::Checkout { .. }) => unreachable!(),
    }
}

fn jump(db: &Connection, cli: Cli) -> Result<()> {
    let Some(p) = project::resolve_or_pick(db, cli.name.as_deref())? else {
        return Ok(());
    };
    db::touch(db, &p)?;
    let path = Path::new(&p.path);
    if cli.path {
        print!("{}", p.path);
    } else if cli.agent {
        ui::spawn_agent_in(path)?;
    } else if let Some(cmd) = cli.open {
        Command::new(cmd).arg(path).status()?;
    } else {
        ui::enter(path)?;
    }
    Ok(())
}

fn list(db: &Connection, json: bool) -> Result<()> {
    let projects = db::projects(db)?;
    if json {
        println!("{}", serde_json::to_string(&projects)?);
    } else {
        for p in projects {
            println!("{}  {}", ui::style_name(&p.name), ui::style_path(&p.path));
        }
    }
    Ok(())
}

fn create(db: &Connection, name: &str, description: Option<String>) -> Result<()> {
    let full_name = match name.split_once('/') {
        Some(_) => name.to_string(),
        None => format!("{}/{name}", github::login()?),
    };
    let (owner, repo) = full_name.split_once('/').unwrap_or_default();
    validate_project_name(owner)?;
    validate_project_name(repo)?;
    let target = project::github_checkout_path(owner, repo)?;
    if target.exists() {
        bail!("{} already exists", target.display());
    }
    github::create_private(&full_name, description.as_deref())?;
    github::clone(&full_name, &target)?;
    db::upsert_project(db, &target)?;
    println!("{}", target.display());
    Ok(())
}

fn remove_cmd(db: &Connection, path: Option<String>, force: bool) -> Result<()> {
    let target = resolve_remove_target(db, path)?;
    let p = target.path();

    print_remove_target(&target, force);

    if !force {
        if ui::can_prompt_interactively() {
            let prompt = format!("Delete {} permanently?", p.display().to_string().dimmed());
            if !ui::confirm_yes_no(&prompt, false)? {
                println!("{} delete cancelled", "cancelled:".yellow().bold());
                return Ok(());
            }
        } else {
            bail!("refusing to delete without --force when not interactive");
        }
    }

    if let RemoveTarget::Project(project) = &target {
        // Only forget the project if the directory is really gone.
        db::transaction(db, || {
            match project.github_full_name.as_deref() {
                Some(full_name) => db::mark_project_remote_only(db, &project.id, full_name)?,
                None => db::mark_project_deleted(db, &project.id)?,
            }
            fs::remove_dir_all(p).with_context(|| format!("failed to delete {}", p.display()))
        })?;
    } else {
        fs::remove_dir_all(p).with_context(|| format!("failed to delete {}", p.display()))?;
    }

    println!(
        "{} deleted {}",
        "removed:".green().bold(),
        p.display().to_string().dimmed()
    );
    Ok(())
}

fn rename_cmd(db: &Connection, project_name: &str, new_name: &str) -> Result<()> {
    validate_project_name(new_name)?;
    let project = db::find_project(db, project_name)?
        .with_context(|| format!("no project found for {project_name}"))?;

    let local_paths = if project.path.starts_with("github://") {
        None
    } else {
        let old_path = PathBuf::from(&project.path);
        if !old_path.exists() {
            bail!("project path does not exist: {}", old_path.display());
        }
        let parent = old_path
            .parent()
            .context("cannot rename a project without a parent directory")?;
        let new_path = parent.join(new_name);
        if new_path.exists() {
            bail!("rename target already exists: {}", new_path.display());
        }
        Some((old_path, new_path))
    };

    let new_github_full_name = if let Some(old_full_name) = project.github_full_name.as_deref() {
        let (owner, _) = old_full_name
            .split_once('/')
            .with_context(|| format!("invalid indexed GitHub repository name: {old_full_name}"))?;
        github::rename(old_full_name, new_name)?;
        Some(format!("{owner}/{new_name}"))
    } else {
        None
    };

    if let Some((old_path, new_path)) = &local_paths {
        fs::rename(old_path, new_path).with_context(|| {
            format!(
                "GitHub was renamed, but failed to rename {} to {}",
                old_path.display(),
                new_path.display()
            )
        })?;
    }

    let indexed_path = local_paths
        .as_ref()
        .map(|(_, new_path)| new_path.clone())
        .or_else(|| {
            new_github_full_name
                .as_ref()
                .map(|full_name| PathBuf::from(format!("github://{full_name}")))
        })
        .context("renamed project has neither a local path nor a GitHub repository")?;
    db::rename_project(
        db,
        &project.id,
        new_name,
        &indexed_path,
        new_github_full_name.as_deref(),
    )?;

    if let (Some((_, new_path)), Some(old_full_name), Some(new_full_name)) = (
        local_paths.as_ref(),
        project.github_full_name.as_deref(),
        new_github_full_name.as_deref(),
    ) {
        update_github_remote(new_path, old_full_name, new_full_name)?;
    }

    println!(
        "{} {} → {}",
        "renamed:".green().bold(),
        project.name.dimmed(),
        new_name.bold()
    );
    Ok(())
}

fn validate_project_name(name: &str) -> Result<()> {
    let mut components = Path::new(name).components();
    if !matches!(components.next(), Some(std::path::Component::Normal(_)))
        || components.next().is_some()
    {
        bail!("project name must be a single directory name");
    }
    if !name
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || ".-_".contains(character))
    {
        bail!(
            "project name may only contain ASCII letters, numbers, periods, hyphens, and underscores"
        );
    }
    Ok(())
}

fn update_github_remote(path: &Path, old_full_name: &str, new_full_name: &str) -> Result<()> {
    let old_url = git::output(path, &["remote", "get-url", "origin"])?;
    let new_url = old_url.replace(old_full_name, new_full_name);
    if new_url == old_url {
        bail!("renamed project, but could not recognize the GitHub origin URL: {old_url}");
    }
    git::output(path, &["remote", "set-url", "origin", &new_url]).map(drop)
}

enum RemoveTarget {
    Project(Project),
    Path(PathBuf),
}

impl RemoveTarget {
    fn path(&self) -> &Path {
        match self {
            RemoveTarget::Project(project) => Path::new(&project.path),
            RemoveTarget::Path(path) => path,
        }
    }
}

fn resolve_remove_target(db: &Connection, path: Option<String>) -> Result<RemoveTarget> {
    let Some(input) = path else {
        return Ok(RemoveTarget::Path(env::current_dir()?));
    };

    let candidate = PathBuf::from(&input);
    if candidate.exists() {
        return Ok(RemoveTarget::Path(candidate));
    }

    if let Some(project) = db::find_project(db, &input)? {
        if project.path.starts_with("github://") {
            bail!(
                "found remote-only project {} at {}; there is no local directory to delete",
                project.name.bold(),
                project.path.dimmed()
            );
        }
        let project_path = Path::new(&project.path);
        if !project_path.exists() {
            bail!(
                "found project {} but its indexed path does not exist: {}",
                project.name.bold(),
                project.path.dimmed()
            );
        }
        return Ok(RemoveTarget::Project(project));
    }

    bail!(
        "no file, directory, or indexed project found for {}; run {} to refresh the project index",
        input.bold(),
        "p index".bold()
    )
}

fn print_remove_target(target: &RemoveTarget, force: bool) {
    let action = if force { "deleting" } else { "would delete" };
    println!("{}", format!("{action}:").yellow().bold());
    match target {
        RemoveTarget::Project(project) => {
            println!("  {} {}", "project:".bold(), ui::style_name(&project.name));
            println!("  {} {}", "path:".bold(), ui::style_path(&project.path));
            println!("  {} {}", "source:".bold(), project.source.dimmed());
            if let Some(scope) = project.scope.as_deref() {
                println!("  {} {}", "scope:".bold(), scope.dimmed());
            }
            if let Some(full_name) = project.github_full_name.as_deref() {
                println!("  {} {}", "github:".bold(), full_name.dimmed());
            }
        }
        RemoveTarget::Path(path) => {
            println!(
                "  {} {}",
                "path:".bold(),
                path.display().to_string().dimmed()
            );
        }
    }
}
