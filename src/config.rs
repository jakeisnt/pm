//! User configuration: `config.json` in the platform config directory
//! (`~/.config/pm/` on Linux, `~/Library/Application Support/pm/` on macOS).

use directories::BaseDirs;
use serde::Deserialize;
use std::{fs, path::PathBuf, time::Duration};

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    search_roots: Option<Vec<String>>,
    search_depth: Option<usize>,
    sync_interval: Option<u64>,
    worktree_root: Option<String>,
    agent: Option<String>,
}

impl Config {
    /// Directories scanned for git repositories (default: `~/Documents`).
    pub fn roots(&self) -> Vec<PathBuf> {
        match &self.search_roots {
            Some(roots) => roots.iter().map(|r| expand_home(r)).collect(),
            None => vec![expand_home("~/Documents")],
        }
    }

    /// How many directory levels below each root to search.
    pub fn depth(&self) -> usize {
        self.search_depth.unwrap_or(2)
    }

    /// How stale the index may get before a background sync starts.
    pub fn sync_interval(&self) -> Duration {
        Duration::from_secs(self.sync_interval.unwrap_or(300))
    }

    /// Where branch workspaces live (default: `~/worktrees`).
    pub fn worktree_root(&self) -> PathBuf {
        expand_home(self.worktree_root.as_deref().unwrap_or("~/worktrees"))
    }

    /// Command for `p -a` and the `agent` tmux window (default: `pi`).
    pub fn agent(&self) -> &str {
        self.agent.as_deref().unwrap_or("pi")
    }
}

pub fn home() -> Option<PathBuf> {
    BaseDirs::new().map(|d| d.home_dir().to_path_buf())
}

pub fn expand_home(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), home()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ if path == "~" => home().unwrap_or_else(|| PathBuf::from(path)),
        _ => PathBuf::from(path),
    }
}

/// Load the config, warning (rather than failing) when it can't be parsed.
pub fn load() -> Config {
    let Some(path) = BaseDirs::new().map(|d| d.config_dir().join("pm").join("config.json")) else {
        return Config::default();
    };
    let Ok(text) = fs::read_to_string(&path) else {
        return Config::default();
    };
    serde_json::from_str(&text).unwrap_or_else(|e| {
        crate::ui::warn(&format!("ignoring invalid {}: {e}", path.display()));
        Config::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_numbers_and_expands_home() {
        let config: Config =
            serde_json::from_str(r#"{"searchRoots": ["~/code", "/abs"], "searchDepth": 3}"#)
                .unwrap();
        assert_eq!(config.depth(), 3);
        let roots = config.roots();
        assert!(roots[0].ends_with("code") && roots[0].is_absolute());
        assert_eq!(roots[1], PathBuf::from("/abs"));
        assert!(config.worktree_root().ends_with("worktrees"));
    }
}
