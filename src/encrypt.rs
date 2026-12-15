use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{self, Command, Stdio};
use std::time::Duration;

use crate::git::is_internal_rel_path;
use crate::perms;
use crate::sys::{
    Paths, create_backup_dir, create_exclusive_temp_dir, create_exclusive_temp_file,
    git_config_get, has_symlink_ancestor, is_safe_rel_path, move_file_safe, write_atomic,
};

const EXCLUDE_BEGIN: &str = "# BEGIN KIST AUTO-EXCLUDE";
const EXCLUDE_END: &str = "# END KIST AUTO-EXCLUDE";

pub fn update_auto_exclude(paths: &Paths) -> Result<(), String> {
    if !paths.repo_dir.is_dir() {
        return Err("repository not initialized (run 'kist init' first)".to_string());
    }

    let encrypt_file = paths.config_dir.join("encrypt");
    let content = match fs::read_to_string(&encrypt_file) {
        Ok(c) => c,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("failed to read {}: {e}", encrypt_file.display())),
    };

    let exclude_path = paths.repo_dir.join("info").join("exclude");
    let existing = match fs::read_to_string(&exclude_path) {
        Ok(c) => c,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("failed to read {}: {e}", exclude_path.display())),
    };

    let mut cleaned = String::new();
    let mut inside = false;
    for line in existing.lines() {
        if line.trim() == EXCLUDE_BEGIN {
            inside = true;
            continue;
        }
        if line.trim() == EXCLUDE_END {
            inside = false;
            continue;
        }
        if !inside {
            cleaned.push_str(line);
            cleaned.push('\n');
        }
    }

    let mut block = String::new();
    block.push_str(EXCLUDE_BEGIN);
    block.push('\n');
    for line in content.lines().map(str::trim) {
        if !line.is_empty() && !line.starts_with('#') {
            // Anchored: an unanchored pattern would also hide same-named files deeper in the tree.
            let anchored = if let Some(rest) = line.strip_prefix('!') {
                format!("!/{}", rest.trim_start_matches('/'))
            } else {
                format!("/{}", line.trim_start_matches('/'))
            };
            block.push_str(&anchored);
            block.push('\n');
        }
    }
    block.push_str(EXCLUDE_END);
    block.push('\n');

    if !cleaned.is_empty() && !cleaned.ends_with("\n\n") {
        cleaned.push('\n');
    }
    cleaned.push_str(&block);

    write_atomic(&exclude_path, cleaned.as_bytes(), 0o644)
        .map_err(|e| format!("failed to update {}: {e}", exclude_path.display()))
}

pub fn resolve_encrypt_files(paths: &Paths, strict: bool) -> Result<Vec<String>, String> {
    let encrypt_file = paths.config_dir.join("encrypt");
    let content = fs::read_to_string(&encrypt_file)
        .map_err(|e| format!("failed to read {}: {e}", encrypt_file.display()))?;

    let mut includes: Vec<String> = Vec::new();
    let mut excludes: Vec<String> = Vec::new();

    for line in content.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (is_exclude, raw_pat) = match line.strip_prefix('!') {
            Some(pat) => (true, pat),
            None => (false, line),
        };
        let pat = raw_pat.trim_start_matches('/');
        if pat.is_empty() || pat.contains('\0') || pat.split('/').any(|s| s == ".." || s == ".") {
            return Err(format!("unsafe pattern in encrypt config: {line}"));
        }
        if is_exclude {
            excludes.push(pat.to_string());
        } else {
            includes.push(pat.to_string());
        }
    }

    let mut matched = BTreeSet::new();
    for pat in &includes {
        expand_pattern(&paths.home, pat, strict, &mut matched)?;
    }

    let mut filtered = Vec::new();
    for rel in matched {
        if !is_safe_rel_path(&rel) {
            return Err(format!("unsafe resolved path: {rel}"));
        }
        if !excludes.iter().any(|ex| glob_match(ex, &rel)) {
            filtered.push(rel);
        }
    }

    Ok(filtered)
}

fn resolve_cipher(paths: &Paths) -> Result<String, String> {
    let cipher = git_config_get(paths, "kist.cipher").unwrap_or_else(|| "age".to_string());
    match cipher.as_str() {
        "age" | "gpg" => Ok(cipher),
        other => Err(format!(
            "unsupported kist.cipher '{other}' (expected 'age' or 'gpg')"
        )),
    }
}

