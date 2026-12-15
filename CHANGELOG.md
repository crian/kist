# Changelog

Format: [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.2.0] - 2026-12-16

### Security

- `clone` rejects HEAD trees containing internal paths (data dir,
  `repo.git`, `backup`, the `hooks/` and `meta/` subdirectories of the
  config dir, or their ancestors) before checkout and removes the
  cloned repository; tracked `bootstrap`/`encrypt`/`hide` files in the
  config dir remain clonable.
- `alt` skips internal targets with a warning and keeps exit code 0
  (candidates and stale entries).
- `decrypt` rejects staged files inside internal directories;
  overwritten secrets are backed up lazily with `0600` files and rolled
  back on failure.
- Checkout-family passthrough (`checkout`, `switch`, `merge`, `rebase`,
  `reset`, `restore`, `stash`, `revert`, `cherry-pick`) checks
  positional commit trees plus HEAD, all refs, all `FETCH_HEAD`
  entries, and the index before running git, independent of the
  current directory.
- Repository trees and index entries with non-UTF-8 paths are rejected
  by the guards; `alt` skips such entries.

### Changed

- `kist pull` takes no arguments (exit code 2 otherwise) and runs
  `fetch` → resolve upstream → internal-path guard →
  `merge <upstream>`.
- Parse kist's own subcommand options strictly: unknown options,
  missing values, excess positionals, a missing `clone` URL,
  conflicting `--bootstrap`/`--no-bootstrap`, and a missing/unknown
  `introspect` category exit with code 2 before paths or hooks.

### Fixed

- Clone of an empty repository now succeeds instead of failing on the
  unborn HEAD.
- `kist pull` merges the current branch's upstream instead of
  `FETCH_HEAD`; without an upstream it aborts with a hint, naming a
  detached HEAD or a configured but missing upstream ("does not
  exist") instead.
- Path arguments are no longer rejected as internal paths, so e.g.
  `kist restore -- .config` works like plain git.
- Create backup directories uniquely (`<kind>-<nanos>-<pid>-<attempt>`)
  with `0700` on root and directory, so backups in the same second no
  longer collide.
- Failed `clone`/`alt` backups clean up their (possibly empty) backup
  root; non-empty backups are kept.
- Fix shell completions: `help` no longer suggests subcommands, and
  bash/fish complete `--help`/`--version`.
- `alt` mode-only fixes now only `chmod` instead of rewriting the
  file, so inode, mtime, and hardlinks survive.
- `list` from a subdirectory lists that directory's files (paths
  relative to `$HOME`); outside `$HOME` it fails instead of listing
  everything.
- `hide`/`meta` restore fails when HEAD cannot be listed and refuses
  a symlinked or non-directory `meta` root.
- `perms` now also sets `0600` on `.ssh/config` and
  `.ssh/authorized_keys`.
- `doctor` requires `tar` and the configured cipher tool (`age` or `gpg`)
  only when encryption is in use, and reports git older than 2.35 as
  too old when `hide` is active.
- Release workflow fails on a tag/Cargo version mismatch and extracts
  release notes by literal version prefix instead of a regex.

### Notes

- Known limits: range/tree-ish forms and source options (`HEAD:sub`,
  `a..b`, `--source`, `-s`, `--onto`) are not handled specially and
  option values are not parsed. Global git options,
  `bisect`/`clean`/`rm`/`mv`, `am`/`apply`, and `enter` are unguarded.
  Case-insensitive filesystems are not covered.

## [0.1.1] - 2026-12-12

### Fixed

- `hide` no longer deletes and re-creates every tracked file below `$HOME`
  on first use; `sparse-checkout set --no-cone` replaces the `init` step.

## [0.1.0] - 2026-12-12

First public release.

### Added

- Bare-repo dotfile manager against `$HOME`; unknown subcommands are passed
  through to `git` with `--git-dir` and `--work-tree`.
- XDG-compliant layout: repository and archive in `~/.local/share/kist/`,
  configuration in `~/.config/kist/`.
- `##` alternates with scoring by `hostname`, `user`, `class`, `distro`
  (including `/etc/os-release` `ID_LIKE`), `os`, `default`.
- Template rendering for `{{ kist.os }}`, `distro`, `hostname`, `user`, `class`.
- `encrypt`/`decrypt` with `age` (default) or `gpg`, streamed through `tar`:
  exclusive `0600` temporary archive, atomic replacement, staged decryption
  with backups, and archive verification before extraction.
- `perms` for `0700`/`0600` on `.ssh`, `.gnupg`, the archive, and configured
  secrets.
- `hide`/`meta` using `sparse-checkout --no-cone`; repo-root files are mirrored
  to `~/.config/kist/meta/`, local edits are preserved, upstream updates applied
  when untouched.
- `bootstrap` script, opt-in `pre_<cmd>`/`post_<cmd>` hooks with
  `KIST_EXIT_CODE`, `doctor`, `introspect`, `list`, `enter`.
- Shell completions for bash, fish, and zsh.
- End-to-end test suite (12 integration tests) and unit tests (8).

### Security

- Hooks are disabled by default and never run during `clone`.
- All write paths validate relative paths and refuse to traverse symlinks;
  `perms` skips symlinks instead of following them.
- `tar` is invoked with `--` and `./`-prefixed names to prevent option
  injection from filenames.
- The alternates state lives in `repo.git/` and is excluded from `git add -A`
  together with the backup directory.
- Non-UTF-8 command-line arguments fail with exit code 2 instead of panicking.

### Notes

- Requires Rust 1.88 (`edition = "2024"`, let-chains).
- `git` and `tar` are required; `age` or `gnupg` is required for encryption.
