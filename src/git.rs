use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::sys::{Paths, write_atomic};

pub fn run_git(paths: &Paths, args: &[String]) -> u8 {
    let status = Command::new("git")
        .arg(format!("--git-dir={}", paths.repo_dir.display()))
        .arg(format!("--work-tree={}", paths.home.display()))
        .args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status();

    match status {
        Ok(s) => s.code().unwrap_or(1) as u8,
        Err(e) => {
            eprintln!("kist: failed to execute git: {e}");
            1
        }
    }
}

pub fn git_output(paths: &Paths, args: &[&str]) -> Option<String> {
    let bytes = git_output_bytes(paths, args)?;
    String::from_utf8(bytes).ok()
}

pub fn git_output_bytes(paths: &Paths, args: &[&str]) -> Option<Vec<u8>> {
    let out = Command::new("git")
        .arg(format!("--git-dir={}", paths.repo_dir.display()))
        .arg(format!("--work-tree={}", paths.home.display()))
        .args(args)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(out.stdout)
}

const INTERNAL_EXCLUDE_BEGIN: &str = "# BEGIN KIST INTERNAL-EXCLUDE";
const INTERNAL_EXCLUDE_END: &str = "# END KIST INTERNAL-EXCLUDE";

pub fn run_git_quiet(paths: &Paths, args: &[&str], label: &str) -> u8 {
    let out = Command::new("git")
        .arg(format!("--git-dir={}", paths.repo_dir.display()))
        .arg(format!("--work-tree={}", paths.home.display()))
        .args(args)
        .output();

    match out {
        Ok(o) if o.status.success() => 0,
        Ok(o) => {
            let _ = io::stderr().write_all(&o.stderr);
            eprintln!("kist: {label} failed");
            o.status.code().unwrap_or(1) as u8
        }
        Err(e) => {
            eprintln!("kist: failed to run {label}: {e}");
            1
        }
    }
}

fn canonicalize_best_effort(path: &Path) -> Option<PathBuf> {
    if let Ok(canon) = fs::canonicalize(path) {
        return Some(canon);
    }
    let mut missing = Vec::new();
    let mut cur = path;
    loop {
        let name = cur.file_name()?;
        missing.push(name);
        cur = cur.parent()?;
        if let Ok(mut canon) = fs::canonicalize(cur) {
            for part in missing.into_iter().rev() {
                canon.push(part);
            }
            return Some(canon);
        }
    }
}

fn strip_home_prefix(home: &Path, target: &Path) -> Option<PathBuf> {
    if let Ok(rel) = target.strip_prefix(home) {
        return Some(rel.to_path_buf());
    }
    let canon_home = canonicalize_best_effort(home)?;
    let canon_target = canonicalize_best_effort(target)?;
    canon_target
        .strip_prefix(&canon_home)
        .ok()
        .map(Path::to_path_buf)
}

fn internal_prefixes(paths: &Paths) -> Vec<PathBuf> {
    if paths.data_dir == paths.home {
        return vec![PathBuf::new()];
    }
    let backup_dir = paths.data_dir.join("backup");
    let dirs = [
        paths.data_dir.clone(),
        paths.repo_dir.clone(),
        backup_dir,
        paths.config_dir.join("hooks"),
        paths.config_dir.join("meta"),
    ];
    dirs.iter()
        .filter_map(|dir| strip_home_prefix(&paths.home, dir))
        .collect()
}

fn is_internal_with_prefixes(prefixes: &[PathBuf], rel: &str) -> bool {
    if rel.is_empty() {
        return prefixes.iter().any(|p| p.as_os_str().is_empty());
    }
    let rel_path = Path::new(rel);
    prefixes.iter().any(|prefix| {
        prefix.as_os_str().is_empty()
            || rel_path.starts_with(prefix)
            || prefix.starts_with(rel_path)
    })
}

pub fn is_internal_rel_path(paths: &Paths, rel: &str) -> bool {
    let prefixes = internal_prefixes(paths);
    is_internal_with_prefixes(&prefixes, rel)
}

fn check_rel_entries(paths: &Paths, raw: &[u8], source: &str) -> Result<(), String> {
    let prefixes = internal_prefixes(paths);
    for entry in raw.split(|&b| b == 0).filter(|s| !s.is_empty()) {
        let rel = std::str::from_utf8(entry).map_err(|_| {
            format!(
                "non-UTF-8 path in {source} cannot be checked: {}",
                String::from_utf8_lossy(entry)
            )
        })?;
        if is_internal_with_prefixes(&prefixes, rel) {
            return Err(format!(
                "refusing to check out internal path from repository: {rel}"
            ));
        }
    }
    Ok(())
}

