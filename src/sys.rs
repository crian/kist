use std::env;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};
use std::process::{self, Command};
use std::time::{SystemTime, UNIX_EPOCH};

const EXDEV: i32 = 18;

#[derive(Debug, Clone)]
pub struct Paths {
    pub home: PathBuf,
    pub data_dir: PathBuf,
    pub config_dir: PathBuf,
    pub repo_dir: PathBuf,
    pub archive_file: PathBuf,
    pub alts_state_file: PathBuf,
    pub meta_state_file: PathBuf,
}

impl Paths {
    pub fn resolve() -> Result<Self, String> {
        let home = env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| "HOME environment variable is not set".to_string())?;
        if !home.is_absolute() {
            return Err("HOME environment variable must be an absolute path".to_string());
        }

        let data_dir = resolve_xdg(&home, "KIST_DATA_DIR", "XDG_DATA_HOME", ".local/share")?;
        let config_dir = resolve_xdg(&home, "KIST_CONFIG_DIR", "XDG_CONFIG_HOME", ".config")?;

        let repo_dir = data_dir.join("repo.git");
        let archive_file = data_dir.join("archive");
        let alts_state_file = repo_dir.join("kist-alts");
        let meta_state_file = repo_dir.join("kist-meta-state");

        Ok(Self {
            home,
            data_dir,
            config_dir,
            repo_dir,
            archive_file,
            alts_state_file,
            meta_state_file,
        })
    }
}

fn resolve_xdg(
    home: &Path,
    override_var: &str,
    xdg_var: &str,
    fallback_rel: &str,
) -> Result<PathBuf, String> {
    if let Some(val) = env::var_os(override_var)
        && !val.is_empty()
    {
        let path = PathBuf::from(val);
        if path.is_absolute() {
            return Ok(path);
        }
        let cwd = env::current_dir()
            .map_err(|e| format!("failed to resolve relative {override_var}: {e}"))?;
        return Ok(cwd.join(path));
    }
    if let Some(xdg) = env::var_os(xdg_var)
        && !xdg.is_empty()
    {
        let path = PathBuf::from(xdg);
        if path.is_absolute() {
            return Ok(path.join("kist"));
        }
    }
    Ok(home.join(fallback_rel).join("kist"))
}

#[derive(Debug, Clone)]
pub struct SysInfo {
    pub os: String,
    pub distro: String,
    pub distro_like: Vec<String>,
    pub hostname: String,
    pub user: String,
    pub classes: Vec<String>,
}

impl SysInfo {
    pub fn detect(paths: &Paths) -> Self {
        let os = detect_os();
        let (distro, distro_like) = detect_distro();
        let hostname = detect_hostname();
        let user = env::var("USER")
            .or_else(|_| env::var("LOGNAME"))
            .unwrap_or_else(|_| "unknown".to_string());
        let classes = detect_classes(paths);

        Self {
            os,
            distro,
            distro_like,
            hostname,
            user,
            classes,
        }
    }
}

fn detect_os() -> String {
    match env::consts::OS {
        "linux" => "Linux".to_string(),
        "macos" => "Darwin".to_string(),
        "freebsd" => "FreeBSD".to_string(),
        "openbsd" => "OpenBSD".to_string(),
        other => other.to_string(),
    }
}

fn detect_distro() -> (String, Vec<String>) {
    let mut id = String::new();
    let mut id_like = Vec::new();
    if let Ok(content) = fs::read_to_string("/etc/os-release") {
        for line in content.lines() {
            if let Some(val) = line.strip_prefix("ID=") {
                id = val.trim().trim_matches('"').trim_matches('\'').to_string();
            } else if let Some(val) = line.strip_prefix("ID_LIKE=") {
                id_like = val
                    .trim()
                    .trim_matches('"')
                    .trim_matches('\'')
                    .split_whitespace()
                    .map(String::from)
                    .collect();
            }
        }
    }
    if id.is_empty() {
        id = "unknown".to_string();
    }
    (id, id_like)
}