pub fn cmd_encrypt(paths: &Paths) -> u8 {
    if !paths.repo_dir.is_dir() {
        eprintln!("kist: repository not initialized (run 'kist init' first)");
        return 1;
    }

    let cipher = match resolve_cipher(paths) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("kist: {e}");
            return 1;
        }
    };

    if let Err(e) = update_auto_exclude(paths) {
        eprintln!("kist: {e}");
        return 1;
    }

    let files = match resolve_encrypt_files(paths, true) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("kist: {e}");
            return 1;
        }
    };

    if files.is_empty() {
        eprintln!("kist: no files matched patterns in ~/.config/kist/encrypt");
        return 1;
    }

    if let Err(e) = fs::create_dir_all(&paths.data_dir) {
        eprintln!("kist: failed to create data dir: {e}");
        return 1;
    }

    let (tmp_archive, tmp_file) =
        match create_exclusive_temp_file(&paths.data_dir, "archive.tmp", 0o600) {
            Ok(pair) => pair,
            Err(e) => {
                eprintln!("kist: failed to create temporary archive: {e}");
                return 1;
            }
        };

    let tar_args: Vec<String> = files.iter().map(|f| format!("./{f}")).collect();

    let mut tar_cmd = Command::new("tar");
    // "--" plus the "./" prefix stop tar from reading a filename as an option.
    tar_cmd
        .arg("-czf")
        .arg("-")
        .arg("-C")
        .arg(&paths.home)
        .arg("--")
        .args(&tar_args)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());

    let mut tar_child = match tar_cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            drop(tmp_file);
            let _ = fs::remove_file(&tmp_archive);
            eprintln!("kist: failed to start tar: {e}");
            return 1;
        }
    };

    let tar_stdout = match tar_child.stdout.take() {
        Some(s) => s,
        None => {
            let _ = tar_child.kill();
            let _ = tar_child.wait();
            drop(tmp_file);
            let _ = fs::remove_file(&tmp_archive);
            eprintln!("kist: failed to capture tar stdout");
            return 1;
        }
    };

    let enc_status = match cipher.as_str() {
        "gpg" => {
            let mut cmd = Command::new("gpg");
            if let Some(rcpt) = git_config_get(paths, "kist.gpg-recipient") {
                cmd.args(["-e", "-r", &rcpt]);
            } else {
                cmd.arg("-c");
            }
            cmd.stdin(Stdio::from(tar_stdout))
                .stdout(Stdio::from(tmp_file))
                .stderr(Stdio::inherit())
                .status()
        }
        "age" => {
            let mut cmd = Command::new("age");
            if let Some(rcpt) = git_config_get(paths, "kist.age-recipient") {
                cmd.args(["-r", &rcpt]);
            } else {
                cmd.arg("-p");
            }
            cmd.stdin(Stdio::from(tar_stdout))
                .stdout(Stdio::from(tmp_file))
                .stderr(Stdio::inherit())
                .status()
        }
        _ => unreachable!(),
    };

    let tar_status = tar_child.wait();

    match (tar_status, enc_status) {
        (Ok(ts), Ok(es)) if ts.success() && es.success() => {
            if let Err(e) = fs::rename(&tmp_archive, &paths.archive_file) {
                let _ = fs::remove_file(&tmp_archive);
                eprintln!("kist: failed to finalize archive: {e}");
                return 1;
            }
            let perm_res = perms::auto_perms(paths);
            println!(
                "Encrypted {} file(s) to {}",
                files.len(),
                paths.archive_file.display()
            );
            perm_res
        }
        (_, Err(e)) => {
            let _ = fs::remove_file(&tmp_archive);
            eprintln!("kist: failed to run {cipher}: {e}");
            1
        }
        _ => {
            let _ = fs::remove_file(&tmp_archive);
            eprintln!("kist: encryption failed (existing archive preserved)");
            1
        }
    }
}