pub fn assert_no_internal_tree_paths(paths: &Paths, rev: &str) -> Result<(), String> {
    // --full-tree keeps the listing repo-root-relative regardless of cwd.
    let raw = git_output_bytes(
        paths,
        &["ls-tree", "-r", "-z", "--name-only", "--full-tree", rev],
    )
    .ok_or_else(|| format!("could not list tree {rev}"))?;
    check_rel_entries(paths, &raw, "repository tree")
}

pub fn resolve_commitish(paths: &Paths, arg: &str) -> Option<String> {
    let spec = format!("{arg}^{{commit}}");
    git_output(paths, &["rev-parse", "--verify", "--quiet", &spec])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn guard_local_trees(paths: &Paths) -> Result<(), String> {
    if let Some(sha) = resolve_commitish(paths, "HEAD") {
        assert_no_internal_tree_paths(paths, &sha)?;
    }
    let refs = git_output(paths, &["for-each-ref", "--format=%(objectname)"])
        .ok_or_else(|| "could not list refs".to_string())?;
    for sha in refs.lines().filter(|l| !l.trim().is_empty()) {
        assert_no_internal_tree_paths(paths, sha.trim())?;
    }
    let fetch_head = paths.repo_dir.join("FETCH_HEAD");
    match fs::read(&fetch_head) {
        Ok(bytes) if bytes.iter().any(|b| !b.is_ascii_whitespace()) => {
            let text = std::str::from_utf8(&bytes)
                .map_err(|_| "non-UTF-8 content in FETCH_HEAD".to_string())?;
            let first = text
                .lines()
                .find(|l| !l.trim().is_empty())
                .and_then(|l| l.split_whitespace().next());
            if let Some(sha) = first {
                assert_no_internal_tree_paths(paths, sha)?;
            }
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("failed to read {}: {e}", fetch_head.display())),
    }
    let index = git_output_bytes(paths, &["ls-files", "-z", "--full-name"])
        .ok_or_else(|| "could not list index files".to_string())?;
    check_rel_entries(paths, &index, "repository index")
}

// Keep the repository and backup directories out of `git add -A`.
fn ensure_internal_excludes(paths: &Paths) -> Result<(), String> {
    let backup_dir = paths.data_dir.join("backup");
    let mut entries = Vec::new();
    for dir in [paths.repo_dir.as_path(), backup_dir.as_path()] {
        if let Some(rel) = strip_home_prefix(&paths.home, dir)
            && let Some(s) = rel.to_str()
            && !s.is_empty()
        {
            entries.push(format!("/{s}/"));
        }
    }

    let exclude_path = paths.repo_dir.join("info").join("exclude");
    let existing = match fs::read_to_string(&exclude_path) {
        Ok(c) => c,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("failed to read {}: {e}", exclude_path.display())),
    };

    let mut cleaned = String::new();
    let mut inside = false;
    let mut had_block = false;
    for line in existing.lines() {
        if line.trim() == INTERNAL_EXCLUDE_BEGIN {
            inside = true;
            had_block = true;
            continue;
        }
        if line.trim() == INTERNAL_EXCLUDE_END {
            inside = false;
            continue;
        }
        if !inside {
            cleaned.push_str(line);
            cleaned.push('\n');
        }
    }

    if entries.is_empty() && !had_block {
        return Ok(());
    }

    if !entries.is_empty() {
        if !cleaned.is_empty() && !cleaned.ends_with("\n\n") {
            cleaned.push('\n');
        }
        cleaned.push_str(INTERNAL_EXCLUDE_BEGIN);
        cleaned.push('\n');
        for entry in entries {
            cleaned.push_str(&entry);
            cleaned.push('\n');
        }
        cleaned.push_str(INTERNAL_EXCLUDE_END);
        cleaned.push('\n');
    }

    write_atomic(&exclude_path, cleaned.as_bytes(), 0o644)
        .map_err(|e| format!("failed to update {}: {e}", exclude_path.display()))
}

pub fn configure_repo(paths: &Paths) -> u8 {
    let home_str = paths.home.to_string_lossy().into_owned();
    let settings = [
        ("status.showUntrackedFiles", "no"),
        ("core.bare", "false"),
        ("core.worktree", home_str.as_str()),
    ];
    for (key, val) in settings {
        let res = run_git(paths, &["config".into(), key.into(), val.into()]);
        if res != 0 {
            eprintln!("kist: failed to set git config {key}");
            return res;
        }
    }
    if let Err(e) = ensure_internal_excludes(paths) {
        eprintln!("kist: {e}");
        return 1;
    }
    0
}

