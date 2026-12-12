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
        Command::new(env!("CARGO_BIN_EXE_kist"))
            .args(args)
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
            .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
            .output()
            .expect("failed to run kist")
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
    use std::os::unix::fs::PermissionsExt;

    let h = Home::new("alt-mode-only");
    h.write("cfg##template", "host={{ kist.user }}\n");
    h.track(&["cfg##template"]);
    h.ok(&["alt"]);
    let want = fs::metadata(h.path("cfg")).unwrap().permissions().mode() & 0o7777;

    fs::set_permissions(h.path("cfg"), fs::Permissions::from_mode(0o600)).unwrap();
    let out = h.ok(&["alt"]);

    assert!(out.contains("Fixed mode"), "{out}");
    assert!(!out.contains("Rendered"), "{out}");
    assert_eq!(
        fs::metadata(h.path("cfg")).unwrap().permissions().mode() & 0o7777,
        want
    );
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