pub fn cmd_decrypt(paths: &Paths, list_only: bool) -> u8 {
    if !paths.archive_file.exists() {
        eprintln!(
            "kist: encrypted archive not found at {}",
            paths.archive_file.display()
        );
        return 1;
    }

    let cipher = match resolve_cipher(paths) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("kist: {e}");
            return 1;
        }
    };

    if list_only {
        return decrypt_list_only(paths, &cipher);
    }

    if let Err(e) = fs::create_dir_all(&paths.data_dir) {
        eprintln!("kist: failed to create data dir: {e}");
        return 1;
    }

    cleanup_stale_decrypt_payloads(paths);

    let (payload_path, payload_file) = match create_decrypt_payload(paths) {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("kist: failed to create temporary payload file: {e}");
            return 1;
        }
    };

    let dec_status = build_decrypt_cmd(paths, &cipher)
        .stdin(Stdio::inherit())
        .stdout(Stdio::from(payload_file))
        .stderr(Stdio::inherit())
        .status();

    match dec_status {
        Ok(s) if s.success() => {}
        Ok(_) => {
            let _ = fs::remove_file(&payload_path);
            eprintln!("kist: decryption failed");
            return 1;
        }
        Err(e) => {
            let _ = fs::remove_file(&payload_path);
            eprintln!("kist: failed to run {cipher}: {e}");
            return 1;
        }
    }

    if let Err(e) = verify_tar_archive(&payload_path) {
        let _ = fs::remove_file(&payload_path);
        eprintln!("kist: archive verification failed: {e}");
        return 1;
    }

    let staging = match create_exclusive_temp_dir(&paths.data_dir, "decrypt.tmp") {
        Ok(d) => d,
        Err(e) => {
            let _ = fs::remove_file(&payload_path);
            eprintln!("kist: failed to create staging directory: {e}");
            return 1;
        }
    };

    let tar_status = Command::new("tar")
        .args(["-xzf"])
        .arg(&payload_path)
        .args(["-C"])
        .arg(&staging)
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status();

    let _ = fs::remove_file(&payload_path);

    match tar_status {
        Ok(s) if s.success() => {}
        _ => {
            let _ = fs::remove_dir_all(&staging);
            eprintln!("kist: failed to extract decrypted archive");
            return 1;
        }
    }

    let install_res = install_staged_files(paths, &staging);
    let _ = fs::remove_dir_all(&staging);

    if let Err(e) = install_res {
        eprintln!("kist: {e}");
        return 1;
    }

    let perm_res = perms::auto_perms(paths);
    println!("Decrypted archive into {}", paths.home.display());
    perm_res
}

fn build_decrypt_cmd(paths: &Paths, cipher: &str) -> Command {
    match cipher {
        "gpg" => {
            let mut cmd = Command::new("gpg");
            cmd.arg("-d").arg("--").arg(&paths.archive_file);
            cmd
        }
        "age" => {
            let mut cmd = Command::new("age");
            cmd.arg("-d");
            if let Some(id) = git_config_get(paths, "kist.age-identity") {
                let expanded = expand_tilde(&paths.home, &id);
                cmd.arg("-i").arg(expanded);
            }
            cmd.arg("--").arg(&paths.archive_file);
            cmd
        }
        _ => unreachable!(),
    }
}

fn decrypt_list_only(paths: &Paths, cipher: &str) -> u8 {
    let mut dec_child = match build_decrypt_cmd(paths, cipher)
        .stdin(Stdio::inherit())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("kist: failed to start {cipher}: {e}");
            return 1;
        }
    };

    let Some(dec_stdout) = dec_child.stdout.take() else {
        let _ = dec_child.kill();
        let _ = dec_child.wait();
        eprintln!("kist: failed to capture {cipher} stdout");
        return 1;
    };

    let tar_status = Command::new("tar")
        .args(["-tzf", "-"])
        .stdin(Stdio::from(dec_stdout))
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status();

    let dec_status = dec_child.wait();

    match (dec_status, tar_status) {
        (Ok(ds), Ok(ts)) if ds.success() && ts.success() => 0,
        _ => {
            eprintln!("kist: decryption failed");
            1
        }
    }
}

const DECRYPT_PAYLOAD_PREFIX: &str = "kist-decrypt-payload";

fn runtime_dir() -> Option<PathBuf> {
    let runtime = env::var_os("XDG_RUNTIME_DIR")?;
    if runtime.is_empty() {
        return None;
    }
    let dir = PathBuf::from(runtime);
    dir.is_dir().then_some(dir)
}

