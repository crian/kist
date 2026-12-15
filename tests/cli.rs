use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Home {
    dir: PathBuf,
}

impl Home {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("kist-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self { dir }
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.dir.join(rel)
    }

    fn write(&self, rel: &str, content: &str) {
        let p = self.path(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, content).unwrap();
    }

    fn read(&self, rel: &str) -> String {
        fs::read_to_string(self.path(rel)).unwrap()
    }

    fn kist(&self, args: &[&str]) -> Output {
        self.kist_with_env(args, &[])
    }

    fn base_command(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_kist"));
        cmd.args(args)
            .current_dir(&self.dir)
            .env("HOME", &self.dir)
            .env("USER", "tester")
            .env_remove("XDG_DATA_HOME")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("KIST_DATA_DIR")
            .env_remove("KIST_CONFIG_DIR")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.invalid");
        cmd
    }

    fn kist_with_env(&self, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
        let mut cmd = self.base_command(args);
        for (key, value) in extra_env {
            cmd.env(key, value);
        }
        cmd.output().expect("failed to run kist")
    }

    fn kist_in(&self, cwd_rel: &str, args: &[&str]) -> Output {
        let mut cmd = self.base_command(args);
        cmd.current_dir(self.path(cwd_rel));
        cmd.output().expect("failed to run kist")
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.kist(args);
        assert!(
            out.status.success(),
            "kist {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn track(&self, files: &[&str]) {
        self.ok(&["init"]);
        let mut add = vec!["add"];
        add.extend_from_slice(files);
        self.ok(&add);
        self.ok(&["commit", "-q", "-m", "test"]);
    }

    fn data_dir(&self) -> PathBuf {
        self.path(".local/share/kist")
    }

    fn backups(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        collect(&self.data_dir().join("backup"), &mut out);
        out
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect(&p, out);
        } else {
            out.push(p);
        }
    }
}

#[test]
fn alt_backs_up_a_file_it_did_not_create() {
    let h = Home::new("alt-backup");
    h.write("mon.conf##default", "from repo\n");
    h.track(&["mon.conf##default"]);
    h.write("mon.conf", "PRECIOUS\n");

    h.ok(&["alt"]);

    assert_eq!(h.read("mon.conf"), "from repo\n");
    let backups = h.backups();
    assert_eq!(backups.len(), 1);
    assert_eq!(fs::read_to_string(&backups[0]).unwrap(), "PRECIOUS\n");
}

#[test]
fn alt_is_silent_and_backup_free_when_nothing_changes() {
    let h = Home::new("alt-idempotent");
    h.write("mon.conf##default", "x\n");
    h.write("cfg##template", "host={{ kist.user }}\n");
    h.track(&["mon.conf##default", "cfg##template"]);

    let first = h.ok(&["alt"]);
    assert!(first.contains("Linked"), "{first}");
    assert_eq!(h.read("cfg"), "host=tester\n");

    assert_eq!(h.ok(&["alt"]), "");
    assert!(h.backups().is_empty());
}

#[test]
fn alt_failed_backup_does_not_make_the_file_fair_game() {
    let h = Home::new("alt-failed-backup");
    h.write("mon.conf##default", "from repo\n");
    h.track(&["mon.conf##default"]);
    h.write("mon.conf", "PRECIOUS\n");
    // A plain file where the backup directory belongs makes the backup fail.
    fs::create_dir_all(h.data_dir()).unwrap();
    fs::write(h.data_dir().join("backup"), "").unwrap();

    let out = h.kist(&["alt"]);
    assert!(!out.status.success(), "a failed backup must fail the run");
    assert_eq!(h.read("mon.conf"), "PRECIOUS\n");

    fs::remove_file(h.data_dir().join("backup")).unwrap();
    h.ok(&["alt"]);
    assert_eq!(h.read("mon.conf"), "from repo\n");
    let backups = h.backups();
    assert_eq!(backups.len(), 1);
    assert_eq!(fs::read_to_string(&backups[0]).unwrap(), "PRECIOUS\n");
}

#[test]
fn alt_backs_up_a_user_file_that_replaced_a_managed_link() {
    let h = Home::new("alt-replaced-link");
    h.write("mon.conf##default", "from repo\n");
    h.track(&["mon.conf##default"]);
    h.ok(&["alt"]);

    fs::remove_file(h.path("mon.conf")).unwrap();
    h.write("mon.conf", "USER-EDIT\n");
    h.ok(&["alt"]);

    let backups = h.backups();
    assert_eq!(backups.len(), 1);
    assert_eq!(fs::read_to_string(&backups[0]).unwrap(), "USER-EDIT\n");
}

