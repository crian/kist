# kist

A minimalist, single-binary Rust dotfile manager inspired by `yadm`.

`kist` wraps a bare Git repository directly against `$HOME` so you can use standard Git commands (`kist status`, `kist add`, `kist commit`, `kist push`) while adding quality-of-life features for multi-machine setups, encrypted secrets, and keeping `$HOME` clean.

## Features

- **Pure Git Passthrough**: Any unknown subcommand is forwarded directly to `git` with `--git-dir` and `--work-tree=$HOME`.
- **XDG-Compliant**: Stores the bare repo, internal state, and encrypted archive in `~/.local/share/kist/` and user configuration, meta files, and hooks in `~/.config/kist/`.
- **Alternates & Templates (`##`)**: Conditionally link or atomically render files based on `os`, `distro`, `hostname`, `user`, `class`, and `default`; `template` renders the file instead of linking it.
- **Atomic Secret Encryption**: Streams `tar` directly into `age` (default) or `gpg` into an exclusive `0600` temporary file, with staged decryption, automatic backups, and `info/exclude` protection.
- **Clean `$HOME` Meta Files**: Hide repository-root files (`/README.md`, `/LICENSE`, `/assets/`) from `$HOME` using `sparse-checkout` while editing them comfortably in `~/.config/kist/meta/`.
- **Safe Permissions & Opt-In Hooks**: Locks down real (non-symlink) files in `.ssh`, `.gnupg`, and configured secrets (`0700`/`0600`), and supports local opt-in `pre_<cmd>` / `post_<cmd>` hooks.
- **Diagnostics**: `doctor` reports paths, config, and external tools; `introspect` lists commands and config keys; `list` and `enter` inspect the repository.
- **Shell Completions**: bash, fish, and zsh.

## Installation

### Prebuilt binary