fn create_decrypt_payload(paths: &Paths) -> Result<(PathBuf, fs::File), String> {
    if let Some(dir) = runtime_dir()
        && let Ok(pair) = create_exclusive_temp_file(&dir, DECRYPT_PAYLOAD_PREFIX, 0o600)
    {
        return Ok(pair);
    }
    create_exclusive_temp_file(&paths.data_dir, DECRYPT_PAYLOAD_PREFIX, 0o600)
}

fn cleanup_stale_decrypt_payloads(paths: &Paths) {
    let mut dirs = vec![paths.data_dir.clone()];
    if let Some(dir) = runtime_dir()
        && dir != paths.data_dir
    {
        dirs.push(dir);
    }

    let prefix = format!(".{DECRYPT_PAYLOAD_PREFIX}.");
    let has_proc = Path::new("/proc").is_dir();
    let self_pid = process::id();
    // Without /proc a running decrypt looks like a crashed one, and the payload
    // exists while a passphrase prompt may still be waiting for input.
    let stale_age = Duration::from_secs(3600);

    for dir in dirs {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            let Some(rest) = name.strip_prefix(&prefix) else {
                continue;
            };
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !meta.file_type().is_file() {
                continue;
            }

            let is_stale =
                if let Some(pid) = rest.split('.').next().and_then(|s| s.parse::<u32>().ok()) {
                    if pid == self_pid {
                        false
                    } else if has_proc {
                        !Path::new(&format!("/proc/{pid}")).exists()
                    } else {
                        meta.modified()
                            .ok()
                            .and_then(|t| t.elapsed().ok())
                            .is_some_and(|age| age >= stale_age)
                    }
                } else {
                    meta.modified()
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|age| age >= stale_age)
                };

            if is_stale {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

// Refuse unsupported entries before extracting; LC_ALL=C keeps the listing parseable.
fn verify_tar_archive(archive_path: &Path) -> Result<(), String> {
    let verbose = Command::new("tar")
        .env("LC_ALL", "C")
        .arg("-tvzf")
        .arg(archive_path)
        .output()
        .map_err(|e| format!("failed to inspect archive with tar -tv: {e}"))?;
    if !verbose.status.success() {
        return Err("tar -tvzf failed on decrypted archive".to_string());
    }
    let verbose_text = String::from_utf8(verbose.stdout)
        .map_err(|_| "archive listing contains non-UTF-8 bytes".to_string())?;
    for line in verbose_text.lines().filter(|l| !l.is_empty()) {
        match line.chars().next() {
            Some('-' | 'd') => {}
            Some(other) => {
                return Err(format!(
                    "refusing to extract unsupported archive entry type '{other}': {line}"
                ));
            }
            None => {}
        }
    }

    let names = Command::new("tar")
        .env("LC_ALL", "C")
        .arg("-tzf")
        .arg(archive_path)
        .output()
        .map_err(|e| format!("failed to list archive with tar -t: {e}"))?;
    if !names.status.success() {
        return Err("tar -tzf failed on decrypted archive".to_string());
    }
    let names_text = String::from_utf8(names.stdout)
        .map_err(|_| "archive contains non-UTF-8 entry path".to_string())?;
    for raw in names_text.lines().filter(|l| !l.is_empty()) {
        let trimmed = raw.strip_prefix("./").unwrap_or(raw).trim_end_matches('/');
        if trimmed.is_empty() && (raw == "." || raw == "./") {
            continue;
        }
        if !is_safe_rel_path(trimmed) {
            return Err(format!("unsafe path in archive: {raw}"));
        }
    }

    Ok(())
}

fn install_staged_files(paths: &Paths, staging: &Path) -> Result<(), String> {
    let mut rels = Vec::new();
    collect_staged_files(staging, staging, &mut rels)?;

    for rel in &rels {
        if is_internal_rel_path(paths, rel) {
            return Err(format!(
                "refusing to decrypt into internal directory: {rel}"
            ));
        }
        if has_symlink_ancestor(&paths.home, rel)? {
            return Err(format!(
                "refusing to decrypt through symlink ancestor: {rel}"
            ));
        }
        let dst = paths.home.join(rel);
        match fs::symlink_metadata(&dst) {
            Ok(m) if m.file_type().is_dir() || m.file_type().is_symlink() => {
                return Err(format!(
                    "refusing to overwrite directory or symlink: {}",
                    dst.display()
                ));
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", dst.display())),
        }
    }

    let mut backup_root: Option<PathBuf> = None;
    let mut backed_up: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut newly_created: Vec<PathBuf> = Vec::new();

    for rel in &rels {
        let src = staging.join(rel);
        let dst = paths.home.join(rel);

        let existed = dst.symlink_metadata().is_ok();
        if existed {
            let backup_dst = if let Some(root) = &backup_root {
                root.join(rel)
            } else {
                let root = match create_backup_dir(&paths.data_dir.join("backup"), "decrypt") {
                    Ok(root) => root,
                    Err(e) => {
                        rollback_decrypt(backup_root.as_deref(), &backed_up, &newly_created);
                        return Err(format!("failed to back up existing file: {e}"));
                    }
                };
                let path = root.join(rel);
                backup_root = Some(root);
                path
            };
            if let Err(e) = move_file_safe(&dst, &backup_dst) {
                rollback_decrypt(backup_root.as_deref(), &backed_up, &newly_created);
                return Err(format!("failed to back up existing file: {e}"));
            }
            backed_up.push((dst.clone(), backup_dst.clone()));
            if let Err(e) = fs::set_permissions(&backup_dst, fs::Permissions::from_mode(0o600)) {
                rollback_decrypt(backup_root.as_deref(), &backed_up, &newly_created);
                return Err(format!(
                    "failed to secure backup {}: {e}",
                    backup_dst.display()
                ));
            }
        }

        if let Err(e) = move_file_safe(&src, &dst) {
            rollback_decrypt(backup_root.as_deref(), &backed_up, &newly_created);
            return Err(format!("failed to install decrypted file: {e}"));
        }

        if !existed {
            newly_created.push(dst);
        }
    }

    if let Some(root) = &backup_root {
        println!("Backed up overwritten secrets to {}", root.display());
    }
    Ok(())
}

fn rollback_decrypt(
    backup_root: Option<&Path>,
    backed_up: &[(PathBuf, PathBuf)],
    newly_created: &[PathBuf],
) {
    for created in newly_created.iter().rev() {
        let _ = fs::remove_file(created);
    }
    let mut all_ok = true;
    for (home_dst, backup_dst) in backed_up.iter().rev() {
        if let Err(e) = move_file_safe(backup_dst, home_dst) {
            eprintln!("kist: failed to restore backup: {e}");
            all_ok = false;
        }
    }
    if all_ok {
        if let Some(root) = backup_root {
            let _ = fs::remove_dir_all(root);
        }
    } else if let Some(root) = backup_root {
        eprintln!(
            "kist: some backups could not be restored and remain at {}",
            root.display()
        );
    }
}

fn collect_staged_files(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!(
                "refusing to extract symlink from archive: {}",
                path.display()
            ));
        }
        if meta.file_type().is_dir() {
            collect_staged_files(root, &path, out)?;
        } else if meta.file_type().is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            let rel_str = rel
                .to_str()
                .ok_or_else(|| format!("non-UTF-8 path in archive: {}", path.display()))?;
            if !is_safe_rel_path(rel_str) {
                return Err(format!("unsafe path in archive: {rel_str}"));
            }
            out.push(rel_str.to_string());
        } else {
            return Err(format!(
                "refusing to extract special file from archive: {}",
                path.display()
            ));
        }
    }
    Ok(())
}