#[test]
fn alt_dry_run_reports_an_error_without_announcing_the_target() {
    let h = Home::new("alt-dry-run-error");
    h.write("mon.conf##default", "from repo\n");
    h.track(&["mon.conf##default"]);
    fs::create_dir_all(h.path("mon.conf")).unwrap();

    let out = h.kist(&["alt", "-n"]);
    assert!(!out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!stdout.contains("[dry-run]"), "{stdout}");
    assert!(h.path("mon.conf").is_dir());
}

#[test]
fn alt_backs_up_a_hand_edited_template_but_not_an_untouched_one() {
    let h = Home::new("alt-template-edit");
    h.write("cfg##template", "host={{ kist.user }}\n");
    h.track(&["cfg##template"]);
    h.ok(&["alt"]);
    assert_eq!(h.read("cfg"), "host=tester\n");

    h.write("cfg##template", "host={{ kist.user }} v2\n");
    h.ok(&["alt"]);
    assert_eq!(h.read("cfg"), "host=tester v2\n");
    assert!(h.backups().is_empty(), "untouched render needs no backup");

    h.write("cfg", "host=tester v2\nMY-EDIT\n");
    h.ok(&["alt"]);
    assert_eq!(h.read("cfg"), "host=tester v2\n");
    let backups = h.backups();
    assert_eq!(backups.len(), 1);
    assert_eq!(
        fs::read_to_string(&backups[0]).unwrap(),
        "host=tester v2\nMY-EDIT\n"
    );
}

#[test]
fn alt_keeps_an_edited_template_when_it_becomes_stale() {
    let h = Home::new("alt-stale-edit");
    h.write("cfg##template", "host={{ kist.user }}\n");
    h.track(&["cfg##template"]);
    h.ok(&["alt"]);

    h.ok(&["rm", "-q", "cfg##template"]);
    h.ok(&["commit", "-q", "-m", "drop"]);
    h.write("cfg", "host=tester\nMY-EDIT\n");
    h.ok(&["alt"]);

    assert!(!h.path("cfg").exists());
    let backups = h.backups();
    assert_eq!(backups.len(), 1);
    assert_eq!(
        fs::read_to_string(&backups[0]).unwrap(),
        "host=tester\nMY-EDIT\n"
    );
}

#[test]
fn alt_dry_run_only_lists_what_a_real_run_would_do() {
    let h = Home::new("alt-dry-run-plan");
    h.write("mon.conf##default", "x\n");
    h.write("cfg##template", "host={{ kist.user }}\n");
    h.track(&["mon.conf##default", "cfg##template"]);

    let before = h.ok(&["alt", "-n"]);
    assert!(before.contains("[dry-run] link"), "{before}");
    assert!(before.contains("[dry-run] render"), "{before}");
    assert!(!h.path("mon.conf").exists(), "dry run must not write");

    h.ok(&["alt"]);
    assert_eq!(h.ok(&["alt", "-n"]), "");
}

#[test]
fn alt_reports_a_mode_only_fix_as_such() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let h = Home::new("alt-mode-only");
    h.write("cfg##template", "host={{ kist.user }}\n");
    h.track(&["cfg##template"]);
    h.ok(&["alt"]);
    let want = fs::metadata(h.path("cfg")).unwrap().permissions().mode() & 0o7777;

    fs::set_permissions(h.path("cfg"), fs::Permissions::from_mode(0o600)).unwrap();
    let before = fs::metadata(h.path("cfg")).unwrap();
    let (ino, mtime, mtime_nsec) = (before.ino(), before.mtime(), before.mtime_nsec());
    let content_before = h.read("cfg");
    let out = h.ok(&["alt"]);

    assert!(out.contains("Fixed mode"), "{out}");
    assert!(!out.contains("Rendered"), "{out}");
    let after = fs::metadata(h.path("cfg")).unwrap();
    assert_eq!(after.permissions().mode() & 0o7777, want);
    assert_eq!(after.ino(), ino, "mode-only fix must not replace the file");
    assert_eq!(
        (after.mtime(), after.mtime_nsec()),
        (mtime, mtime_nsec),
        "mode-only fix must not touch mtime"
    );
    assert_eq!(h.read("cfg"), content_before);
    assert!(h.backups().is_empty());
}

#[test]
fn alt_dry_run_does_not_pretend_to_know_the_backup_timestamp() {
    let h = Home::new("alt-dry-run-backup-path");
    h.write("mon.conf##default", "from repo\n");
    h.track(&["mon.conf##default"]);
    h.write("mon.conf", "PRECIOUS\n");

    let out = h.ok(&["alt", "-n"]);
    assert!(out.contains("[dry-run] backup:"), "{out}");
    assert!(out.contains("alt-<timestamp>"), "{out}");
    assert_eq!(h.read("mon.conf"), "PRECIOUS\n", "dry run must not write");
}

