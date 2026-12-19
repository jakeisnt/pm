//! `p wt` against real repositories, in a throwaway HOME.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

/// A HOME with repos `api` and `web` under `~/Documents`.
struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Self {
        let home = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("wt-{name}"));
        let _ = fs::remove_dir_all(&home);
        let h = Self(home);
        for repo in ["api", "web"] {
            let dir = format!("Documents/{repo}");
            fs::create_dir_all(h.0.join(&dir)).unwrap();
            h.git(&dir, &["init", "-q", "-b", "main"]);
            h.git(&dir, &["config", "user.email", "t@example.com"]);
            h.git(&dir, &["config", "user.name", "t"]);
            h.write(&format!("{dir}/.gitignore"), ".env\n");
            h.git(&dir, &["add", "."]);
            h.git(&dir, &["commit", "-qm", "init"]);
        }
        h
    }

    fn git(&self, dir: &str, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(self.0.join(dir))
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    fn p(&self, dir: &str, args: &[&str]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_p"));
        for var in ["XDG_CONFIG_HOME", "XDG_DATA_HOME", "TMUX"] {
            cmd.env_remove(var);
        }
        cmd.args(args)
            .current_dir(self.0.join(dir))
            .env("HOME", &self.0)
            .env("PM_CD_FILE", self.0.join("cd"))
            .env("PM_NO_BACKGROUND_SYNC", "1")
            .env("CI", "1")
            .output()
            .unwrap()
    }

    fn write(&self, path: &str, text: &str) {
        fs::write(self.0.join(path), text).unwrap();
    }

    fn cd(&self) -> String {
        fs::read_to_string(self.0.join("cd")).unwrap_or_default()
    }
}

#[test]
fn creates_lists_and_removes_a_workspace() {
    let h = Home::new("single");
    h.write("Documents/api/.env", "SECRET=1\n");

    let out = h.p("Documents/api", &["wt", "feat", "--no-tmux"]);
    assert!(out.status.success(), "{out:?}");
    let wt = h.0.join("worktrees/feat/api");
    assert_eq!(
        h.git("worktrees/feat/api", &["branch", "--show-current"]),
        "feat"
    );
    assert_eq!(fs::read_to_string(wt.join(".env")).unwrap(), "SECRET=1\n");
    assert!(h.cd().ends_with("worktrees/feat/api"));

    // Reopening reuses it, from anywhere.
    let out = h.p(".", &["wt", "feat", "--no-tmux"]);
    assert!(out.status.success(), "{out:?}");

    let out = h.p(".", &["wt", "ls"]);
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("feat"),
        "{out:?}"
    );

    let out = h.p(".", &["wt", "rm", "feat"]);
    assert!(out.status.success(), "{out:?}");
    assert!(!h.0.join("worktrees/feat").exists());
    // The branch is kept.
    h.git("Documents/api", &["rev-parse", "--verify", "feat"]);
}

#[test]
fn spans_several_repos_by_name() {
    let h = Home::new("multi");
    let out = h.p(".", &["wt", "feature/login", "api", "web", "--no-tmux"]);
    assert!(out.status.success(), "{out:?}");
    for repo in ["api", "web"] {
        let dir = format!("worktrees/feature/login/{repo}");
        assert_eq!(h.git(&dir, &["branch", "--show-current"]), "feature/login");
    }
    assert!(h.cd().ends_with("worktrees/feature/login"));

    // Inside the workspace, `rm` needs no name; dirty worktrees are refused.
    h.write("worktrees/feature/login/web/x", "wip\n");
    let out = h.p("worktrees/feature/login/api", &["wt", "rm"]);
    assert!(!out.status.success());
    let out = h.p("worktrees/feature/login/api", &["wt", "rm", "--force"]);
    assert!(out.status.success(), "{out:?}");
    assert!(!h.0.join("worktrees/feature").exists());
    assert!(h.cd().ends_with("Documents/api"));
}
