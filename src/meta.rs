use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::git::{git_output, git_output_bytes, run_git, run_git_quiet};
use crate::sys::{Paths, git_config_bool, has_symlink_ancestor, is_safe_rel_path, write_atomic};

pub fn apply_hide(paths: &Paths) -> u8 {
    let hide_file = paths.config_dir.join("hide");
    let content = match fs::read_to_string(&hide_file) {
        Ok(c) => c,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            eprintln!("kist: failed to read {}: {e}", hide_file.display());
            return 1;
        }
    };

    let mut patterns = vec!["/*".to_string()];
    for line in content.lines().map(str::trim) {
        if !line.is_empty() && !line.starts_with('#') {
            let normalized = if line.starts_with('/') {
                line.to_string()
            } else {
                format!("/{line}")
            };
            patterns.push(format!("!{normalized}"));
        }
    }

    if patterns.len() > 1 {
        // No `init`: it writes `/*` + `!/*/` first and removes every tracked subdirectory.
        let mut args: Vec<&str> = vec!["sparse-checkout", "set", "--no-cone", "--"];
        args.extend(patterns.iter().map(String::as_str));
        run_git_quiet(paths, &args, "git sparse-checkout set")
    } else if git_config_bool(paths, "core.sparseCheckout", false) {
        run_git_quiet(
            paths,
            &["sparse-checkout", "disable"],
            "git sparse-checkout disable",
        )
    } else {
        0
    }
}

fn read_hide_targets(paths: &Paths) -> Result<Vec<String>, String> {
    let hide_file = paths.config_dir.join("hide");
    let content = match fs::read_to_string(&hide_file) {
        Ok(c) => c,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("failed to read {}: {e}", hide_file.display())),
    };

    Ok(content
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.trim_matches('/').to_string())
        .filter(|l| !l.is_empty())
        .collect())
}

