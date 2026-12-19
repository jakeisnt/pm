//! The shell function that lets `p` change the calling shell's directory:
//! `p` writes the destination to `$PM_CD_FILE` and the function `cd`s there.

use crate::{cli::Shell, config, ui};
use anyhow::{Context, Result};
use std::{env, fs, path::PathBuf};

// Same markers as earlier versions, so reinstalling replaces their larger hook.
const START: &str = "# >>> p hook >>>";
const END: &str = "# <<< p hook <<<";

const POSIX: &str = r#"p() {
  local f s
  f="$(mktemp "${TMPDIR:-/tmp}/p-cd.XXXXXX")" || { command p "$@"; return; }
  PM_CD_FILE="$f" command p "$@"
  s=$?
  [ -s "$f" ] && { cd "$(cat "$f")" || s=$?; }
  rm -f "$f"
  return $s
}"#;

const FISH: &str = r#"function p
  set -l f (mktemp); or begin; command p $argv; return; end
  PM_CD_FILE=$f command p $argv
  set -l s $status
  test -s $f; and begin; cd (cat $f); or set s $status; end
  rm -f $f
  return $s
end"#;

const NU: &str = r#"def --env --wrapped p [...args] {
  let f = (mktemp -t p-cd.XXXXXX)
  let ok = try { with-env { PM_CD_FILE: $f } { ^p ...$args }; true } catch { false }
  let dest = (open --raw $f | str trim)
  rm -f $f
  if ($dest | is-not-empty) { cd $dest }
  if not $ok { error make --unspanned { msg: "p failed" } }
}"#;

fn text(shell: Shell) -> String {
    let body = match shell {
        Shell::Fish => FISH,
        Shell::Nu => NU,
        Shell::Zsh | Shell::Bash => POSIX,
    };
    format!("{START}\n{body}\n{END}\n")
}

fn detect() -> Shell {
    if env::var_os("NU_VERSION").is_some() {
        return Shell::Nu;
    }
    match env::var("SHELL").unwrap_or_default().rsplit('/').next() {
        Some("fish") => Shell::Fish,
        Some("bash") => Shell::Bash,
        _ => Shell::Zsh,
    }
}

fn rc_file(shell: Shell) -> Result<PathBuf> {
    let home = config::home().context("home dir unavailable")?;
    Ok(match shell {
        Shell::Zsh => home.join(".zshrc"),
        Shell::Bash => home.join(".bashrc"),
        Shell::Fish => home.join(".config/fish/conf.d/p.fish"),
        // Nushell reads ~/.config on every platform when that dir exists.
        Shell::Nu => match home.join(".config/nushell") {
            dir if dir.is_dir() => dir.join("config.nu"),
            _ => directories::BaseDirs::new()
                .context("home dir unavailable")?
                .config_dir()
                .join("nushell/config.nu"),
        },
    })
}

pub fn hook(shell: Option<Shell>, install: bool) -> Result<()> {
    let shell = shell.unwrap_or_else(detect);
    if !install {
        print!("{}", text(shell));
        return Ok(());
    }
    let path = rc_file(shell)?;
    let updated = replace_or_append(&fs::read_to_string(&path).unwrap_or_default(), &text(shell));
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&path, updated).with_context(|| {
        format!(
            "can't write {}; add the output of `p hook` to your shell config yourself",
            ui::tildify(&path)
        )
    })?;
    ui::success(&format!(
        "installed in {}; open a new shell to use it",
        ui::tildify(&path)
    ));
    Ok(())
}

fn replace_or_append(existing: &str, block: &str) -> String {
    if let Some(a) = existing.find(START)
        && let Some(len) = existing[a..].find(END)
    {
        let rest = existing[a + len + END.len()..].trim_start_matches('\n');
        return format!("{}{block}{rest}", &existing[..a]);
    }
    match existing {
        "" => block.to_string(),
        e if e.ends_with('\n') => format!("{e}\n{block}"),
        e => format!("{e}\n\n{block}"),
    }
}

/// Ask the wrapping shell function to `cd` into `path`. Returns false when the
/// hook isn't installed, so the caller can fall back to a subshell.
pub fn cd(path: &std::path::Path) -> Result<bool> {
    let Some(file) = env::var_os("PM_CD_FILE") else {
        return Ok(false);
    };
    fs::write(&file, path.to_string_lossy().as_bytes()).context("failed to write cd directive")?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reinstall_replaces_the_old_block() {
        let old = format!("a\n\n{START}\ngit() {{ :; }}\n{END}\nb\n");
        let new = replace_or_append(&old, &text(Shell::Zsh));
        assert_eq!(new, format!("a\n\n{}b\n", text(Shell::Zsh)));
        assert_eq!(replace_or_append(&new, &text(Shell::Zsh)), new);
    }
}