fn expand_tilde(home: &Path, p: &str) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(p)
    }
}

fn has_glob_meta(s: &str) -> bool {
    s.contains('*') || s.contains('?') || s.contains('[')
}

fn expand_pattern(
    home: &Path,
    pattern: &str,
    strict: bool,
    out: &mut BTreeSet<String>,
) -> Result<(), String> {
    if !has_glob_meta(pattern) {
        if !is_safe_rel_path(pattern) {
            return Err(format!("unsafe path in encrypt config: {pattern}"));
        }
        if has_symlink_ancestor(home, pattern)? {
            return Err(format!(
                "refusing to traverse symlink ancestor for: {pattern}"
            ));
        }
        let full = home.join(pattern);
        match fs::symlink_metadata(&full) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(format!("refusing to encrypt symlink: {pattern}"));
            }
            Ok(meta) if meta.file_type().is_file() => {
                out.insert(pattern.to_string());
                return Ok(());
            }
            Ok(meta) if meta.file_type().is_dir() => {
                return walk_dir(home, &full, None, strict, out);
            }
            Ok(_) => {
                return Err(format!("unsupported special file: {pattern}"));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if strict {
                    return Err(format!("path not found: {pattern}"));
                }
                return Ok(());
            }
            Err(e) => return Err(format!("{}: {e}", full.display())),
        }
    }

    let prefix_parts: Vec<&str> = pattern
        .split('/')
        .take_while(|seg| !has_glob_meta(seg))
        .collect();
    let start_dir = if prefix_parts.is_empty() {
        home.to_path_buf()
    } else {
        let prefix = prefix_parts.join("/");
        if !is_safe_rel_path(&prefix) {
            return Err(format!("unsafe prefix in encrypt config: {pattern}"));
        }
        if has_symlink_ancestor(home, &prefix)? {
            return Err(format!(
                "refusing to traverse symlink ancestor for: {pattern}"
            ));
        }
        home.join(&prefix)
    };

    match fs::symlink_metadata(&start_dir) {
        Ok(meta) if meta.file_type().is_symlink() => {
            Err(format!("refusing to traverse symlink directory: {pattern}"))
        }
        Ok(meta) if meta.file_type().is_dir() => {
            walk_dir(home, &start_dir, Some(pattern), strict, out)
        }
        Ok(_) => Err(format!("glob prefix is not a directory: {pattern}")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if strict {
                Err(format!("directory not found for pattern: {pattern}"))
            } else {
                Ok(())
            }
        }
        Err(e) => Err(format!("{}: {e}", start_dir.display())),
    }
}

