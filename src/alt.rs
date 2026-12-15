use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::git::{git_output_bytes, is_internal_rel_path};
use crate::sys::{
    Paths, SysInfo, create_backup_dir, create_symlink_atomic, git_config_bool,
    has_symlink_ancestor, is_safe_rel_path, move_file_safe, write_atomic,
};

type State = BTreeMap<String, Option<u64>>;

#[derive(Debug)]
struct Candidate {
    source_rel: String,
    score: u32,
    is_template: bool,
}

pub fn auto_alt(paths: &Paths) -> u8 {
    if git_config_bool(paths, "kist.auto-alt", true) {
        cmd_alt(paths, false)
    } else {
        0
    }
}

pub fn cmd_alt(paths: &Paths, dry_run: bool) -> u8 {
    let Some(tracked_bytes) = git_output_bytes(paths, &["ls-files", "-z", "--full-name"]) else {
        eprintln!("kist: unable to list tracked files");
        return 1;
    };

    let info = SysInfo::detect(paths);
    let mut best_by_target: BTreeMap<String, Candidate> = BTreeMap::new();

    for raw in tracked_bytes.split(|&b| b == 0).filter(|s| !s.is_empty()) {
        let Ok(rel) = std::str::from_utf8(raw) else {
            eprintln!("kist: skipping non-UTF-8 tracked path");
            continue;
        };
        let Some((base, cond_str)) = rel.split_once("##") else {
            continue;
        };
        if !is_safe_rel_path(base) || !is_safe_rel_path(rel) {
            eprintln!("kist: skipping unsafe alternate path: {rel}");
            continue;
        }
        if is_internal_rel_path(paths, base) {
            eprintln!("kist: skipping alternate inside internal directory: {rel}");
            continue;
        }

        if let Some((score, is_template)) = evaluate_conditions(cond_str, &info) {
            let replace = match best_by_target.get(base) {
                None => true,
                Some(prev) => score > prev.score,
            };
            if replace {
                best_by_target.insert(
                    base.to_string(),
                    Candidate {
                        source_rel: rel.to_string(),
                        score,
                        is_template,
                    },
                );
            }
        }
    }

    let previous = load_state(&paths.alts_state_file);
    let mut current: State = BTreeMap::new();
    let mut had_error = false;

    let mut backup_root: Option<PathBuf> = None;

    for (target_rel, cand) in &best_by_target {
        let prev = previous.get(target_rel).copied();

        let plan = match plan_candidate(paths, &info, target_rel, cand, prev) {
            Ok(plan) => plan,
            Err(e) => {
                eprintln!("kist: {e}");
                had_error = true;
                // Only re-record a failed target if kist already owned it.
                if let Some(hash) = prev {
                    current.insert(target_rel.clone(), hash);
                }
                continue;
            }
        };

        if dry_run {
            let dst = paths.home.join(target_rel);
            if plan.backup {
                let backup_dst = paths
                    .data_dir
                    .join("backup")
                    .join("alt-<timestamp>")
                    .join(target_rel);
                println!(
                    "[dry-run] backup: {} -> {}",
                    dst.display(),
                    backup_dst.display()
                );
            }
            match plan.action {
                Action::Keep => {}
                Action::Link => {
                    println!("[dry-run] link: {} -> {}", dst.display(), cand.source_rel);
                }
                Action::Render {
                    mode_only: true, ..
                } => {
                    println!("[dry-run] chmod: {}", dst.display());
                }
                Action::Render { .. } => {
                    println!("[dry-run] render: {} -> {}", dst.display(), cand.source_rel);
                }
            }
            current.insert(target_rel.clone(), plan.hash);
            continue;
        }

        let exec_res = if plan.backup {
            ensure_backup_root(paths, &mut backup_root)
                .and_then(|root| execute_plan(paths, target_rel, cand, &plan, &root))
        } else {
            execute_plan(paths, target_rel, cand, &plan, Path::new(""))
        };
        match exec_res {
            Ok(()) => {
                current.insert(target_rel.clone(), plan.hash);
            }
            Err(e) => {
                eprintln!("kist: {e}");
                had_error = true;
                cleanup_empty_backup_root(&backup_root);
                if let Some(hash) = prev {
                    current.insert(target_rel.clone(), hash);
                }
            }
        }
    }

    for (stale, hash) in previous.iter().filter(|(k, _)| !current.contains_key(*k)) {
        if !is_safe_rel_path(stale) {
            eprintln!("kist: ignoring unsafe path in alternates state: {stale}");
            continue;
        }
        if is_internal_rel_path(paths, stale) {
            eprintln!("kist: skipping alternate inside internal directory: {stale}");
            continue;
        }
        match has_symlink_ancestor(&paths.home, stale) {
            Ok(true) => {
                eprintln!(
                    "kist: refusing to remove stale alternate through symlink ancestor: {stale}"
                );
                continue;
            }
            Err(e) => {
                eprintln!("kist: {e}");
                had_error = true;
                continue;
            }
            Ok(false) => {}
        }
        let dst = paths.home.join(stale);
        match fs::symlink_metadata(&dst) {
            Ok(m) if m.file_type().is_file() || m.file_type().is_symlink() => {
                let edited = m.file_type().is_file()
                    && hash
                        .is_some_and(|h| fs::read(&dst).is_ok_and(|cur| content_hash(&cur) != h));
                if dry_run {
                    let verb = if edited {
                        "backup stale"
                    } else {
                        "remove stale"
                    };
                    println!("[dry-run] {verb}: {}", dst.display());
                } else if edited {
                    let backup_dst = match ensure_backup_root(paths, &mut backup_root) {
                        Ok(root) => root.join(stale),
                        Err(e) => {
                            eprintln!("kist: {e}");
                            had_error = true;
                            continue;
                        }
                    };
                    match backup_file(&dst, &backup_dst) {
                        Ok(()) => println!(
                            "Backed up stale alternate: {} -> {}",
                            dst.display(),
                            backup_dst.display()
                        ),
                        Err(e) => {
                            eprintln!("kist: {e}");
                            had_error = true;
                            cleanup_empty_backup_root(&backup_root);
                        }
                    }
                } else if let Err(e) = fs::remove_file(&dst) {
                    eprintln!("kist: failed to remove stale alternate {stale}: {e}");
                    had_error = true;
                } else {
                    println!("Removed stale alternate: {stale}");
                }
            }
            Ok(_) => {
                eprintln!(
                    "kist: refusing to remove non-file stale alternate: {}",
                    dst.display()
                );
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                eprintln!("kist: failed to stat {}: {e}", dst.display());
                had_error = true;
            }
        }
    }

    if !dry_run && let Err(e) = save_state(&paths.alts_state_file, &current) {
        eprintln!("kist: failed to save alternates state: {e}");
        return 1;
    }

    u8::from(had_error)
}

