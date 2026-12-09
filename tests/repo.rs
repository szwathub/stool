//! Repository settings are exercised in isolated Git repositories, never the developer's config.
use std::{fs, path::Path, process::Command};

fn git(path: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(path)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", path.join("no-global"))
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}
fn stool(path: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_stool"));
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", path.join("no-global"))
        .args(["repo", "--path"])
        .arg(path)
        .arg("signingkey");
    command
}

#[test]
fn reset_preview_and_real_reset_preserve_other_settings() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    git(path, &["init"]);
    git(path, &["config", "user.signingkey", "old-key"]);
    git(path, &["config", "commit.gpgsign", "true"]);
    git(path, &["config", "user.email", "alice@example.com"]);
    let config = path.join(".git/config");
    let before = fs::read(&config).unwrap();
    assert!(stool(path)
        .args(["reset", "--dry-run"])
        .status()
        .unwrap()
        .success());
    assert_eq!(before, fs::read(&config).unwrap());
    assert!(stool(path).arg("reset").status().unwrap().success());
    assert!(!fs::read_to_string(&config).unwrap().contains("signingkey"));
    assert_eq!(git(path, &["config", "commit.gpgsign"]), "true");
    assert_eq!(git(path, &["config", "user.email"]), "alice@example.com");
    assert!(stool(path).arg("reset").status().unwrap().success());
}

#[test]
fn incompatible_format_is_rejected_before_gpg_or_writes() {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init"]);
    git(dir.path(), &["config", "gpg.format", "ssh"]);
    let config = dir.path().join(".git/config");
    let before = fs::read(&config).unwrap();
    let output = stool(dir.path())
        .args(["set", &"A".repeat(40)])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("incompatible"));
    assert_eq!(before, fs::read(config).unwrap());
}

#[cfg(unix)]
#[test]
fn set_preview_failed_signing_and_successful_verification() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    git(path, &["init"]);
    let gpg = path.join("fake-gpg");
    let key = "A".repeat(40);
    fs::write(&gpg, format!(r#"#!/bin/sh
case " $* " in
  *--list-secret-keys*) printf 'sec:u:255:22:1:1:0:::::scSC:::+:\nfpr:::::::::{key}:\nuid:::::::::Alice:\n'; exit 0 ;;
esac
if [ -n "$FAIL_SIGN" ]; then echo 'signing failed' >&2; exit 1; fi
while [ "$#" -gt 0 ]; do
  if [ "$1" = --output ]; then shift; printf signature > "$1"; fi
  shift
done
"#)).unwrap();
    fs::set_permissions(&gpg, fs::Permissions::from_mode(0o755)).unwrap();
    git(path, &["config", "gpg.openpgp.program", "missing-old-gpg"]);
    git(path, &["config", "gpg.program", gpg.to_str().unwrap()]);
    let config = path.join(".git/config");
    let before = fs::read(&config).unwrap();
    assert!(stool(path)
        .env("FAIL_SIGN", "1")
        .args(["set", &key, "--dry-run"])
        .status()
        .unwrap()
        .success());
    assert_eq!(before, fs::read(&config).unwrap());
    assert!(!stool(path)
        .env("FAIL_SIGN", "1")
        .args(["set", &key])
        .status()
        .unwrap()
        .success());
    assert_eq!(before, fs::read(&config).unwrap());
    assert!(stool(path).args(["set", &key]).status().unwrap().success());
    assert_eq!(git(path, &["config", "user.signingkey"]), key);
    assert_eq!(git(path, &["config", "commit.gpgsign"]), "true");
    assert!(!fs::read_to_string(config).unwrap().contains("format ="));
    assert!(stool(path).arg("verify").status().unwrap().success());
    assert!(!Command::new("git")
        .arg("-C")
        .arg(path)
        .args(["rev-parse", "--verify", "HEAD"])
        .output()
        .unwrap()
        .status
        .success());
}

#[test]
fn linked_worktree_reset_targets_shared_repository_config() {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("main");
    let linked = dir.path().join("linked");
    fs::create_dir(&main).unwrap();
    git(&main, &["init"]);
    git(
        &main,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-m",
            "initial",
        ],
    );
    git(
        &main,
        &["worktree", "add", "-b", "linked", linked.to_str().unwrap()],
    );
    git(&main, &["config", "user.signingkey", "shared-key"]);
    assert!(stool(&linked).arg("reset").status().unwrap().success());
    assert!(!fs::read_to_string(main.join(".git/config"))
        .unwrap()
        .contains("signingkey"));
    let output = stool(&linked).output().unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("shared by linked worktrees"));
}

#[test]
fn reset_restores_inherited_key_without_modifying_global_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    git(path, &["init"]);
    let global = path.join("no-global");
    fs::write(&global, "[user]\n signingkey = inherited-key\n").unwrap();
    git(path, &["config", "--local", "user.signingkey", "local-key"]);
    assert!(stool(path).arg("reset").status().unwrap().success());
    assert_eq!(git(path, &["config", "user.signingkey"]), "inherited-key");
    assert_eq!(
        fs::read_to_string(global).unwrap(),
        "[user]\n signingkey = inherited-key\n"
    );
}
