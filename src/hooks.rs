use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};

use crate::sys::{Paths, git_config_bool};

pub fn run_hook(paths: &Paths, phase: &str, cmd: &str, exit_code: Option<u8>) -> u8 {
    if cmd == "clone" || !git_config_bool(paths, "kist.hooks", false) {
        return 0;
    }

    let hook_path = paths
        .config_dir
        .join("hooks")
        .join(format!("{phase}_{cmd}"));
    if !hook_path.is_file() {
        return 0;
    }

    let is_exec = hook_path
        .metadata()
        .map(|m| m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false);
    if !is_exec {
        return 0;
    }

    let mut command = Command::new(&hook_path);
    command
        .env("KIST_DATA_DIR", &paths.data_dir)
        .env("KIST_CONFIG_DIR", &paths.config_dir)
        .env("KIST_COMMAND", cmd);
    if let Some(code) = exit_code {
        command.env("KIST_EXIT_CODE", code.to_string());
    }
    let status = command
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status();

    match status {
        Ok(s) => s.code().unwrap_or(1) as u8,
        Err(e) => {
            eprintln!("kist: failed to execute hook {}: {e}", hook_path.display());
            1
        }
    }
}