fn evaluate_conditions(cond_str: &str, info: &SysInfo) -> Option<(u32, bool)> {
    if cond_str.is_empty() {
        return Some((1, false));
    }

    let mut score: u32 = 0;
    let mut is_template = false;

    for raw in cond_str.split(',') {
        let token = raw.trim();
        if token.is_empty() {
            continue;
        }

        if token == "default" {
            score += 1;
            continue;
        }

        if token == "template" || token == "t" {
            is_template = true;
            score += 1;
            continue;
        }

        let (key, val) = token.split_once('.')?;

        let weight = match key {
            "hostname" | "h" if val == info.hostname => 50,
            "user" | "u" if val == info.user => 40,
            "class" | "c" if info.classes.iter().any(|c| c == val) => 30,
            "distro" | "d" if val.eq_ignore_ascii_case(&info.distro) => 20,
            "distro" | "d"
                if info
                    .distro_like
                    .iter()
                    .any(|like| val.eq_ignore_ascii_case(like)) =>
            {
                15
            }
            "os" | "o" if val.eq_ignore_ascii_case(&info.os) => 10,
            _ => return None,
        };

        score += weight;
    }

    Some((score, is_template))
}

enum Action {
    Keep,
    Link,
    Render {
        content: Vec<u8>,
        mode: u32,
        mode_only: bool,
    },
}

