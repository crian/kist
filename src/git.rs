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
        run_git(paths, &["ls-files".into()])
    } else {
        let cwd = env::current_dir().unwrap_or_else(|_| paths.home.clone());
        let rel = strip_home_prefix(&paths.home, &cwd)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        if rel.is_empty() {
            run_git(paths, &["ls-files".into()])
        } else {
            run_git(paths, &["ls-files".into(), "--".into(), rel])
        }
    }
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