fn walk_dir(
    home: &Path,
    dir: &Path,
    pattern: Option<&str>,
    strict: bool,
    out: &mut BTreeSet<String>,
) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if meta.file_type().is_symlink() {
            if strict {
                eprintln!(
                    "kist: skipping symlink during encrypt scan: {}",
                    path.display()
                );
            }
            continue;
        }
        if meta.file_type().is_dir() {
            walk_dir(home, &path, pattern, strict, out)?;
        } else if meta.file_type().is_file()
            && let Ok(rel) = path.strip_prefix(home)
        {
            let Some(rel_str) = rel.to_str() else {
                return Err(format!("non-UTF-8 path encountered: {}", path.display()));
            };
            if pattern.is_none_or(|p| glob_match(p, rel_str)) {
                out.insert(rel_str.to_string());
            }
        }
    }
    Ok(())
}

pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    glob_match_slice(&p, &t)
}

fn glob_match_slice(p: &[char], t: &[char]) -> bool {
    if p.is_empty() {
        return t.is_empty();
    }
    if p.len() >= 2 && p[0] == '*' && p[1] == '*' {
        let next_p = if p.len() >= 3 && p[2] == '/' {
            &p[3..]
        } else {
            &p[2..]
        };
        if glob_match_slice(next_p, t) {
            return true;
        }
        return !t.is_empty() && glob_match_slice(p, &t[1..]);
    }
    if p[0] == '*' {
        if glob_match_slice(&p[1..], t) {
            return true;
        }
        return !t.is_empty() && t[0] != '/' && glob_match_slice(p, &t[1..]);
    }
    if p[0] == '?' {
        return !t.is_empty() && t[0] != '/' && glob_match_slice(&p[1..], &t[1..]);
    }
    if p[0] == '['
        && let Some(end) = find_class_end(p)
    {
        if t.is_empty() || t[0] == '/' {
            return false;
        }
        return match_char_class(&p[1..end], t[0]) && glob_match_slice(&p[end + 1..], &t[1..]);
    }
    !t.is_empty() && p[0] == t[0] && glob_match_slice(&p[1..], &t[1..])
}