struct Plan {
    backup: bool,
    action: Action,
    hash: Option<u64>,
}

fn plan_candidate(
    paths: &Paths,
    info: &SysInfo,
    target_rel: &str,
    cand: &Candidate,
    prev: Option<Option<u64>>,
) -> Result<Plan, String> {
    let src = paths.home.join(&cand.source_rel);
    let dst = paths.home.join(target_rel);

    if has_symlink_ancestor(&paths.home, target_rel)? {
        return Err(format!(
            "refusing to write alternate through symlink ancestor: {target_rel}"
        ));
    }

    let managed = prev.is_some();
    let prev_hash = prev.flatten();

    let existing = match fs::symlink_metadata(&dst) {
        Ok(m) if m.file_type().is_dir() => {
            return Err(format!("refusing to replace directory: {}", dst.display()));
        }
        Ok(m) => Some(m),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("failed to stat {}: {e}", dst.display())),
    };

    if cand.is_template {
        let (content, mode) = render_template(&src, info)
            .map_err(|e| format!("failed to render template {}: {e}", src.display()))?;
        let hash = Some(content_hash(&content));

        let (backup, action) = match &existing {
            None => (
                false,
                Action::Render {
                    content,
                    mode,
                    mode_only: false,
                },
            ),
            Some(m) if m.file_type().is_file() => {
                let cur =
                    fs::read(&dst).map_err(|e| format!("failed to read {}: {e}", dst.display()))?;
                if cur == content {
                    let same_mode = m.permissions().mode() & 0o7777 == mode;
                    let action = if same_mode {
                        Action::Keep
                    } else {
                        Action::Render {
                            content,
                            mode,
                            mode_only: true,
                        }
                    };
                    (false, action)
                } else {
                    let untouched = managed && prev_hash == Some(content_hash(&cur));
                    (
                        !untouched,
                        Action::Render {
                            content,
                            mode,
                            mode_only: false,
                        },
                    )
                }
            }
            Some(_) => (
                !managed,
                Action::Render {
                    content,
                    mode,
                    mode_only: false,
                },
            ),
        };
        return Ok(Plan {
            backup,
            action,
            hash,
        });
    }

    let (backup, action) = match &existing {
        None => (false, Action::Link),
        Some(m) if m.file_type().is_symlink() => {
            if fs::read_link(&dst).is_ok_and(|target| target == src) {
                (false, Action::Keep)
            } else {
                (!managed, Action::Link)
            }
        }
        Some(m) if m.file_type().is_file() => {
            let untouched =
                prev_hash.is_some_and(|h| fs::read(&dst).is_ok_and(|cur| content_hash(&cur) == h));
            (!untouched, Action::Link)
        }
        Some(_) => (!managed, Action::Link),
    };
    Ok(Plan {
        backup,
        action,
        hash: None,
    })
}

fn ensure_backup_root(paths: &Paths, slot: &mut Option<PathBuf>) -> Result<PathBuf, String> {
    if let Some(root) = slot {
        return Ok(root.clone());
    }
    let root = create_backup_dir(&paths.data_dir.join("backup"), "alt")?;
    *slot = Some(root.clone());
    Ok(root)
}

// remove_dir only succeeds when the directory is empty, so kept backups survive.
fn cleanup_empty_backup_root(slot: &Option<PathBuf>) {
    if let Some(root) = slot {
        let _ = fs::remove_dir(root);
    }
}

fn execute_plan(
    paths: &Paths,
    target_rel: &str,
    cand: &Candidate,
    plan: &Plan,
    backup_root: &Path,
) -> Result<(), String> {
    let src = paths.home.join(&cand.source_rel);
    let dst = paths.home.join(target_rel);
    let backup_dst = backup_root.join(target_rel);

    if plan.backup {
        backup_file(&dst, &backup_dst)?;
    }

    if let Err(e) = write_target(&src, &dst, &plan.action) {
        // A failed write undoes the backup, so the target is left as it was found.
        if plan.backup {
            return Err(restore_original(&backup_dst, &dst, e));
        }
        return Err(e);
    }

    if plan.backup {
        println!("Backed up: {} -> {}", dst.display(), backup_dst.display());
    }
    match &plan.action {
        Action::Keep => {}
        Action::Link => println!("Linked: {} -> {}", target_rel, cand.source_rel),
        Action::Render {
            mode_only: true, ..
        } => println!("Fixed mode: {target_rel}"),
        Action::Render { .. } => println!("Rendered: {} <- {}", target_rel, cand.source_rel),
    }
    Ok(())
}