#[test]
fn non_utf8_arguments_fail_cleanly_instead_of_panicking() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let h = Home::new("non-utf8-arg");
    let out = Command::new(env!("CARGO_BIN_EXE_kist"))
        .arg(OsStr::from_bytes(b"status\xff"))
        .env("HOME", &h.dir)
        .output()
        .unwrap();

    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("UTF-8"), "{stderr}");
    assert!(!stderr.contains("panicked"), "{stderr}");
}

#[test]
fn hide_leaves_unrelated_files_untouched() {
    use std::os::unix::fs::MetadataExt;
    use std::time::{Duration, SystemTime};

    let h = Home::new("hide-no-rewrite");
    let files = [".config/app/a.toml", ".config/app/b.toml", ".bashrc"];
    // An mtime far in the past: a rewrite would replace it with "now".
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    for f in files {
        h.write(f, "content\n");
        fs::File::options()
            .write(true)
            .open(h.path(f))
            .unwrap()
            .set_modified(old)
            .unwrap();
    }
    h.write("README.md", "readme\n");
    h.write("LICENSE", "license\n");
    h.write(".config/kist/hide", "README.md\nLICENSE\n");
    h.track(&[
        ".config/app/a.toml",
        ".config/app/b.toml",
        ".bashrc",
        "README.md",
        "LICENSE",
    ]);
    let stat = |f: &str| {
        let m = fs::metadata(h.path(f)).unwrap();
        (m.ino(), m.mtime(), m.mtime_nsec())
    };
    let before: Vec<_> = files.iter().map(|f| stat(f)).collect();

    h.ok(&["hide"]);

    let after: Vec<_> = files.iter().map(|f| stat(f)).collect();
    assert_eq!(
        before, after,
        "hide must not rewrite files it does not hide"
    );
    assert!(!h.path("README.md").exists());
    assert!(!h.path("LICENSE").exists());
    assert_eq!(h.ok(&["config", "core.sparseCheckout"]).trim(), "true");

    // Running it again is a no-op as well.
    h.ok(&["hide"]);
    let again: Vec<_> = files.iter().map(|f| stat(f)).collect();
    assert_eq!(before, again);
}

#[test]
fn clone_sets_up_remote_tracking() {
    let remote = std::env::temp_dir().join(format!("kist-test-{}-remote.git", std::process::id()));
    let _ = fs::remove_dir_all(&remote);
    let git = |args: &[&str]| {
        let st = Command::new("git").args(args).output().unwrap();
        assert!(
            st.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&st.stderr)
        );
    };
    git(&[
        "init",
        "-q",
        "--bare",
        "-b",
        "main",
        remote.to_str().unwrap(),
    ]);

    let src = Home::new("clone-src");
    src.write(".bashrc", "bash\n");
    src.track(&[".bashrc"]);
    src.ok(&["remote", "add", "origin", remote.to_str().unwrap()]);
    src.ok(&["push", "-q", "-u", "origin", "HEAD:main"]);

    let dst = Home::new("clone-dst");
    dst.ok(&["clone", remote.to_str().unwrap()]);
    assert_eq!(dst.read(".bashrc"), "bash\n");

    let status = dst.ok(&["status", "-sb"]);
    assert!(
        status.lines().next().unwrap().contains("origin/main"),
        "{status}"
    );

    let _ = fs::remove_dir_all(&remote);
}
fn git_command(dir: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.invalid");
    cmd
}

