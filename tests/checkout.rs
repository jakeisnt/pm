//! `p checkout` against real repositories.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

/// A repo at `<root>/repo` with `main`, plus `feat` in a worktree at `<root>/feat`.
struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("checkout-{name}"));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("repo")).unwrap();
        let f = Self(root);
        f.git("repo", &["init", "-q", "-b", "main"]);
        f.git("repo", &["config", "user.email", "t@example.com"]);
        f.git("repo", &["config", "user.name", "t"]);
        f.git("repo", &["config", "commit.gpgsign", "false"]);
        f.write("repo/a", "one\n");
        f.git("repo", &["add", "."]);
        f.git("repo", &["commit", "-qm", "init"]);
        f.git("repo", &["worktree", "add", "-q", "-b", "feat", "../feat"]);
        f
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
        Command::new(env!("CARGO_BIN_EXE_p"))
            .args(args)
            .current_dir(self.0.join(dir))
            .env("PM_CD_FILE", self.0.join("cd"))
            .env("CI", "1")
            .output()
            .unwrap()
    }

    fn write(&self, path: &str, text: &str) {
        fs::write(self.0.join(path), text).unwrap();
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.0.join(path)).unwrap()
    }

    fn branch(&self, dir: &str) -> String {
        self.git(dir, &["branch", "--show-current"])
    }
}

#[test]
fn moves_worktree_changes_and_removes_the_worktree() {
    let f = Fixture::new("move");
    f.write("feat/a", "edited\n");
    f.write("feat/new", "untracked\n");
    f.write("repo/mine", "keep\n");

    let out = f.p("feat", &["co", "feat"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(f.branch("repo"), "feat");
    assert!(!f.0.join("feat").exists());
    assert_eq!(f.read("repo/a"), "edited\n");
    assert_eq!(f.read("repo/new"), "untracked\n");
    // The primary's own changes are parked in the only remaining stash.
    assert!(!f.0.join("repo/mine").exists());
    assert_eq!(f.git("repo", &["stash", "list"]).lines().count(), 1);
    assert_eq!(f.git("repo", &["show", "stash@{0}^3:mine"]), "keep");
    assert!(f.read("cd").ends_with("/repo"));
}

#[test]
fn failed_switch_restores_the_worktree() {
    let f = Fixture::new("undo-worktree");
    f.write("feat/a", "edited\n");
    f.write("feat/new", "untracked\n");
    // The primary's HEAD can't be moved.
    f.write("repo/.git/HEAD.lock", "");

    let out = f.p("repo", &["co", "feat"]);
    assert!(!out.status.success(), "{out:?}");
    fs::remove_file(f.0.join("repo/.git/HEAD.lock")).unwrap();
    assert_eq!(f.branch("repo"), "main");
    assert_eq!(f.branch("feat"), "feat");
    assert_eq!(f.read("feat/a"), "edited\n");
    assert_eq!(f.read("feat/new"), "untracked\n");
    assert_eq!(f.git("repo", &["stash", "list"]), "");
}

#[test]
fn failed_switch_restores_the_primary() {
    let f = Fixture::new("undo-primary");
    // A branch being rebased elsewhere can't be checked out.
    for (dir, text) in [("feat", "theirs\n"), ("repo", "ours\n")] {
        f.write(&format!("{dir}/a"), text);
        f.git(dir, &["commit", "-qam", text]);
    }
    let rebase = Command::new("git")
        .args(["rebase", "main"])
        .current_dir(f.0.join("feat"))
        .output()
        .unwrap();
    assert!(!rebase.status.success());
    f.write("repo/a", "mine\n");

    let out = f.p("repo", &["co", "feat"]);
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(f.branch("repo"), "main");
    assert_eq!(f.read("repo/a"), "mine\n");
    assert_eq!(f.git("repo", &["stash", "list"]), "");
}

#[test]
fn leaves_worktrees_nested_in_the_primary_alone() {
    let f = Fixture::new("nested");
    for name in ["x", "y"] {
        let path = format!(".claude/worktrees/{name}");
        f.git("repo", &["worktree", "add", "-q", "-b", name, &path]);
    }
    f.write("repo/.claude/worktrees/x/a", "edited\n");
    f.write("repo/.claude/worktrees/y/a", "other\n");

    let out = f.p("repo", &["co", "x"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(f.read("repo/a"), "edited\n");
    assert_eq!(f.git("repo", &["stash", "list"]), "");
    assert!(!f.0.join("repo/.claude/worktrees/x").exists());

    // With real changes too, only those are stashed.
    f.write("repo/mine", "keep\n");
    let out = f.p("repo", &["co", "main"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(f.git("repo", &["stash", "list"]).lines().count(), 1);
    assert_eq!(f.git("repo", &["show", "stash@{0}^3:mine"]), "keep");
    assert_eq!(f.read("repo/.claude/worktrees/y/a"), "other\n");
}

#[test]
fn refuses_locked_worktrees_untouched() {
    let f = Fixture::new("locked");
    f.write("feat/a", "edited\n");
    f.git("repo", &["worktree", "lock", "../feat"]);

    let out = f.p("repo", &["co", "feat"]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("locked"));
    assert_eq!(f.branch("repo"), "main");
    assert_eq!(f.read("feat/a"), "edited\n");
}

#[test]
fn refuses_mid_merge() {
    let f = Fixture::new("merge");
    f.write("feat/a", "theirs\n");
    f.git("feat", &["commit", "-qam", "theirs"]);
    f.git("repo", &["commit", "-q", "--allow-empty", "-m", "ours"]);
    f.git("repo", &["merge", "-q", "--no-commit", "--no-ff", "feat"]);

    let out = f.p("repo", &["co", "feat"]);
    assert!(String::from_utf8_lossy(&out.stderr).contains("middle of a merge"));
    assert!(f.0.join("repo/.git/MERGE_HEAD").exists());
}

#[test]
fn prunes_a_worktree_deleted_by_hand() {
    let f = Fixture::new("prune");
    fs::remove_dir_all(f.0.join("feat")).unwrap();

    let out = f.p("repo", &["co", "feat"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(f.branch("repo"), "feat");
}

#[test]
fn checks_out_origin_only_branches() {
    let f = Fixture::new("origin");
    f.git(".", &["clone", "-q", "repo", "clone"]);

    let out = f.p("clone", &["co", "feat"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(f.branch("clone"), "feat");
    assert_eq!(
        f.git("clone", &["rev-parse", "--abbrev-ref", "@{upstream}"]),
        "origin/feat"
    );
}