fn backup_file(dst: &Path, backup_dst: &Path) -> Result<(), String> {
    move_file_safe(dst, backup_dst).map_err(|e| format!("failed to back up {}: {e}", dst.display()))
}

fn write_target(src: &Path, dst: &Path, action: &Action) -> Result<(), String> {
    match action {
        Action::Keep => Ok(()),
        Action::Link => create_symlink_atomic(src, dst)
            .map_err(|e| format!("failed to create symlink {}: {e}", dst.display())),
        Action::Render {
            mode,
            mode_only: true,
            ..
        } => fs::set_permissions(dst, fs::Permissions::from_mode(*mode))
            .map_err(|e| format!("failed to chmod {}: {e}", dst.display())),
        Action::Render { content, mode, .. } => write_atomic(dst, content, *mode),
    }
}

fn restore_original(backup_dst: &Path, dst: &Path, cause: String) -> String {
    match move_file_safe(backup_dst, dst) {
        Ok(()) => format!("{cause} (original left in place)"),
        Err(restore) => format!(
            "{cause} (could not restore the original: {restore}; it is at {})",
            backup_dst.display()
        ),
    }
}

fn render_template(src: &Path, info: &SysInfo) -> Result<(Vec<u8>, u32), String> {
    let raw = fs::read_to_string(src).map_err(|e| e.to_string())?;
    let src_meta = fs::metadata(src).map_err(|e| e.to_string())?;
    let mode = src_meta.permissions().mode() & 0o7777;
    let primary_class = info.classes.first().map(String::as_str).unwrap_or("");

    let rendered = raw
        .replace("{{ kist.os }}", &info.os)
        .replace("{{kist.os}}", &info.os)
        .replace("{{ kist.distro }}", &info.distro)
        .replace("{{kist.distro}}", &info.distro)
        .replace("{{ kist.hostname }}", &info.hostname)
        .replace("{{kist.hostname}}", &info.hostname)
        .replace("{{ kist.user }}", &info.user)
        .replace("{{kist.user}}", &info.user)
        .replace("{{ kist.class }}", primary_class)
        .replace("{{kist.class}}", primary_class);

    Ok((rendered.into_bytes(), mode))
}