fn detect_hostname() -> String {
    if let Ok(name) = fs::read_to_string("/etc/hostname") {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.split('.').next().unwrap_or(trimmed).to_string();
        }
    }
    if let Ok(out) = Command::new("uname").arg("-n").output()
        && out.status.success()
    {
        let s = String::from_utf8_lossy(&out.stdout);
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return trimmed.split('.').next().unwrap_or(trimmed).to_string();
        }
    }
    "unknown".to_string()
}

fn detect_classes(paths: &Paths) -> Vec<String> {
    if !paths.repo_dir.exists() {
        return Vec::new();
    }
    let out = Command::new("git")
        .arg(format!("--git-dir={}", paths.repo_dir.display()))
        .args(["config", "--get-all", "local.class"])
        .output();

    match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(String::from)
            .collect(),
        _ => Vec::new(),
    }
}

pub fn git_config_get(paths: &Paths, key: &str) -> Option<String> {
    if !paths.repo_dir.exists() {
        return None;
    }
    let out = Command::new("git")
        .arg(format!("--git-dir={}", paths.repo_dir.display()))
        .args(["config", "--get", key])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let val = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if val.is_empty() { None } else { Some(val) }
}

pub fn git_config_bool(paths: &Paths, key: &str, default: bool) -> bool {
    if !paths.repo_dir.exists() {
        return default;
    }
    let out = Command::new("git")
        .arg(format!("--git-dir={}", paths.repo_dir.display()))
        .args(["config", "--type=bool", "--get", key])
        .output();

    let Ok(o) = out else {
        return default;
    };
    if !o.status.success() {
        return default;
    }
    match String::from_utf8_lossy(&o.stdout)
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "true" => true,
        "false" => false,
        _ => default,
    }
}

pub fn which(bin: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(bin);
        if let Ok(meta) = fs::metadata(&candidate)
            && meta.is_file()
            && meta.permissions().mode() & 0o111 != 0
        {
            return Some(candidate);
        }
    }
    None
}

pub fn is_safe_rel_path(rel: &str) -> bool {
    !rel.is_empty()
        && !rel.contains('\0')
        && Path::new(rel)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

pub fn has_symlink_ancestor(root: &Path, rel: &str) -> Result<bool, String> {
    let mut cur = root.to_path_buf();
    if let Some(parent) = Path::new(rel).parent() {
        for comp in parent.components() {
            cur.push(comp);
            match fs::symlink_metadata(&cur) {
                Ok(meta) if meta.file_type().is_symlink() => return Ok(true),
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
                Err(e) => return Err(format!("{}: {e}", cur.display())),
            }
        }
    }
    Ok(false)
}

pub fn unique_temp_path(dir: &Path, prefix: &str, attempt: u32) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    dir.join(format!(".{prefix}.{}.{nanos}.{attempt}", process::id()))
}