pub fn cmd_init(paths: &Paths, force: bool) -> u8 {
    if paths.repo_dir.exists() && !force {
        eprintln!(
            "kist: repository already exists at {} (use -f to reinitialize)",
            paths.repo_dir.display()
        );
        return 1;
    }

    if let Err(e) = fs::create_dir_all(&paths.data_dir) {
        eprintln!("kist: failed to create data directory: {e}");
        return 1;
    }

    let status = Command::new("git")
        .args(["init", "--bare"])
        .arg(&paths.repo_dir)
        .status();

    match status {
        Ok(s) if s.success() => {}
        Ok(s) => return s.code().unwrap_or(1) as u8,
        Err(e) => {
            eprintln!("kist: failed to run git init: {e}");
            return 1;
        }
    }

    let cfg = configure_repo(paths);
    if cfg != 0 {
        return cfg;
    }

    println!(
        "Initialized kist repository in {}",
        paths.repo_dir.display()
    );
    0
}

pub fn cmd_list(paths: &Paths, all: bool) -> u8 {
    if all {
        // `:/` + --full-name: list everything, cwd-independently and root-relative.
        return run_git(
            paths,
            &[
                "ls-files".into(),
                "--full-name".into(),
                "--".into(),
                ":/".into(),
            ],
        );
    }
    let cwd = match env::current_dir() {
        Ok(cwd) => cwd,
        Err(e) => {
            eprintln!("kist: failed to determine current directory: {e}");
            return 1;
        }
    };
    let Some(rel_path) = strip_home_prefix(&paths.home, &cwd) else {
        eprintln!(
            "kist: current directory is outside $HOME: {}",
            cwd.display()
        );
        return 1;
    };
    let rel = rel_path.to_string_lossy().into_owned();
    let Some(bytes) = git_output_bytes(paths, &["ls-files", "-z", "--full-name", "--", ":/"])
    else {
        eprintln!("kist: failed to list tracked files");
        return 1;
    };
    // Filter in Rust: a pathspec would be resolved against cwd by git.
    let prefix = format!("{rel}/");
    let stdout = io::stdout();
    let mut out = stdout.lock();
    for raw in bytes.split(|&b| b == 0).filter(|s| !s.is_empty()) {
        let matched = rel.is_empty() || raw == rel.as_bytes() || raw.starts_with(prefix.as_bytes());
        if matched
            && out
                .write_all(raw)
                .and_then(|()| out.write_all(b"\n"))
                .is_err()
        {
            eprintln!("kist: failed to write file list");
            return 1;
        }
    }
    0
}

pub fn cmd_enter(paths: &Paths, cmd_args: &[String]) -> u8 {
    let shell = env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string());
    let mut cmd = if cmd_args.is_empty() {
        println!(
            "Entering kist subshell (GIT_DIR={}). Type 'exit' to leave.",
            paths.repo_dir.display()
        );
        Command::new(&shell)
    } else {
        let mut c = Command::new(&cmd_args[0]);
        c.args(&cmd_args[1..]);
        c
    };

    let status = cmd
        .env("GIT_DIR", &paths.repo_dir)
        .env("GIT_WORK_TREE", &paths.home)
        .env("KIST_SHELL", "1")
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status();

    match status {
        Ok(s) => s.code().unwrap_or(1) as u8,
        Err(e) => {
            eprintln!("kist: failed to launch shell: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_internal_rel_path;
    use crate::sys::Paths;
    use std::fs;

    #[test]
    fn internal_rel_paths_are_detected() {
        let root = std::env::temp_dir().join(format!("kist-unit-{}-internal", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        let data = home.join(".local/share/kist");
        let paths = Paths {
            home: home.clone(),
            data_dir: data.clone(),
            config_dir: home.join(".config/kist"),
            repo_dir: data.join("repo.git"),
            archive_file: data.join("archive"),
            alts_state_file: data.join("repo.git").join("kist-alts"),
            meta_state_file: data.join("repo.git").join("kist-meta-state"),
        };
        for rel in [
            ".local/share/kist/repo.git/config",
            ".local/share/kist/repo.git",
            ".local/share/kist/backup/x",
            ".local/share/kist/archive",
            ".config/kist/hooks/pre_alt",
            ".config/kist/meta/README.md",
            ".local",
            ".local/share",
            ".config",
        ] {
            assert!(is_internal_rel_path(&paths, rel), "{rel}");
        }
        for rel in [
            ".bashrc",
            ".local/share/other",
            ".config/app/foo",
            ".config/kist/bootstrap",
            ".config/kist/encrypt",
            ".config/kist/hide",
            ".localx",
        ] {
            assert!(!is_internal_rel_path(&paths, rel), "{rel}");
        }
        let mut home_data = paths.clone();
        home_data.data_dir = home_data.home.clone();
        assert!(is_internal_rel_path(&home_data, ".bashrc"));
        let _ = fs::remove_dir_all(&root);
    }
}