pub fn restore_meta(paths: &Paths) -> u8 {
    let targets = match read_hide_targets(paths) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("kist: {e}");
            return 1;
        }
    };
    if targets.is_empty() {
        return 0;
    }

    let mut ls_args: Vec<&str> = vec!["ls-tree", "-r", "-z", "HEAD", "--"];
    for t in &targets {
        ls_args.push(t.as_str());
    }

    let Some(tree_bytes) = git_output_bytes(paths, &ls_args) else {
        eprintln!("kist: failed to list meta files in HEAD");
        return 1;
    };

    let meta_dir = paths.config_dir.join("meta");
    match fs::symlink_metadata(&meta_dir) {
        Ok(m) if m.file_type().is_symlink() || !m.file_type().is_dir() => {
            eprintln!(
                "kist: refusing to write meta files: {} is not a directory",
                meta_dir.display()
            );
            return 1;
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => {
            eprintln!("kist: failed to stat {}: {e}", meta_dir.display());
            return 1;
        }
    }
    let mut meta_state = load_meta_state(&paths.meta_state_file);
    let mut state_changed = false;
    let mut had_error = false;

    for raw in tree_bytes.split(|&b| b == 0).filter(|s| !s.is_empty()) {
        let Ok(entry) = std::str::from_utf8(raw) else {
            eprintln!("kist: skipping non-UTF-8 meta entry");
            continue;
        };
        let Some((header, rel)) = entry.split_once('\t') else {
            continue;
        };
        let mut parts = header.split_whitespace();
        let git_mode = parts.next().unwrap_or("100644");
        let obj_type = parts.next().unwrap_or("");
        let head_sha = parts.next().unwrap_or("");
        if obj_type != "blob" || head_sha.is_empty() {
            continue;
        }
        if !is_safe_rel_path(rel) {
            eprintln!("kist: skipping unsafe meta path: {rel}");
            continue;
        }
        match has_symlink_ancestor(&meta_dir, rel) {
            Ok(true) => {
                eprintln!("kist: refusing to write meta file through symlink ancestor: {rel}");
                had_error = true;
                continue;
            }
            Err(e) => {
                eprintln!("kist: {e}");
                had_error = true;
                continue;
            }
            Ok(false) => {}
        }

        let perm_mode = if git_mode == "100755" { 0o755 } else { 0o644 };
        let dest = meta_dir.join(rel);

        let action = match fs::symlink_metadata(&dest) {
            Ok(m) if m.file_type().is_symlink() || m.file_type().is_dir() => {
                eprintln!(
                    "kist: refusing to overwrite non-regular file in meta: {}",
                    dest.display()
                );
                continue;
            }
            Ok(_) => {
                let local_sha = hash_file_only(paths, &dest);
                if local_sha.as_deref() == Some(head_sha) {
                    if meta_state.get(rel).map(String::as_str) != Some(head_sha) {
                        meta_state.insert(rel.to_string(), head_sha.to_string());
                        state_changed = true;
                    }
                    continue;
                }
                if local_sha.is_some()
                    && meta_state.get(rel) == local_sha.as_ref()
                    && !is_staged_in_index(paths, rel)
                {
                    "Updated"
                } else {
                    eprintln!(
                        "kist: skipping modified meta file (local edits preserved): {}",
                        dest.display()
                    );
                    continue;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => "Restored",
            Err(e) => {
                eprintln!("kist: failed to stat {}: {e}", dest.display());
                had_error = true;
                continue;
            }
        };

        let spec = format!("HEAD:{rel}");
        let out = Command::new("git")
            .arg(format!("--git-dir={}", paths.repo_dir.display()))
            .args(["show", &spec])
            .output();

        match out {
            Ok(o) if o.status.success() => {
                if let Err(e) = write_atomic(&dest, &o.stdout, perm_mode) {
                    eprintln!("kist: failed to write meta file {}: {e}", dest.display());
                    had_error = true;
                } else {
                    meta_state.insert(rel.to_string(), head_sha.to_string());
                    state_changed = true;
                    println!("{action} meta file: {}", dest.display());
                }
            }
            Ok(_) => {
                eprintln!("kist: failed to read {spec} from repository");
                had_error = true;
            }
            Err(e) => {
                eprintln!("kist: failed to run git show {spec}: {e}");
                had_error = true;
            }
        }
    }

    if state_changed && let Err(e) = save_meta_state(&paths.meta_state_file, &meta_state) {
        eprintln!("kist: failed to save meta state: {e}");
        had_error = true;
    }

    u8::from(had_error)
}

pub fn refresh_meta_state(paths: &Paths) {
    let Ok(targets) = read_hide_targets(paths) else {
        return;
    };
    if targets.is_empty() {
        return;
    }

    let mut ls_args: Vec<&str> = vec!["ls-tree", "-r", "-z", "HEAD", "--"];
    for t in &targets {
        ls_args.push(t.as_str());
    }

    let Some(tree_bytes) = git_output_bytes(paths, &ls_args) else {
        return;
    };

    let meta_dir = paths.config_dir.join("meta");
    let mut meta_state = load_meta_state(&paths.meta_state_file);
    let mut changed = false;

    for raw in tree_bytes.split(|&b| b == 0).filter(|s| !s.is_empty()) {
        let Ok(entry) = std::str::from_utf8(raw) else {
            continue;
        };
        let Some((header, rel)) = entry.split_once('\t') else {
            continue;
        };
        let mut parts = header.split_whitespace();
        let _mode = parts.next();
        let obj_type = parts.next().unwrap_or("");
        let head_sha = parts.next().unwrap_or("");
        if obj_type != "blob" || head_sha.is_empty() || !is_safe_rel_path(rel) {
            continue;
        }
        let dest = meta_dir.join(rel);
        if let Ok(m) = fs::symlink_metadata(&dest)
            && m.file_type().is_file()
            && hash_file_only(paths, &dest).as_deref() == Some(head_sha)
            && meta_state.get(rel).map(String::as_str) != Some(head_sha)
        {
            meta_state.insert(rel.to_string(), head_sha.to_string());
            changed = true;
        }
    }

    if changed {
        let _ = save_meta_state(&paths.meta_state_file, &meta_state);
    }
}

fn hash_file_only(paths: &Paths, path: &Path) -> Option<String> {
    let path_str = path.to_str()?;
    let out = git_output(paths, &["hash-object", "--", path_str])?;
    let trimmed = out.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn is_staged_in_index(paths: &Paths, rel: &str) -> bool {
    git_output_bytes(paths, &["diff", "--cached", "--name-only", "-z", "--", rel])
        .is_some_and(|b| !b.is_empty())
}

fn load_meta_state(path: &Path) -> BTreeMap<String, String> {
    let Ok(bytes) = fs::read(path) else {
        return BTreeMap::new();
    };
    let mut map = BTreeMap::new();
    for entry in bytes.split(|&b| b == 0).filter(|s| !s.is_empty()) {
        if let Ok(text) = std::str::from_utf8(entry)
            && let Some((sha, rel)) = text.split_once('\t')
            && !sha.is_empty()
            && is_safe_rel_path(rel)
        {
            map.insert(rel.to_string(), sha.to_string());
        }
    }
    map
}

fn save_meta_state(path: &Path, state: &BTreeMap<String, String>) -> Result<(), String> {
    let mut body = Vec::new();
    for (rel, sha) in state {
        body.extend_from_slice(sha.as_bytes());
        body.push(b'\t');
        body.extend_from_slice(rel.as_bytes());
        body.push(0);
    }
    write_atomic(path, &body, 0o600)
}

pub fn cmd_meta_sync(paths: &Paths) -> u8 {
    let meta_dir = paths.config_dir.join("meta");
    match fs::symlink_metadata(&meta_dir) {
        Ok(m) if m.file_type().is_dir() => {}
        Ok(_) => {
            eprintln!(
                "kist: meta path is not a regular directory: {}",
                meta_dir.display()
            );
            return 1;
        }
        Err(_) => {
            eprintln!("kist: meta directory not found: {}", meta_dir.display());
            return 1;
        }
    }

    let mut files = Vec::new();
    if let Err(e) = collect_files(&meta_dir, &mut files) {
        eprintln!("kist: failed to scan meta directory: {e}");
        return 1;
    }

    if files.is_empty() {
        println!("No files found in {}.", meta_dir.display());
        return 0;
    }

    for path in files {
        let Ok(rel) = path.strip_prefix(&meta_dir) else {
            continue;
        };
        let Some(rel_str) = rel.to_str() else {
            eprintln!("kist: skipping non-UTF-8 meta path: {}", path.display());
            continue;
        };
        if !is_safe_rel_path(rel_str) {
            eprintln!("kist: skipping unsafe meta path: {rel_str}");
            continue;
        }
        let Some(path_str) = path.to_str() else {
            eprintln!("kist: skipping non-UTF-8 meta path: {}", path.display());
            continue;
        };

        let Some(hash) = git_output(paths, &["hash-object", "-w", "--", path_str]) else {
            eprintln!("kist: failed to hash {}", path.display());
            return 1;
        };
        let hash = hash.trim();

        let is_exec = fs::symlink_metadata(&path)
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false);
        let git_mode = if is_exec { "100755" } else { "100644" };

        let cacheinfo = format!("{git_mode},{hash},{rel_str}");
        let res = run_git(
            paths,
            &[
                "update-index".into(),
                "--add".into(),
                "--cacheinfo".into(),
                cacheinfo,
            ],
        );

        if res != 0 {
            return res;
        }
        println!("Staged to repo root: /{rel_str} ({git_mode})");
    }

    0
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if meta.file_type().is_symlink() {
            eprintln!("kist: skipping symlink in meta: {}", path.display());
            continue;
        }
        if meta.file_type().is_dir() {
            collect_files(&path, out)?;
        } else if meta.file_type().is_file() {
            out.push(path);
        }
    }
    Ok(())
}
