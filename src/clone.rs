use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::git::{
    assert_no_internal_tree_paths, configure_repo, git_output, git_output_bytes, run_git,
    run_git_quiet,
};
use crate::sys::{Paths, is_safe_rel_path, move_file_safe};

pub fn cmd_clone(paths: &Paths, url: &str, branch: Option<&str>) -> u8 {
    if paths.repo_dir.exists() {
        eprintln!(
            "kist: repository already exists at {}",
            paths.repo_dir.display()
        );
        return 1;
    }

    if let Err(e) = fs::create_dir_all(&paths.data_dir) {
        eprintln!("kist: failed to create data directory: {e}");
        return 1;
    }

    let mut clone_args = vec!["clone".to_string(), "--bare".to_string()];
    if let Some(b) = branch {
        clone_args.push("-b".to_string());
        clone_args.push(b.to_string());
    }
    clone_args.push("--".to_string());
    clone_args.push(url.to_string());
    clone_args.push(paths.repo_dir.to_string_lossy().into_owned());

    let status = Command::new("git").args(&clone_args).status();
    match status {
        Ok(s) if s.success() => {}
        Ok(s) => {
            let _ = fs::remove_dir_all(&paths.repo_dir);
            return s.code().unwrap_or(1) as u8;
        }
        Err(e) => {
            let _ = fs::remove_dir_all(&paths.repo_dir);
            eprintln!("kist: failed to run git clone: {e}");
            return 1;
        }
    }

    let cfg = configure_repo(paths);
    if cfg != 0 {
        let _ = fs::remove_dir_all(&paths.repo_dir);
        return cfg;
    }

    // A --bare clone creates no remote-tracking refs, so pull would have no upstream.
    let fetch_cfg = run_git(
        paths,
        &[
            "config".into(),
            "remote.origin.fetch".into(),
            "+refs/heads/*:refs/remotes/origin/*".into(),
        ],
    );
    if fetch_cfg != 0 {
        let _ = fs::remove_dir_all(&paths.repo_dir);
        return fetch_cfg;
    }
    if run_git_quiet(paths, &["fetch", "origin"], "git fetch origin") == 0
        && let Some(head_ref) = git_output(paths, &["symbolic-ref", "--short", "HEAD"])
    {
        let branch_name = head_ref.trim();
        let remote_ref = format!("refs/remotes/origin/{branch_name}");
        if !branch_name.is_empty()
            && git_output(paths, &["show-ref", "--verify", "--quiet", &remote_ref]).is_some()
        {
            let upstream = format!("origin/{branch_name}");
            let _ = run_git_quiet(
                paths,
                &["branch", "--set-upstream-to", &upstream, branch_name],
                "git branch --set-upstream-to",
            );
        }
    }

    if let Err(e) = assert_no_internal_tree_paths(paths, "HEAD") {
        eprintln!("kist: {e}");
        let _ = fs::remove_dir_all(&paths.repo_dir);
        return 1;
    }

    let checkout = Command::new("git")
        .arg(format!("--git-dir={}", paths.repo_dir.display()))
        .arg(format!("--work-tree={}", paths.home.display()))
        .arg("checkout")
        .output();

    match checkout {
        Ok(o) if o.status.success() => {
            println!("Cloned dotfiles into {}", paths.home.display());
            0
        }
        Ok(_) => {
            let (backup_root, moved) = match backup_conflicts(paths) {
                Ok(res) => res,
                Err(e) => {
                    eprintln!("kist: failed to back up conflicting files: {e}");
                    let _ = fs::remove_dir_all(&paths.repo_dir);
                    return 1;
                }
            };
            let res = run_git(paths, &["checkout".into()]);
            if res == 0 {
                println!("Cloned dotfiles into {}", paths.home.display());
            } else {
                if !moved.is_empty() {
                    eprintln!("kist: checkout failed; restoring backed-up files...");
                    let restored_all = rollback_backups(&backup_root, &moved);
                    if !restored_all {
                        eprintln!(
                            "kist: some backups could not be restored and remain at {}",
                            backup_root.display()
                        );
                    }
                }
                let _ = fs::remove_dir_all(&paths.repo_dir);
            }
            res
        }
        Err(e) => {
            let _ = fs::remove_dir_all(&paths.repo_dir);
            eprintln!("kist: failed to run git checkout: {e}");
            1
        }
    }
}

fn backup_conflicts(paths: &Paths) -> Result<(PathBuf, Vec<(PathBuf, PathBuf)>), String> {
    let raw_files = git_output_bytes(paths, &["ls-tree", "-r", "-z", "--name-only", "HEAD"])
        .ok_or_else(|| "could not list HEAD files".to_string())?;

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let backup_root = paths.data_dir.join("backup").join(ts.to_string());
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();

    for entry in raw_files.split(|&b| b == 0).filter(|s| !s.is_empty()) {
        let rel = std::str::from_utf8(entry)
            .map_err(|_| "HEAD contains a non-UTF-8 path that cannot be backed up".to_string())?;
        if !is_safe_rel_path(rel) {
            if !rollback_backups(&backup_root, &moved) {
                eprintln!(
                    "kist: partial rollback; remaining backups kept at {}",
                    backup_root.display()
                );
            }
            return Err(format!("unsafe path in HEAD: {rel}"));
        }
        let src = paths.home.join(rel);
        if src.symlink_metadata().is_ok() {
            let dst = backup_root.join(rel);
            if let Err(e) = move_file_safe(&src, &dst) {
                let restored = rollback_backups(&backup_root, &moved);
                if !restored {
                    eprintln!(
                        "kist: partial rollback; remaining backups kept at {}",
                        backup_root.display()
                    );
                }
                return Err(e);
            }
            moved.push((src, dst));
        }
    }

    if !moved.is_empty() {
        println!("Backed up conflicting files to {}", backup_root.display());
    }
    Ok((backup_root, moved))
}

fn rollback_backups(backup_root: &Path, moved: &[(PathBuf, PathBuf)]) -> bool {
    let mut all_ok = true;
    for (src, dst) in moved.iter().rev() {
        if let Err(e) = move_file_safe(dst, src) {
            eprintln!("kist: failed to restore backup: {e}");
            all_ok = false;
        }
    }
    if all_ok {
        let _ = fs::remove_dir_all(backup_root);
    }
    all_ok
}