// FNV-1a, not a security hash; hand-rolled because DefaultHasher is unstable
// across Rust versions and this value is persisted.
fn content_hash(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn encode_entry(path: &str, hash: Option<u64>) -> String {
    match hash {
        Some(h) => format!("{path}\t{h:016x}"),
        None => path.to_string(),
    }
}

fn decode_entry(entry: &str) -> (&str, Option<u64>) {
    if let Some((path, hex)) = entry.rsplit_once('\t')
        && hex.len() == 16
        && let Ok(hash) = u64::from_str_radix(hex, 16)
    {
        return (path, Some(hash));
    }
    (entry, None)
}

fn load_state(path: &Path) -> State {
    let Ok(bytes) = fs::read(path) else {
        return State::new();
    };
    bytes
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .filter_map(|s| std::str::from_utf8(s).ok())
        .map(decode_entry)
        .filter(|(p, _)| is_safe_rel_path(p))
        .map(|(p, h)| (p.to_string(), h))
        .collect()
}

fn save_state(path: &Path, items: &State) -> Result<(), String> {
    let mut body = Vec::new();
    for (item, hash) in items {
        body.extend_from_slice(encode_entry(item, *hash).as_bytes());
        body.push(0);
    }
    write_atomic(path, &body, 0o600)
}

#[cfg(test)]
mod tests {
    use super::{
        Action, Candidate, Plan, content_hash, decode_entry, encode_entry, evaluate_conditions,
        execute_plan, restore_original,
    };
    use crate::sys::{Paths, SysInfo};
    use std::fs;
    use std::path::PathBuf;

    fn sample_info() -> SysInfo {
        SysInfo {
            os: "Linux".into(),
            distro: "cachyos".into(),
            distro_like: vec!["arch".into()],
            hostname: "samurai".into(),
            user: "crian".into(),
            classes: vec!["gaming".into()],
        }
    }

    #[test]
    fn distro_exact_beats_id_like() {
        let info = sample_info();
        let exact = evaluate_conditions("distro.cachyos", &info).unwrap();
        let like = evaluate_conditions("distro.arch", &info).unwrap();
        assert!(exact.0 > like.0);
        assert_eq!(evaluate_conditions("distro.fedora", &info), None);
    }

    #[test]
    fn specificity_and_templates() {
        let info = sample_info();
        let host = evaluate_conditions("h.samurai", &info).unwrap();
        let cls = evaluate_conditions("class.gaming", &info).unwrap();
        let def = evaluate_conditions("default,template", &info).unwrap();
        assert!(host.0 > cls.0);
        assert!(cls.0 > def.0);
        assert!(def.1);
    }

    #[test]
    fn state_entries_round_trip_and_stay_compatible() {
        let h = content_hash(b"host=tester\n");
        assert_eq!(
            decode_entry(&encode_entry(".config/x", Some(h))),
            (".config/x", Some(h))
        );
        assert_eq!(
            decode_entry(&encode_entry(".bashrc", None)),
            (".bashrc", None)
        );
        assert_eq!(decode_entry(".config/old"), (".config/old", None));
        assert_eq!(decode_entry("odd\tname"), ("odd\tname", None));
    }

    #[test]
    fn content_hash_is_stable_and_sensitive() {
        assert_eq!(content_hash(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_ne!(content_hash(b"a"), content_hash(b"b"));
    }

    fn temp_paths(name: &str) -> (PathBuf, Paths) {
        let root = std::env::temp_dir().join(format!("kist-unit-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        let data = root.join("data");
        let paths = Paths {
            home,
            data_dir: data.clone(),
            config_dir: root.join("config"),
            repo_dir: data.join("repo.git"),
            archive_file: data.join("archive"),
            alts_state_file: data.join("repo.git").join("kist-alts"),
            meta_state_file: data.join("repo.git").join("kist-meta-state"),
        };
        (root, paths)
    }

    // 5000-char source: symlink(2) fails with ENAMETOOLONG, target stays free.
    fn unwritable_candidate() -> Candidate {
        Candidate {
            source_rel: "a".repeat(5000),
            score: 1,
            is_template: false,
        }
    }

    #[test]
    fn execute_plan_puts_the_original_back_when_the_write_fails() {
        let (root, paths) = temp_paths("alt-rollback");
        let dst = paths.home.join("conf");
        fs::write(&dst, "PRECIOUS\n").unwrap();
        let backup_root = paths.data_dir.join("backup").join("alt-1");
        let plan = Plan {
            backup: true,
            action: Action::Link,
            hash: None,
        };

        let err =
            execute_plan(&paths, "conf", &unwritable_candidate(), &plan, &backup_root).unwrap_err();

        assert!(err.contains("original left in place"), "{err}");
        assert_eq!(fs::read_to_string(&dst).unwrap(), "PRECIOUS\n");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn restore_original_names_the_backup_when_it_cannot_restore() {
        let (root, paths) = temp_paths("alt-restore-fail");
        let dst = paths.home.join("conf");
        let backup_dst = paths.data_dir.join("backup").join("alt-1").join("conf");
        fs::create_dir_all(backup_dst.parent().unwrap()).unwrap();
        fs::write(&backup_dst, "PRECIOUS\n").unwrap();
        fs::create_dir_all(dst.join("blocker")).unwrap();

        let msg = restore_original(&backup_dst, &dst, "write failed".to_string());

        assert!(msg.contains("could not restore the original"), "{msg}");
        assert!(msg.contains(&backup_dst.display().to_string()), "{msg}");
        assert_eq!(fs::read_to_string(&backup_dst).unwrap(), "PRECIOUS\n");
        let _ = fs::remove_dir_all(&root);
    }
}
