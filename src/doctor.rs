use std::fs;
use std::process::Command;

use crate::sys::{Paths, SysInfo, git_config_bool, git_config_get, which};

fn encryption_in_use(paths: &Paths) -> bool {
    paths.config_dir.join("encrypt").exists() || paths.archive_file.exists()
}

fn tool_required(tool: &str, encryption_in_use: bool, cipher: &str) -> bool {
    match tool {
        "git" => true,
        "tar" => encryption_in_use,
        "age" => encryption_in_use && cipher == "age",
        "gpg" => encryption_in_use && cipher == "gpg",
        _ => false,
    }
}

fn git_version_token(output: &str) -> Option<&str> {
    let rest = output
        .trim()
        .strip_prefix("git version ")
        .unwrap_or(output.trim());
    let token = rest.split_whitespace().next()?;
    if token.is_empty() { None } else { Some(token) }
}

fn parse_git_version(output: &str) -> Option<(u32, u32)> {
    let mut parts = git_version_token(output)?.split('.');
    let major: u32 = parts.next()?.parse().ok()?;
    let minor: u32 = parts.next()?.parse().ok()?;
    Some((major, minor))
}

fn git_version() -> Option<(String, (u32, u32))> {
    let out = Command::new("git").arg("--version").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let token = git_version_token(&text)?.to_string();
    let parsed = parse_git_version(&token)?;
    Some((token, parsed))
}

fn hide_active(paths: &Paths) -> bool {
    if git_config_bool(paths, "core.sparseCheckout", false) {
        return true;
    }
    let Ok(content) = fs::read_to_string(paths.config_dir.join("hide")) else {
        return false;
    };
    content
        .lines()
        .map(str::trim)
        .any(|l| !l.is_empty() && !l.starts_with('#'))
}

pub fn cmd_doctor(paths: &Paths) -> u8 {
    let info = SysInfo::detect(paths);

    println!("System:");
    println!("  os:       {}", info.os);
    if info.distro_like.is_empty() {
        println!("  distro:   {}", info.distro);
    } else {
        println!(
            "  distro:   {} (like: {})",
            info.distro,
            info.distro_like.join(", ")
        );
    }
    println!("  hostname: {}", info.hostname);
    println!("  user:     {}", info.user);
    println!(
        "  classes:  {}",
        if info.classes.is_empty() {
            "(none)".to_string()
        } else {
            info.classes.join(", ")
        }
    );

    println!("\nPaths:");
    println!("  home:     {}", paths.home.display());
    println!(
        "  repo:     {} [{}]",
        paths.repo_dir.display(),
        if paths.repo_dir.exists() {
            "ok"
        } else {
            "not initialized"
        }
    );
    println!("  config:   {}", paths.config_dir.display());
    println!(
        "  archive:  {} [{}]",
        paths.archive_file.display(),
        if paths.archive_file.exists() {
            "present"
        } else {
            "none"
        }
    );

    let hooks_enabled = git_config_bool(paths, "kist.hooks", false);
    let auto_alt = git_config_bool(paths, "kist.auto-alt", true);
    let auto_perms = git_config_bool(paths, "kist.auto-perms", true);
    let cipher = git_config_get(paths, "kist.cipher").unwrap_or_else(|| "age".to_string());

    println!("\nConfig:");
    println!(
        "  hooks:      {}",
        if hooks_enabled {
            "enabled"
        } else {
            "disabled (enable via: kist config kist.hooks true)"
        }
    );
    println!("  auto-alt:   {auto_alt}");
    println!("  auto-perms: {auto_perms}");
    println!("  cipher:     {cipher}");
    let recipient_key = if cipher == "gpg" {
        "kist.gpg-recipient"
    } else {
        "kist.age-recipient"
    };
    if git_config_get(paths, recipient_key).is_some() {
        println!("  key mode:   recipient ({recipient_key})");
    } else {
        println!(
            "  key mode:   passphrase (public repo? prefer: kist config {recipient_key} <recipient>)"
        );
    }

    println!("\nExternal tools:");
    let mut missing_required = false;
    let encryption = encryption_in_use(paths);
    let hide = hide_active(paths);
    for tool in ["git", "tar", "age", "gpg"] {
        let required = tool_required(tool, encryption, &cipher);
        let status = match which(tool) {
            Some(p) if tool == "git" => match git_version() {
                Some((version, parsed)) if hide && parsed < (2, 35) => {
                    missing_required = true;
                    format!("too old ({version}, >= 2.35 required for hide)")
                }
                Some((version, _)) => format!("ok ({}, {version})", p.display()),
                None => format!("ok ({})", p.display()),
            },
            Some(p) => format!("ok ({})", p.display()),
            None if required => {
                missing_required = true;
                "MISSING (required)".to_string()
            }
            None => "not installed (optional)".to_string(),
        };
        println!("  {tool:<8} {status}");
    }

    u8::from(missing_required)
}

#[cfg(test)]
mod tests {
    use super::{parse_git_version, tool_required};

    #[test]
    fn parses_git_versions() {
        assert_eq!(parse_git_version("git version 2.56.1"), Some((2, 56)));
        assert_eq!(parse_git_version("git version 2.35.0"), Some((2, 35)));
        assert_eq!(
            parse_git_version("git version 2.35.0.windows.1"),
            Some((2, 35))
        );
        assert_eq!(parse_git_version("garbage"), None);
        assert_eq!(parse_git_version(""), None);
        assert_eq!(parse_git_version("git version"), None);
    }

    #[test]
    fn tool_required_matrix() {
        for cipher in ["age", "gpg"] {
            assert!(tool_required("git", false, cipher));
            assert!(tool_required("git", true, cipher));
            assert!(!tool_required("tar", false, cipher));
            assert!(tool_required("tar", true, cipher));
            assert!(!tool_required("age", false, cipher));
            assert!(!tool_required("gpg", false, cipher));
            assert_eq!(tool_required("age", true, cipher), cipher == "age");
            assert_eq!(tool_required("gpg", true, cipher), cipher == "gpg");
        }
        assert!(!tool_required("unknown", true, "age"));
    }
}