fn find_class_end(p: &[char]) -> Option<usize> {
    let mut i = 1;
    if i < p.len() && (p[i] == '!' || p[i] == '^') {
        i += 1;
    }
    if i < p.len() && p[i] == ']' {
        i += 1;
    }
    while i < p.len() {
        if p[i] == ']' {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn match_char_class(cls: &[char], ch: char) -> bool {
    if cls.is_empty() {
        return false;
    }
    let (negate, mut i) = if cls[0] == '!' || cls[0] == '^' {
        (true, 1)
    } else {
        (false, 0)
    };
    let mut matched = false;
    while i < cls.len() {
        if i + 2 < cls.len() && cls[i + 1] == '-' {
            if (cls[i]..=cls[i + 2]).contains(&ch) {
                matched = true;
            }
            i += 3;
        } else {
            if cls[i] == ch {
                matched = true;
            }
            i += 1;
        }
    }
    if negate { !matched } else { matched }
}

#[cfg(test)]
mod tests {
    use super::{glob_match, install_staged_files};
    use crate::sys::Paths;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    #[test]
    fn glob_wildcards_and_classes() {
        assert!(glob_match(".ssh/id_*", ".ssh/id_ed25519"));
        assert!(!glob_match(".ssh/id_*", ".ssh/sub/id_ed25519"));
        assert!(glob_match(".ssh/**", ".ssh/sub/id_ed25519"));
        assert!(glob_match("key[0-9]", "key5"));
        assert!(!glob_match("key[0-9]", "keya"));
        assert!(glob_match("key[!0-9]", "keya"));
        assert!(!glob_match("key[!0-9]", "key5"));
        assert!(glob_match("key[^0-9]", "keya"));
        assert!(glob_match("a?c", "abc"));
        assert!(!glob_match("a?c", "a/c"));
    }

    fn test_paths(root: &Path, home: PathBuf, data: PathBuf) -> Paths {
        Paths {
            home,
            data_dir: data.clone(),
            config_dir: root.join("config"),
            repo_dir: data.join("repo.git"),
            archive_file: data.join("archive"),
            alts_state_file: data.join("repo.git").join("kist-alts"),
            meta_state_file: data.join("repo.git").join("kist-meta-state"),
        }
    }

    #[test]
    fn decrypt_backups_are_private() {
        let root = std::env::temp_dir().join(format!("kist-unit-{}-decrypt", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let home = root.join("home");
        let data = root.join("data");
        fs::create_dir_all(&home).unwrap();
        let paths = test_paths(&root, home.clone(), data.clone());

        let staging = root.join("staging");
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join(".netrc"), "new-secret\n").unwrap();
        let dst = home.join(".netrc");
        fs::write(&dst, "old-secret\n").unwrap();
        fs::set_permissions(&dst, fs::Permissions::from_mode(0o644)).unwrap();

        install_staged_files(&paths, &staging).unwrap();

        let backup_dirs: Vec<PathBuf> = fs::read_dir(data.join("backup"))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("decrypt-"))
            })
            .collect();
        assert_eq!(backup_dirs.len(), 1);
        let backup_dir = &backup_dirs[0];
        assert_eq!(
            fs::metadata(backup_dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let backup_file = backup_dir.join(".netrc");
        assert_eq!(
            fs::metadata(&backup_file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(fs::read_to_string(&backup_file).unwrap(), "old-secret\n");
        assert_eq!(fs::read_to_string(&dst).unwrap(), "new-secret\n");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn decrypt_refuses_internal_paths() {
        let root =
            std::env::temp_dir().join(format!("kist-unit-{}-decrypt-internal", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let home = root.join("home");
        let data = home.join(".local/share/kist");
        fs::create_dir_all(data.join("repo.git")).unwrap();
        let repo_config = data.join("repo.git/config");
        fs::write(&repo_config, "original\n").unwrap();
        let mut paths = test_paths(&root, home.clone(), data.clone());
        paths.config_dir = home.join(".config/kist");

        let staging = root.join("staging");
        fs::create_dir_all(staging.join(".local/share/kist/repo.git")).unwrap();
        fs::write(staging.join(".local/share/kist/repo.git/config"), "evil\n").unwrap();
        fs::write(staging.join(".netrc"), "secret\n").unwrap();

        let err = install_staged_files(&paths, &staging).unwrap_err();
        assert!(err.contains("internal"), "{err}");
        assert_eq!(fs::read_to_string(&repo_config).unwrap(), "original\n");
        assert!(!home.join(".netrc").exists());
        let _ = fs::remove_dir_all(&root);
    }
}