pub fn create_exclusive_temp_file(
    dir: &Path,
    prefix: &str,
    mode: u32,
) -> Result<(PathBuf, File), String> {
    for attempt in 0..100u32 {
        let path = unique_temp_path(dir, prefix, attempt);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&path)
        {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    Err(format!(
        "failed to create unique temporary file in {}",
        dir.display()
    ))
}

pub fn create_exclusive_temp_dir(dir: &Path, prefix: &str) -> Result<PathBuf, String> {
    for attempt in 0..100u32 {
        let path = unique_temp_path(dir, prefix, attempt);
        match DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    Err(format!(
        "failed to create unique temporary directory in {}",
        dir.display()
    ))
}

pub fn create_backup_dir(root: &Path, kind: &str) -> Result<PathBuf, String> {
    fs::create_dir_all(root).map_err(|e| format!("{}: {e}", root.display()))?;
    fs::set_permissions(root, fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("{}: {e}", root.display()))?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    for attempt in 0..100u32 {
        let path = root.join(format!("{kind}-{nanos}-{}-{attempt}", process::id()));
        match DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    Err(format!(
        "failed to create unique backup directory in {}",
        root.display()
    ))
}

pub fn write_atomic(dest: &Path, data: &[u8], mode: u32) -> Result<(), String> {
    let parent = dest
        .parent()
        .ok_or_else(|| format!("destination has no parent directory: {}", dest.display()))?;
    fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;

    let (tmp_path, file) = create_exclusive_temp_file(parent, "kist-tmp", 0o600)?;
    let res = write_file_and_rename(file, &tmp_path, dest, data, mode);
    if res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    res
}

fn write_file_and_rename(
    mut file: File,
    tmp_path: &Path,
    dest: &Path,
    data: &[u8],
    mode: u32,
) -> Result<(), String> {
    file.write_all(data)
        .and_then(|()| file.flush())
        .map_err(|e| format!("{}: {e}", tmp_path.display()))?;
    drop(file);
    fs::set_permissions(tmp_path, fs::Permissions::from_mode(mode))
        .map_err(|e| format!("{}: {e}", tmp_path.display()))?;
    fs::rename(tmp_path, dest)
        .map_err(|e| format!("{} -> {}: {e}", tmp_path.display(), dest.display()))
}

pub fn create_symlink_atomic(target: &Path, dst: &Path) -> Result<(), String> {
    let parent = dst
        .parent()
        .ok_or_else(|| format!("destination has no parent directory: {}", dst.display()))?;
    fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;

    for attempt in 0..100u32 {
        let tmp_link = unique_temp_path(parent, "kist-link", attempt);
        match symlink(target, &tmp_link) {
            Ok(()) => {
                if let Err(e) = fs::rename(&tmp_link, dst) {
                    let _ = fs::remove_file(&tmp_link);
                    return Err(format!("{} -> {}: {e}", tmp_link.display(), dst.display()));
                }
                return Ok(());
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("{}: {e}", tmp_link.display())),
        }
    }
    Err(format!(
        "failed to create unique temporary symlink in {}",
        parent.display()
    ))
}

pub fn move_file_safe(src: &Path, dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(e) if e.raw_os_error() == Some(EXDEV) => {
            // rename(2) cannot cross filesystems; copy and remove instead.
            let meta =
                fs::symlink_metadata(src).map_err(|err| format!("{}: {err}", src.display()))?;
            if meta.file_type().is_symlink() {
                let target =
                    fs::read_link(src).map_err(|err| format!("{}: {err}", src.display()))?;
                create_symlink_atomic(&target, dst)?;
                fs::remove_file(src).map_err(|err| format!("{}: {err}", src.display()))?;
                Ok(())
            } else if meta.file_type().is_file() {
                let data = fs::read(src).map_err(|err| format!("{}: {err}", src.display()))?;
                let mode = meta.permissions().mode() & 0o7777;
                write_atomic(dst, &data, mode)?;
                fs::remove_file(src).map_err(|err| format!("{}: {err}", src.display()))?;
                Ok(())
            } else {
                Err(format!("{} -> {}: {e}", src.display(), dst.display()))
            }
        }
        Err(e) => Err(format!("{} -> {}: {e}", src.display(), dst.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::{create_backup_dir, is_safe_rel_path};
    use std::collections::BTreeSet;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn safe_rel_paths() {
        assert!(is_safe_rel_path(".bashrc"));
        assert!(is_safe_rel_path(".config/fish/config.fish"));
        assert!(!is_safe_rel_path(""));
        assert!(!is_safe_rel_path("/etc/passwd"));
        assert!(!is_safe_rel_path("../secret"));
        assert!(!is_safe_rel_path("a/../../b"));
        assert!(!is_safe_rel_path("./foo"));
        assert!(!is_safe_rel_path("foo\0bar"));
    }

    #[test]
    fn backup_dirs_are_unique_and_private() {
        let root = std::env::temp_dir().join(format!("kist-unit-{}-backup", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();

        let mut seen = BTreeSet::new();
        for _ in 0..10 {
            let dir = create_backup_dir(&root, "clone").unwrap();
            assert!(dir.is_dir());
            assert_eq!(
                fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert!(seen.insert(dir), "backup directory reused");
        }
        assert_eq!(
            fs::metadata(&root).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let _ = fs::remove_dir_all(&root);
    }
}
