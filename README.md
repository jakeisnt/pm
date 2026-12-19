# pm

A fast CLI for getting around your code: jump to any project, local or on GitHub, and work on a branch across several repositories at once in its own worktrees and tmux session.

## Install

```bash
cargo install --path .
```

The CLI binary is `p`.

## Nix

The repository provides a flake package. To use `p` in another flake, add it as an input and include the package in your development shell:

```nix
{
  inputs.pm.url = "github:jakeisnt/pm";

  outputs = { nixpkgs, pm, ... }:
    let
      system = "aarch64-darwin"; # or x86_64-linux, etc.
      pkgs = import nixpkgs { inherit system; };
    in {
      devShells.${system}.default = pkgs.mkShell {
        packages = [ pm.packages.${system}.default ];
      };
    };
}
```

For a one-off install, use `nix profile install github:jakeisnt/pm`. The package can also be run directly with `nix run github:jakeisnt/pm`.

## Development

This repository pins Rust in `rust-toolchain.toml`; `nix develop` gives you that toolchain.

```bash
cargo build
cargo test
cargo clippy -- -D warnings
cargo fmt --check
```

## Usage

`p` gets you to a project, and to a branch of it, in a keystroke. It needs `git`, and [`gh`](https://cli.github.com) (logged in) for anything that touches GitHub. Install the shell hook so `p` can change your shell's directory:

```bash
p hook --install              # zsh, bash, fish or nu; without it, p opens a subshell instead
```

### Projects

```bash
p                             # fuzzy-pick a project and cd into it
p pm                          # jump straight there; no match opens the picker prefilled
p owner/repo                  # clone from GitHub first if needed (asks)
p -a pm                       # start your agent there (config `agent`)
p -o code pm                  # open it with a command
p -p pm                       # print its path

p ls [--json]                 # list indexed projects
p create my-repo              # private GitHub repo, cloned to ~/Documents/<owner>/my-repo
p rename old-name new-name    # rename locally and on GitHub
p rm [path-or-name] [-f]      # delete a project from disk
p index                       # sync the index now (normally automatic)
```

### Branch workspaces

A branch gets one folder under `worktreeRoot` (default `~/worktrees`) holding a worktree of every repository involved, and one tmux session:

```text
~/worktrees/feature/login/api
~/worktrees/feature/login/web
```

```bash
p wt feature/login            # this repo: create (from the default branch) or reuse the worktree
p wt feature/login api web    # several repos, by project name
p wt                          # fuzzy-pick a workspace to reopen
p wt ls                       # workspaces and their repos (* = uncommitted changes)
p wt rm [branch] [-f]         # remove a workspace's worktrees; branches are kept
p wt prune [-n] [-y]          # remove worktrees whose PR is merged or closed
p co [branch]                 # check a branch out in the primary checkout instead
```

New worktrees get copies of the primary checkout's untracked `.env*` files, and `direnv allow` when they have an `.envrc`. An existing branch (local or on `origin`) is checked out; otherwise it is created from `--base` (default: the repo's default branch).

The tmux session is named after the branch and has a window per repository plus `agent` (running your agent) and `term`, both rooted at the workspace so they see every repository. Reopening a workspace attaches to its session, adding windows for new repositories. Pass `--no-tmux`, or don't install tmux, to just `cd` there.

`prune` looks at every linked worktree of the repositories you have workspaces for (and the one you're in), including ones created by other tools. It keeps anything uncertain: locked, in use by a running process, uncommitted changes, no PR, an open PR, commits the PR doesn't contain, or ignored files that aren't regenerable or copies of the primary checkout's.

`p co` puts a branch in the primary checkout. If a worktree holds the branch, its uncommitted changes move over and the worktree is removed. Changes already in the primary checkout are stashed. Locked worktrees and unfinished merges or rebases are refused.

## Configuration

`config.json` in the platform config directory (`~/.config/pm/` on Linux, `~/Library/Application Support/pm/` on macOS):

```json
{
  "searchRoots": ["~/Documents"],
  "searchDepth": 2,
  "syncInterval": 300,
  "worktreeRoot": "~/worktrees",
  "agent": "pi"
}
```

- `searchRoots` / `searchDepth`: where to look for repositories, and how deep.
- `syncInterval`: seconds before the index is stale and a background sync starts.
- `worktreeRoot`: where branch workspaces live.
- `agent`: command for `p -a` and the `agent` window, e.g. `"claude"`.

### The index

Commands only read a SQLite index (in the platform data directory), so they return instantly. When it's older than `syncInterval`, a detached `p index` worker rescans your search roots and lists your GitHub repositories through `gh`, so repositories you haven't cloned show up in the picker too. A failed GitHub sync keeps what was indexed before and backs off (5 minutes, doubling up to an hour). A name that isn't indexed triggers a quick local rescan first. Set `PM_NO_BACKGROUND_SYNC=1` to turn the worker off.

## License

[MIT](LICENSE)