fn git_in(dir: &Path, args: &[&str]) {
    let out = git_command(dir, args).output().unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn git_stdout(dir: &Path, args: &[&str]) -> String {
    let out = git_command(dir, args).output().unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn bare_remote(name: &str) -> PathBuf {
    let remote = std::env::temp_dir().join(format!("kist-test-{}-{name}.git", std::process::id()));
    let _ = fs::remove_dir_all(&remote);
    git_in(
        &std::env::temp_dir(),
        &[
            "init",
            "-q",
            "--bare",
            "-b",
            "main",
            remote.to_str().unwrap(),
        ],
    );
    remote
}

fn remote_with_bashrc(name: &str) -> PathBuf {
    let remote = bare_remote(name);
    let src = Home::new(&format!("{name}-src"));
    src.write(".bashrc", "bash\n");
    src.track(&[".bashrc"]);
    src.ok(&["remote", "add", "origin", remote.to_str().unwrap()]);
    src.ok(&["push", "-q", "-u", "origin", "HEAD:main"]);
    remote
}

fn push_evil_commit(remote: &Path, name: &str, rel: &str) {
    let evil = Home::new(name);
    git_in(&evil.dir, &["clone", "-q", remote.to_str().unwrap(), "."]);
    evil.write(rel, "evil\n");
    git_in(&evil.dir, &["add", rel]);
    git_in(&evil.dir, &["commit", "-q", "-m", "evil"]);
    git_in(&evil.dir, &["push", "-q", "origin", "HEAD:main"]);
}

#[test]
fn clone_rejects_internal_repo_paths() {
    let remote = bare_remote("clone-internal");
    let src = Home::new("clone-internal-src");
    src.write(".local/share/kist/repo.git/pwn", "evil\n");
    src.write(".local/share/kist/backup/x", "evil\n");
    src.write(".config/kist/hooks/pre_alt", "evil\n");
    git_in(&src.dir, &["init", "-q", "-b", "main"]);
    git_in(
        &src.dir,
        &[
            "add",
            ".local/share/kist/repo.git/pwn",
            ".local/share/kist/backup/x",
            ".config/kist/hooks/pre_alt",
        ],
    );
    git_in(&src.dir, &["commit", "-q", "-m", "internal"]);
    git_in(
        &src.dir,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    git_in(&src.dir, &["push", "-q", "origin", "HEAD:main"]);

    let dst = Home::new("clone-internal-dst");
    let out = dst.kist(&["clone", remote.to_str().unwrap()]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("internal path"), "{stderr}");
    assert!(!dst.path(".local/share/kist/repo.git/pwn").exists());
    assert!(!dst.path(".local/share/kist/backup/x").exists());
    assert!(!dst.path(".config/kist/hooks/pre_alt").exists());
    assert!(!dst.data_dir().join("repo.git").exists());
    let _ = fs::remove_dir_all(&remote);
}

#[test]
fn clone_allows_tracked_bootstrap_file() {
    let remote = bare_remote("clone-bootstrap");
    let src = Home::new("clone-bootstrap-src");
    src.write(".config/kist/bootstrap", "#!/bin/sh\ntrue\n");
    git_in(&src.dir, &["init", "-q", "-b", "main"]);
    git_in(&src.dir, &["add", ".config/kist/bootstrap"]);
    git_in(&src.dir, &["commit", "-q", "-m", "bootstrap"]);
    git_in(
        &src.dir,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    git_in(&src.dir, &["push", "-q", "origin", "HEAD:main"]);

    let dst = Home::new("clone-bootstrap-dst");
    let out = dst.kist(&["clone", remote.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(dst.read(".config/kist/bootstrap"), "#!/bin/sh\ntrue\n");
    let _ = fs::remove_dir_all(&remote);
}

#[test]
fn clone_empty_remote_succeeds() {
    let remote = bare_remote("clone-empty");
    git_in(&remote, &["symbolic-ref", "HEAD", "refs/heads/main"]);

    let dst = Home::new("clone-empty-dst");
    let out = dst.kist(&["clone", remote.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("empty"), "{stdout}");
    assert!(dst.data_dir().join("repo.git").is_dir());

    dst.ok(&["status"]);
    dst.write(".bashrc", "bash\n");
    dst.ok(&["add", ".bashrc"]);
    dst.ok(&["commit", "-q", "-m", "first"]);
    assert!(dst.ok(&["log", "--oneline"]).contains("first"));
    let _ = fs::remove_dir_all(&remote);
}

#[test]
fn alt_skips_internal_targets() {
    let h = Home::new("alt-internal");
    h.ok(&["init"]);
    h.write(".local/share/kist/repo.git/pwn##default", "from repo\n");
    h.ok(&["add", "-f", ".local/share/kist/repo.git/pwn##default"]);
    h.ok(&["commit", "-q", "-m", "internal"]);

    let out = h.kist(&["alt"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("internal"), "{stderr}");
    assert!(!h.path(".local/share/kist/repo.git/pwn").exists());
}

#[test]
fn pull_guard_runs_between_fetch_and_merge() {
    let remote = remote_with_bashrc("pull-guard");
    let dst = Home::new("pull-guard-dst");
    dst.ok(&["clone", remote.to_str().unwrap()]);
    let before = dst.ok(&["rev-parse", "HEAD"]).trim().to_string();
    push_evil_commit(&remote, "pull-guard-evil", ".local/share/kist/repo.git/pwn");

    let out = dst.kist(&["pull"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("internal path"), "{stderr}");
    assert!(!dst.data_dir().join("repo.git/pwn").exists());
    let after = dst.ok(&["rev-parse", "HEAD"]).trim().to_string();
    assert_eq!(before, after);
    let _ = fs::remove_dir_all(&remote);
}

#[test]
fn pull_without_upstream_fails_and_merges_nothing() {
    let remote = bare_remote("pull-no-upstream");
    let h = Home::new("pull-no-upstream-dst");
    h.write(".bashrc", "bash\n");
    h.track(&[".bashrc"]);
    h.ok(&["remote", "add", "origin", remote.to_str().unwrap()]);
    h.ok(&["push", "-q", "origin", "HEAD:main"]);
    push_evil_commit(&remote, "pull-no-upstream-evil", ".bashrc");

    let out = h.kist(&["pull"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("no upstream"), "{stderr}");
    assert_eq!(h.read(".bashrc"), "bash\n");
    let _ = fs::remove_dir_all(&remote);
}

#[test]
fn pull_detached_head_fails_and_merges_nothing() {
    let remote = remote_with_bashrc("pull-detached");
    let dst = Home::new("pull-detached-dst");
    dst.ok(&["clone", remote.to_str().unwrap()]);
    dst.ok(&["checkout", "--detach", "HEAD"]);
    let before = dst.ok(&["rev-parse", "HEAD"]).trim().to_string();
    push_evil_commit(&remote, "pull-detached-evil", ".bashrc");

    let out = dst.kist(&["pull"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("detached"), "{stderr}");
    assert_eq!(dst.read(".bashrc"), "bash\n");
    assert_eq!(dst.ok(&["rev-parse", "HEAD"]).trim(), before);
    let _ = fs::remove_dir_all(&remote);
}

#[test]
fn pull_with_dead_upstream_fails_and_merges_nothing() {
    let remote = remote_with_bashrc("pull-dead-upstream");
    let dst = Home::new("pull-dead-upstream-dst");
    dst.ok(&["clone", remote.to_str().unwrap()]);
    dst.ok(&["config", "branch.main.merge", "refs/heads/gone"]);
    let before = dst.ok(&["rev-parse", "HEAD"]).trim().to_string();
    push_evil_commit(&remote, "pull-dead-upstream-evil", ".bashrc");

    let out = dst.kist(&["pull"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("does not exist"), "{stderr}");
    assert_eq!(dst.read(".bashrc"), "bash\n");
    assert_eq!(dst.ok(&["rev-parse", "HEAD"]).trim(), before);
    let _ = fs::remove_dir_all(&remote);
}

#[test]
fn pull_fast_forwards_to_upstream() {
    let remote = remote_with_bashrc("pull-upstream");
    let dst = Home::new("pull-upstream-dst");
    dst.ok(&["clone", remote.to_str().unwrap()]);
    push_evil_commit(&remote, "pull-upstream-evil", ".bashrc");

    let out = dst.kist(&["pull"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(dst.read(".bashrc"), "evil\n");
    let _ = fs::remove_dir_all(&remote);
}

#[test]
fn restore_accepts_internal_ancestor_paths() {
    let h = Home::new("restore-ancestors");
    h.write(".config/app/config", "v1\n");
    h.write(".local/share/other", "v1\n");
    h.track(&[".config/app/config", ".local/share/other"]);
    h.write(".config/app/config", "v2\n");
    h.write(".local/share/other", "v2\n");

    h.ok(&["restore", "--", ".config"]);
    assert_eq!(h.read(".config/app/config"), "v1\n");
    h.ok(&["restore", "--", ".local"]);
    assert_eq!(h.read(".local/share/other"), "v1\n");
}

#[test]
fn merge_rejects_evil_second_fetch_head_entry() {
    let remote = remote_with_bashrc("fetch-head-multi");
    let evil = Home::new("fetch-head-multi-evil");
    git_in(&evil.dir, &["clone", "-q", remote.to_str().unwrap(), "."]);
    git_in(&evil.dir, &["checkout", "-q", "-b", "evil"]);
    evil.write(".config/kist/hooks/pre_alt", "evil\n");
    git_in(&evil.dir, &["add", ".config/kist/hooks/pre_alt"]);
    git_in(&evil.dir, &["commit", "-q", "-m", "evil"]);
    git_in(&evil.dir, &["push", "-q", "origin", "HEAD:evil"]);

    let dst = Home::new("fetch-head-multi-dst");
    dst.ok(&["clone", remote.to_str().unwrap()]);
    let before = dst.ok(&["rev-parse", "HEAD"]).trim().to_string();
    dst.ok(&["fetch", remote.to_str().unwrap(), "main", "evil"]);
    dst.ok(&["update-ref", "-d", "refs/remotes/origin/evil"]);
    let out = dst.kist(&["merge", "--ff-only", "FETCH_HEAD"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("internal path"), "{stderr}");
    assert!(!dst.path(".config/kist/hooks/pre_alt").exists());
    assert_eq!(dst.ok(&["rev-parse", "HEAD"]).trim(), before);

    let clean_remote = remote_with_bashrc("fetch-head-clean");
    let clean = Home::new("fetch-head-clean-dst");
    clean.ok(&["clone", clean_remote.to_str().unwrap()]);
    clean.ok(&["fetch", clean_remote.to_str().unwrap(), "main"]);
    let out = clean.kist(&["merge", "--ff-only", "FETCH_HEAD"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = fs::remove_dir_all(&remote);
    let _ = fs::remove_dir_all(&clean_remote);
}

#[test]
fn two_backups_in_the_same_second_are_kept() {
    let h = Home::new("alt-two-backups");
    h.write("mon.conf##default", "from repo\n");
    h.track(&["mon.conf##default"]);
    h.write("mon.conf", "FIRST\n");
    h.ok(&["alt"]);
    assert_eq!(h.read("mon.conf"), "from repo\n");

    fs::remove_file(h.path("mon.conf")).unwrap();
    h.write("mon.conf", "SECOND\n");
    h.ok(&["alt"]);
    assert_eq!(h.read("mon.conf"), "from repo\n");

    let backups = h.backups();
    assert_eq!(backups.len(), 2);
    let mut contents: Vec<String> = backups
        .iter()
        .map(|p| fs::read_to_string(p).unwrap())
        .collect();
    contents.sort();
    assert_eq!(
        contents,
        vec!["FIRST\n".to_string(), "SECOND\n".to_string()]
    );
}

#[test]
fn unknown_flags_fail_without_running() {
    use std::os::unix::fs::PermissionsExt;

    let h = Home::new("strict-args");
    h.write("mon.conf##default", "from repo\n");
    h.write("mon.conf", "PRECIOUS\n");
    h.track(&["mon.conf##default"]);

    let out = h.kist(&["alt", "--dry-runx"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(h.read("mon.conf"), "PRECIOUS\n");

    h.write(".local/share/kist/archive", "dummy\n");
    let bin = h.path("bin");
    fs::create_dir_all(&bin).unwrap();
    let age = bin.join("age");
    fs::write(&age, "#!/bin/sh\n: > \"$HOME/cipher-called\"\n").unwrap();
    fs::set_permissions(&age, fs::Permissions::from_mode(0o755)).unwrap();
    let path_env = bin.to_str().unwrap();

    let out = h.kist_with_env(&["decrypt", "--lst"], &[("PATH", path_env)]);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("unknown option"), "{stderr}");
    assert!(!h.path("cipher-called").exists());

    let hc = Home::new("strict-args-clone");
    let out = hc.kist(&["clone", "https://example.invalid/x.git", "-b"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(!hc.data_dir().join("repo.git").exists());

    assert_eq!(h.kist(&["init", "--bogus"]).status.code(), Some(2));
    assert_eq!(h.kist(&["list", "extra"]).status.code(), Some(2));
    assert_eq!(h.kist(&["perms", "-x"]).status.code(), Some(2));
    assert_eq!(
        h.kist(&["introspect", "commands", "extra"]).status.code(),
        Some(2)
    );
    assert_eq!(h.kist(&["introspect"]).status.code(), Some(2));
    assert_eq!(h.kist(&["introspect", "bogus"]).status.code(), Some(2));
    assert_eq!(h.kist(&["clone"]).status.code(), Some(2));

    let out = h.kist(&["alt", "-n"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = h.kist_with_env(&["decrypt", "-l"], &[("PATH", path_env)]);
    assert_ne!(out.status.code(), Some(2));
    let out = h.kist(&["list", "-a"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = h.kist(&["init", "-f"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn clone_rejects_internal_ancestor_paths() {
    let remote = bare_remote("clone-ancestor");
    let src = Home::new("clone-ancestor-src");
    src.write(".config", "evil\n");
    src.write(".local/share", "evil\n");
    git_in(&src.dir, &["init", "-q", "-b", "main"]);
    git_in(&src.dir, &["add", ".config", ".local/share"]);
    git_in(&src.dir, &["commit", "-q", "-m", "ancestor"]);
    git_in(
        &src.dir,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    git_in(&src.dir, &["push", "-q", "origin", "HEAD:main"]);

    let dst = Home::new("clone-ancestor-dst");
    let out = dst.kist(&["clone", remote.to_str().unwrap()]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("internal path"), "{stderr}");
    assert!(!dst.path(".config").exists());
    assert!(!dst.data_dir().join("repo.git").exists());
    let _ = fs::remove_dir_all(&remote);
}

#[test]
fn clone_rejects_non_utf8_paths() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let remote = bare_remote("clone-non-utf8");
    let src = Home::new("clone-non-utf8-src");
    let evil = Path::new(&src.dir).join(OsStr::from_bytes(b".local/share/kist/repo.git/evil\xff"));
    fs::create_dir_all(evil.parent().unwrap()).unwrap();
    fs::write(&evil, "evil\n").unwrap();
    git_in(&src.dir, &["init", "-q", "-b", "main"]);
    git_in(&src.dir, &["add", "-A"]);
    git_in(&src.dir, &["commit", "-q", "-m", "non-utf8"]);
    git_in(
        &src.dir,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    git_in(&src.dir, &["push", "-q", "origin", "HEAD:main"]);

    let dst = Home::new("clone-non-utf8-dst");
    let out = dst.kist(&["clone", remote.to_str().unwrap()]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("non-UTF-8"), "{stderr}");
    assert!(!dst.data_dir().join("repo.git").exists());
    let _ = fs::remove_dir_all(&remote);
}

#[test]
fn guards_are_cwd_independent() {
    let remote = bare_remote("cwd-clone");
    let src = Home::new("cwd-clone-src");
    src.write(".local/share/kist/repo.git/pwn", "evil\n");
    src.write(".bashrc", "bash\n");
    git_in(&src.dir, &["init", "-q", "-b", "main"]);
    git_in(
        &src.dir,
        &["add", ".local/share/kist/repo.git/pwn", ".bashrc"],
    );
    git_in(&src.dir, &["commit", "-q", "-m", "internal"]);
    git_in(
        &src.dir,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    git_in(&src.dir, &["push", "-q", "origin", "HEAD:main"]);

    let dst = Home::new("cwd-clone-dst");
    fs::create_dir_all(dst.path("sub")).unwrap();
    let out = dst.kist_in("sub", &["clone", remote.to_str().unwrap()]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("internal path"), "{stderr}");
    assert!(!dst.data_dir().join("repo.git").exists());
    assert!(!dst.path(".bashrc").exists());

    let remote2 = remote_with_bashrc("cwd-merge");
    let dst2 = Home::new("cwd-merge-dst");
    dst2.ok(&["clone", remote2.to_str().unwrap()]);
    let before = dst2.ok(&["rev-parse", "HEAD"]).trim().to_string();
    push_evil_commit(&remote2, "cwd-merge-evil", ".local/share/kist/repo.git/pwn");
    dst2.ok(&["fetch"]);
    fs::create_dir_all(dst2.path("sub")).unwrap();
    let out = dst2.kist_in("sub", &["merge", "--ff-only", "origin/main"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("internal path"), "{stderr}");
    assert!(!dst2.data_dir().join("repo.git/pwn").exists());
    assert_eq!(dst2.ok(&["rev-parse", "HEAD"]).trim(), before);

    let _ = fs::remove_dir_all(&remote);
    let _ = fs::remove_dir_all(&remote2);
}

#[test]
fn checkout_rejects_dangling_commit_with_internal_paths() {
    let remote = remote_with_bashrc("dangling-sha");
    let dst = Home::new("dangling-sha-dst");
    dst.ok(&["clone", remote.to_str().unwrap()]);
    let before = dst.ok(&["rev-parse", "HEAD"]).trim().to_string();
    push_evil_commit(&remote, "dangling-sha-evil", ".config/kist/hooks/pre_alt");
    let evil_sha = git_stdout(&remote, &["rev-parse", "refs/heads/main"]);

    dst.ok(&["fetch"]);
    let repo = dst.data_dir().join("repo.git");
    let repo_arg = format!("--git-dir={}", repo.display());
    let wt_arg = format!("--work-tree={}", dst.dir.display());
    git_in(
        &dst.dir,
        &[
            &repo_arg,
            &wt_arg,
            "update-ref",
            "-d",
            "refs/remotes/origin/main",
        ],
    );
    git_in(&remote, &["update-ref", "-d", "refs/heads/main"]);
    let _ = fs::remove_file(repo.join("FETCH_HEAD"));

    let out = dst.kist(&["checkout", &evil_sha]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("internal path"), "{stderr}");
    assert!(!dst.path(".config/kist/hooks/pre_alt").exists());
    assert_eq!(dst.ok(&["rev-parse", "HEAD"]).trim(), before);
    let _ = fs::remove_dir_all(&remote);
}

#[test]
fn pull_rejects_arguments() {
    let remote = remote_with_bashrc("pull-args");
    let dst = Home::new("pull-args-dst");
    dst.ok(&["clone", remote.to_str().unwrap()]);
    let before = dst.ok(&["rev-parse", "HEAD"]).trim().to_string();
    push_evil_commit(&remote, "pull-args-evil", ".bashrc");

    let out = dst.kist(&["pull", "origin", "main"]);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("takes no arguments"), "{stderr}");
    assert_eq!(dst.ok(&["rev-parse", "HEAD"]).trim(), before);
    assert_eq!(dst.read(".bashrc"), "bash\n");
    let _ = fs::remove_dir_all(&remote);
}

#[test]
fn list_scopes_to_subdirectory_and_rejects_outside_home() {
    let h = Home::new("list-subdir");
    h.write(".bashrc", "bash\n");
    h.write("sub/a.txt", "a\n");
    h.write("sub/nested/b.txt", "b\n");
    h.write("other/c.txt", "c\n");
    h.track(&[".bashrc", "sub/a.txt", "sub/nested/b.txt", "other/c.txt"]);

    let out = h.kist_in("sub", &["list"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut listed: Vec<&str> = stdout.lines().collect();
    listed.sort_unstable();
    assert_eq!(listed, vec!["sub/a.txt", "sub/nested/b.txt"]);

    let out_all = h.kist_in("sub", &["list", "-a"]);
    assert!(
        out_all.status.success(),
        "{}",
        String::from_utf8_lossy(&out_all.stderr)
    );
    let stdout_all = String::from_utf8_lossy(&out_all.stdout);
    let mut listed_all: Vec<&str> = stdout_all.lines().collect();
    listed_all.sort_unstable();
    assert_eq!(
        listed_all,
        vec![".bashrc", "other/c.txt", "sub/a.txt", "sub/nested/b.txt"]
    );

    let outside =
        std::env::temp_dir().join(format!("kist-test-{}-list-outside", std::process::id()));
    let _ = fs::remove_dir_all(&outside);
    fs::create_dir_all(&outside).unwrap();
    let mut cmd = h.base_command(&["list"]);
    let out_outside = cmd.current_dir(&outside).output().unwrap();
    assert!(!out_outside.status.success());
    assert!(
        out_outside.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&out_outside.stdout)
    );
    assert!(
        String::from_utf8_lossy(&out_outside.stderr).contains("outside $HOME"),
        "{}",
        String::from_utf8_lossy(&out_outside.stderr)
    );
    let _ = fs::remove_dir_all(&outside);
}

#[test]
fn hide_refuses_symlinked_meta_root() {
    let h = Home::new("meta-symlink-root");
    h.write("README.md", "readme\n");
    h.write(".config/kist/hide", "README.md\n");
    h.track(&["README.md"]);
    fs::create_dir_all(h.path("outside")).unwrap();
    std::os::unix::fs::symlink(h.path("outside"), h.path(".config/kist/meta")).unwrap();

    let out = h.kist(&["hide"]);
    assert!(!out.status.success(), "symlinked meta root must fail");
    assert!(!h.path("outside/README.md").exists());
}

#[test]
fn hide_fails_when_head_cannot_be_listed() {
    let h = Home::new("meta-no-head");
    h.ok(&["init"]);
    h.write("README.md", "readme\n");
    h.write(".config/kist/hide", "README.md\n");

    let out = h.kist(&["hide"]);
    assert!(!out.status.success(), "missing HEAD must fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("failed to list meta files"), "{stderr}");
}

#[test]
fn perms_secures_ssh_config_and_authorized_keys() {
    use std::os::unix::fs::PermissionsExt;

    let h = Home::new("perms-ssh");
    for (name, mode) in [
        ("config", 0o666),
        ("authorized_keys", 0o664),
        ("known_hosts", 0o666),
        ("id_ed25519.pub", 0o666),
    ] {
        h.write(&format!(".ssh/{name}"), "data\n");
        fs::set_permissions(
            h.path(&format!(".ssh/{name}")),
            fs::Permissions::from_mode(mode),
        )
        .unwrap();
    }

    h.ok(&["perms"]);

    let mode = |rel: &str| fs::metadata(h.path(rel)).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode(".ssh/config"), 0o600);
    assert_eq!(mode(".ssh/authorized_keys"), 0o600);
    assert_eq!(mode(".ssh/known_hosts"), 0o666);
    assert_eq!(mode(".ssh/id_ed25519.pub"), 0o666);
}

#[test]
fn doctor_exits_zero_without_encryption() {
    let h = Home::new("doctor-no-encrypt");
    h.ok(&["init"]);

    let out = h.kist(&["doctor"]);
    assert!(
        out.status.success(),
        "doctor must succeed without encryption"
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("git"), "{stdout}");
}

#[test]
fn doctor_marks_encryption_tools_required() {
    use std::os::unix::fs::PermissionsExt;

    fn on_path(tool: &str) -> bool {
        let Some(path_var) = std::env::var_os("PATH") else {
            return false;
        };
        std::env::split_paths(&path_var).any(|dir| {
            let candidate = dir.join(tool);
            fs::metadata(&candidate)
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
    }

    let h = Home::new("doctor-encrypt");
    h.ok(&["init"]);
    h.write(".config/kist/encrypt", "\n");

    let out = h.kist(&["doctor"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("tar"), "{stdout}");
    assert!(stdout.contains("age"), "{stdout}");
    // A missing required tool must surface as MISSING with a non-zero exit.
    if ["tar", "age"].iter().any(|t| !on_path(t)) {
        assert!(!out.status.success(), "{stdout}");
        assert!(stdout.contains("MISSING (required)"), "{stdout}");
    }
}
