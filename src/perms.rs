use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use crate::encrypt;
use crate::sys::{Paths, git_config_bool, has_symlink_ancestor, is_safe_rel_path};

pub fn auto_perms(paths: &Paths) -> u8 {
    if git_config_bool(paths, "kist.auto-perms", true) {
        cmd_perms(paths)
    } else {
        0
    }
}

pub fn cmd_perms(paths: &Paths) -> u8 {
    let mut had_error = false;

    let ssh_dir = paths.home.join(".ssh");
    match fs::symlink_metadata(&ssh_dir) {
        Ok(meta) if meta.file_type().is_symlink() => {
            eprintln!("kist: skipping symlink in perms: {}", ssh_dir.display());
        }
        Ok(meta) if meta.file_type().is_dir() => {
            apply_mode(&ssh_dir, 0o700, &mut had_error);
            match fs::read_dir(&ssh_dir) {
                Ok(entries) => {
                    for entry in entries {
                        let Ok(entry) = entry else {
                            eprintln!("kist: failed to read entry in {}", ssh_dir.display());
                            had_error = true;
                            continue;
                        };
                        let path = entry.path();
                        let Ok(emeta) = fs::symlink_metadata(&path) else {
                            eprintln!("kist: failed to stat {}", path.display());
                            had_error = true;
                            continue;
                        };
                        if emeta.file_type().is_symlink() {
                            eprintln!("kist: skipping symlink in perms: {}", path.display());
                            continue;
                        }
                        if !emeta.file_type().is_file() {
                            continue;
                        }
                        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                        if name.ends_with(".pub")
                            || name == "known_hosts"
                            || name == "known_hosts.old"
                            || name == "authorized_keys"
                            || name == "config"
                        {
                            continue;
                        }
                        apply_mode(&path, 0o600, &mut had_error);
                    }
                }
                Err(e) => {
                    eprintln!("kist: failed to read {}: {e}", ssh_dir.display());
                    had_error = true;
                }
            }
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => {
            eprintln!("kist: failed to stat {}: {e}", ssh_dir.display());
            had_error = true;
        }
    }

    let gnupg_dir = paths.home.join(".gnupg");
    match fs::symlink_metadata(&gnupg_dir) {
        Ok(meta) if meta.file_type().is_symlink() => {
            eprintln!("kist: skipping symlink in perms: {}", gnupg_dir.display());
        }
        Ok(meta) if meta.file_type().is_dir() => {
            apply_mode(&gnupg_dir, 0o700, &mut had_error);
            secure_dir_recursive(&gnupg_dir, &mut had_error);
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => {
            eprintln!("kist: failed to stat {}: {e}", gnupg_dir.display());
            had_error = true;
        }
    }

    match fs::symlink_metadata(&paths.archive_file) {
        Ok(meta) if meta.file_type().is_symlink() => {
            eprintln!(
                "kist: skipping symlink in perms: {}",
                paths.archive_file.display()
            );
        }
        Ok(meta) if meta.file_type().is_file() => {
            apply_mode(&paths.archive_file, 0o600, &mut had_error);
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => {
            eprintln!("kist: failed to stat {}: {e}", paths.archive_file.display());
            had_error = true;
        }
    }

    let encrypt_cfg = paths.config_dir.join("encrypt");
    if encrypt_cfg.is_file() {
        match encrypt::resolve_encrypt_files(paths, false) {
            Ok(secret_files) => {
                for rel in secret_files {
                    if !is_safe_rel_path(&rel) {
                        continue;
                    }
                    match has_symlink_ancestor(&paths.home, &rel) {
                        Ok(true) => {
                            eprintln!("kist: skipping path with symlink ancestor: {rel}");
                            continue;
                        }
                        Err(e) => {
                            eprintln!("kist: {e}");
                            had_error = true;
                            continue;
                        }
                        Ok(false) => {}
                    }
                    let full = paths.home.join(&rel);
                    match fs::symlink_metadata(&full) {
                        Ok(meta) if meta.file_type().is_symlink() => {
                            eprintln!("kist: skipping symlink in perms: {}", full.display());
                        }
                        Ok(meta) if meta.file_type().is_file() => {
                            apply_mode(&full, 0o600, &mut had_error);
                        }
                        Ok(_) => {}
                        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                        Err(e) => {
                            eprintln!("kist: failed to stat {}: {e}", full.display());
                            had_error = true;
                        }
                    }
                }
            }
            Err(e) => {
                eprintln!("kist: {e}");
                had_error = true;
            }
        }
    }

    u8::from(had_error)
}

fn secure_dir_recursive(dir: &Path, had_error: &mut bool) {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("kist: failed to read {}: {e}", dir.display());
            *had_error = true;
            return;
        }
    };
    for entry in entries {
        let Ok(entry) = entry else {
            eprintln!("kist: failed to read entry in {}", dir.display());
            *had_error = true;
            continue;
        };
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) => {
                eprintln!("kist: failed to stat {}: {e}", path.display());
                *had_error = true;
                continue;
            }
        };
        if meta.file_type().is_symlink() {
            eprintln!("kist: skipping symlink in perms: {}", path.display());
            continue;
        }
        if meta.file_type().is_dir() {
            apply_mode(&path, 0o700, had_error);
            secure_dir_recursive(&path, had_error);
        } else if meta.file_type().is_file() {
            apply_mode(&path, 0o600, had_error);
        }
    }
}

fn apply_mode(path: &Path, mode: u32, had_error: &mut bool) {
    if let Err(e) = fs::set_permissions(path, fs::Permissions::from_mode(mode)) {
        eprintln!("kist: failed to chmod {:o} {}: {e}", mode, path.display());
        *had_error = true;
    }
}
