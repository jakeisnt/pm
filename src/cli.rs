use clap::{Args, Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(
    name = "p",
    version,
    about = "Jump between projects and branch workspaces"
)]
pub struct Cli {
    /// Project to jump to; no exact match opens the picker prefilled.
    pub name: Option<String>,
    /// Print the project path instead of entering it.
    #[arg(short, long)]
    pub path: bool,
    /// Start the agent (config `agent`) in the project.
    #[arg(short, long)]
    pub agent: bool,
    /// Open the project with this command, e.g. `-o code`.
    #[arg(short, long)]
    pub open: Option<String>,
    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Subcommand)]
pub enum Commands {
    /// List indexed projects.
    #[command(visible_alias = "ls")]
    List {
        #[arg(long)]
        json: bool,
    },
    /// Create a private GitHub repository and clone it.
    Create {
        /// Repository name, or owner/name for an organization.
        name: String,
        #[arg(short, long)]
        description: Option<String>,
    },
    /// Rename a project locally and on GitHub.
    Rename { old_name: String, new_name: String },
    /// Delete a project (or the current directory) from disk.
    #[command(visible_alias = "rm")]
    Remove {
        path: Option<String>,
        #[arg(short, long)]
        force: bool,
    },
    /// Branch workspaces: `<worktreeRoot>/<branch>/<repo>`, one tmux session each.
    #[command(visible_alias = "wt", args_conflicts_with_subcommands = true)]
    Worktree {
        #[command(flatten)]
        open: OpenArgs,
        #[command(subcommand)]
        command: Option<WorktreeCmd>,
    },
    /// Fuzzy-find a branch and check it out in the primary checkout, moving
    /// over a worktree's uncommitted changes and removing that worktree.
    #[command(visible_alias = "co")]
    Checkout {
        /// Branch name, `^` (default branch) or `-` (previous).
        branch: Option<String>,
    },
    /// Sync the project index with local roots and GitHub now.
    Index {
        /// Set by the automatic background worker.
        #[arg(long, hide = true)]
        background: bool,
    },
    /// Print the shell function that lets `p` change directory.
    Hook {
        #[arg(value_enum)]
        shell: Option<Shell>,
        /// Add it to your shell's startup file instead.
        #[arg(long)]
        install: bool,
    },
}

#[derive(Args)]
pub struct OpenArgs {
    /// Branch to open, creating its worktrees if needed; omit to pick one.
    pub branch: Option<String>,
    /// Repositories to include (default: the one you're in).
    pub repos: Vec<String>,
    /// Base for new branches (default: the repo's default branch).
    #[arg(short, long)]
    pub base: Option<String>,
    /// Only change directory; don't open a tmux session.
    #[arg(long)]
    pub no_tmux: bool,
}

#[derive(Subcommand)]
pub enum WorktreeCmd {
    /// List branch workspaces and the state of their worktrees.
    #[command(visible_alias = "ls")]
    List,
    /// Remove a branch workspace's worktrees (branches are kept).
    #[command(visible_alias = "rm")]
    Remove {
        /// Default: the workspace you're in.
        branch: Option<String>,
        /// Remove even with uncommitted changes.
        #[arg(short, long)]
        force: bool,
    },
    /// Remove worktrees whose pull request is merged or closed.
    Prune {
        #[arg(short = 'n', long)]
        dry_run: bool,
        #[arg(short, long)]
        yes: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Shell {
    Zsh,
    Bash,
    Fish,
    Nu,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worktree_takes_a_branch_or_a_subcommand() {
        let cli = Cli::try_parse_from(["p", "wt", "feat", "pm", "api"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Commands::Worktree { open: OpenArgs { branch: Some(b), repos, .. }, command: None })
                if b == "feat" && repos == ["pm", "api"]
        ));
        let cli = Cli::try_parse_from(["p", "wt", "rm", "feat"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Commands::Worktree { command: Some(WorktreeCmd::Remove { branch: Some(b), .. }), .. })
                if b == "feat"
        ));
        let cli = Cli::try_parse_from(["p", "wt"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Commands::Worktree {
                open: OpenArgs { branch: None, .. },
                command: None
            })
        ));
    }
}
