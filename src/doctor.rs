use crate::sys::{Paths, SysInfo, git_config_bool, git_config_get, which};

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
    for (tool, required) in [
        ("git", true),
        ("tar", false),
        ("age", false),
        ("gpg", false),
    ] {
        let status = match which(tool) {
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