Static Linux x86_64 builds are attached to the [latest release](https://github.com/crian/kist/releases/latest):

```bash
curl -LO https://github.com/crian/kist/releases/latest/download/kist-x86_64-unknown-linux-musl.tar.gz
tar -xzf kist-x86_64-unknown-linux-musl.tar.gz
install -Dm755 kist-x86_64-unknown-linux-musl/kist ~/.local/bin/kist
```

The binary is statically linked against musl, so it runs on any Linux distribution. `git` (2.35 or newer for `hide`) and `tar` are still required at runtime; `age` or `gnupg` is required for encryption.

### From source

Requires Rust 1.88+ (`edition = "2024"` + let-chains).

```bash
cargo build --release
install -Dm755 target/release/kist ~/.local/bin/kist
```

### Shell completions

Shell completions are optional and live under `completions/`:

| Shell | Install as |
| :--- | :--- |
| bash | `~/.local/share/bash-completion/completions/kist` |
| fish | `~/.config/fish/completions/kist.fish` |
| zsh | `_kist` in any directory on `$fpath` |

## Quick Start

```bash
# Initialize a new repository
kist init

# Track dotfiles like normal Git
kist add ~/.config/fish/config.fish
kist commit -m "Add fish config"

# Optional: rename the default branch, then push
kist branch -M main
kist remote add origin git@github.com:user/dotfiles.git
kist push -u origin main

# On a new machine
kist clone git@github.com:user/dotfiles.git
```

If `kist clone` finds files that would be overwritten, they are moved to a unique `0700` directory under `~/.local/share/kist/backup/` (`clone-…`) before checkout.

## Alternates & Templates

Append `##` followed by comma-separated conditions to any tracked filename:

```text
~/.config/hypr/monitors.conf##hostname.desktop
~/.config/hypr/monitors.conf##hostname.laptop
~/.config/git/config##template
```

Supported conditions: `os.<name>`, `distro.<id>` (also falls back to `/etc/os-release` `ID_LIKE` with lower priority), `hostname.<host>`, `user.<name>`, `class.<name>`, `default`, `template` (alias `t`).

Set machine classes via Git config:

```bash
kist config --add local.class work
kist alt
```

Templates support `{{ kist.os }}`, `{{ kist.distro }}`, `{{ kist.hostname }}`, `{{ kist.user }}`, and `{{ kist.class }}`.

## Encryption

List paths or glob patterns (`*`, `**`, `?`, `[...]`, `!` excludes) relative to `$HOME` in `~/.config/kist/encrypt`:

```text
.ssh/*
!.ssh/*.pub
!.ssh/config
.netrc
```

Run `kist encrypt`, then commit `~/.local/share/kist/archive`. Restore on another machine with `kist decrypt` (or inspect with `kist decrypt -l`).

> **Security Note:** For public repositories, configure `kist.age-recipient` (public-key encryption) instead of passphrase mode (`age -p`), which can be brute-forced offline. Note that each `kist encrypt` produces a fresh ciphertext blob even if the underlying files did not change. During `kist decrypt`, the decrypted archive is temporarily written with `0600` permissions to `$XDG_RUNTIME_DIR` (RAM tmpfs on most Linux desktops, falling back to `KIST_DATA_DIR`) so its entries can be verified before extraction. Overwritten files are backed up to a unique `0700` directory under `~/.local/share/kist/backup/` (`decrypt-…`), with each backup file set to `0600`.

## Keeping `$HOME` Clean (`hide` & `meta`)

List repo-root paths to hide from `$HOME` in `~/.config/kist/hide`:

```text
/README.md
/LICENSE
/assets/
```

Place and edit those files in `~/.config/kist/meta/` (including subdirectories like `meta/assets/`), then stage them directly into the repository root:

```bash
kist meta
kist commit -m "Update README"
kist push
```

On `kist clone` and after the commands listed under [Automatic steps](#automatic-steps), hidden files are automatically excluded from `$HOME` and restored into `~/.config/kist/meta/`. Emptying or removing `~/.config/kist/hide` and running `kist hide` disables `sparse-checkout` again.

> **Note:** Upstream updates to meta files are applied automatically when a file in `~/.config/kist/meta/` has no local edits. Files with local edits are never overwritten automatically; to reset a modified meta file back to the repository version, delete the local file and run `kist hide`.

## Hooks

Executable scripts placed in `~/.config/kist/hooks/pre_<cmd>` or `post_<cmd>` are **disabled by default** so cloning a repository can never execute hooks automatically. To enable hooks on a trusted machine:

```bash
kist config kist.hooks true
```

Hooks never run during `kist clone` (use `~/.config/kist/bootstrap` with interactive confirmation instead).

## Configuration

All settings are stored locally in the repository Git config (`kist config <key> <value>`). For testing, `KIST_DATA_DIR` and `KIST_CONFIG_DIR` override the XDG data and config directories.

| Key | Default | Description |
| :--- | :--- | :--- |
| `local.class` | *(none)* | Machine class(es) for `##class.<name>` alternates |
| `kist.hooks` | `false` | Opt-in to running `~/.config/kist/hooks/{pre,post}_<cmd>` |
| `kist.auto-alt` | `true` | Automatically run `alt` as part of the [automatic steps](#automatic-steps) |
| `kist.auto-perms` | `true` | Automatically enforce permissions on `.ssh`, `.gnupg`, archive, and secrets (also part of the [automatic steps](#automatic-steps)) |
| `kist.cipher` | `age` | Encryption backend (`age` or `gpg`) |
| `kist.age-recipient` | *(none)* | Public `age` recipient (falls back to passphrase `-p` if unset) |
| `kist.age-identity` | *(none)* | Private `age` identity file path for `decrypt` |
| `kist.gpg-recipient` | *(none)* | GPG recipient (falls back to symmetric `-c` if unset) |

### Automatic steps

After `kist clone`, and after a successful `pull`, `checkout`, `switch`, `merge`, `rebase`, `reset`, `restore`, `stash`, `revert`, `cherry-pick` or `am`, kist re-applies, in this order:

1. the `hide` list (sparse-checkout),
2. meta files in `~/.config/kist/meta/`,
3. alternates (`alt`, unless `kist.auto-alt` is `false`),
4. permissions (unless `kist.auto-perms` is `false`).

Because `reset`, `restore` and `stash` are included, they can also create or refresh links and rendered templates. `alt` only prints something when it changes a file, and `kist alt -n` previews the planned actions without writing anything.

`alt` never silently destroys a file it did not create. A file that already sits at a target, a regular file where kist left a link, or a rendered template you edited by hand is moved first to a unique `0700` directory under `~/.local/share/kist/backup/` (`alt-…`).

## Security

- `clone` checks the HEAD tree before checkout and rejects internal paths (`~/.local/share/kist/`, `repo.git`, `backup`, `~/.config/kist/hooks/` and `~/.config/kist/meta/`, and their ancestors such as `.local` or `.config`); tracked files such as `~/.config/kist/bootstrap`, `encrypt`, and `hide` remain clonable. Conflicting files are backed up only after a pre-pass.
- `alt` skips internal targets with a warning and exit code 0. `decrypt` rejects internal paths in the staged archive; overwritten secrets are backed up with `0600` files.
- Checkout family (`checkout`, `switch`, `merge`, `rebase`, `reset`, `restore`, `stash`, `revert`, `cherry-pick`): before running, positional arguments that resolve to a commit have their tree checked, other positionals are checked as paths, and HEAD, all refs, the first `FETCH_HEAD` entry, and the index are checked for internal paths.
- `pull` takes no arguments (rejected with exit code 2) and runs `fetch` → resolve the current branch's upstream → guard → `merge <upstream>`; without an upstream it exits with a hint instead of merging. It always merges (rebase/`pull.ff` configuration is not replicated); use plain git if you need it.
- Backup directories are unique and `0700` (`<kind>-<nanos>-<pid>-<attempt>` under `~/.local/share/kist/backup/`); failed `alt` runs remove an empty backup root.
- kist's own options are parsed strictly: unknown options, missing values, and excess positionals exit with code 2 before paths are resolved or hooks run; `--` ends option parsing.

Known limits: `FETCH_HEAD` checks only the first entry; range/tree-ish forms and source options (`HEAD:sub`, `a..b`, `--source`, `-s`, `--onto`) are not handled specially, and option values are not parsed. Global git options, `bisect`/`clean`/`rm`/`mv`, `am`/`apply`, and `enter` are unguarded. Case-insensitive filesystems are not covered. Non-UTF-8 tree/index paths are rejected.

## License

MIT
