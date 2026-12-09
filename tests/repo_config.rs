//! Identity selection uses isolated homes and never executes legacy shell scripts.
use std::{fs, path::Path, process::Command};
const PROFILES: &str = r#"
[[identities]]
id = "personal"
name = "Personal Name"
email = "personal@example.com"
signingkey = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
patterns = ["*@github.com:*", "*//github.com/*"]

[[identities]]
id = "work"
name = "Work Name"
email = "work@example.com"
patterns = ["*//work.example/*"]
"#;
fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", repo.join("absent-global"))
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
fn fixture() -> (tempfile::TempDir, std::path::PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init"]);
    fs::write(temp.path().join(".git-clone-init.toml"), PROFILES).unwrap();
    (temp, repo)
}
fn command(home: &Path, repo: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_stool"));
    cmd.env("HOME", home)
        .env("USERPROFILE", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", repo.join("absent-global"))
        .args(["repo", "--path"])
        .arg(repo)
        .arg("config");
    cmd
}
fn config(repo: &Path) -> Vec<u8> {
    fs::read(repo.join(".git/config")).unwrap()
}
fn success(output: std::process::Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn no_remote_supports_listing_explicit_selection_preview_and_repeat() {
    let (home, repo) = fixture();
    git(&repo, &["config", "commit.gpgsign", "false"]);
    git(&repo, &["config", "gpg.format", "ssh"]);
    let before = config(&repo);
    let text = success(command(home.path(), &repo).arg("--list").output().unwrap());
    assert!(text.contains("personal") && text.contains("work"));
    assert!(!text.contains("recommended"));
    assert!(!command(home.path(), &repo)
        .output()
        .unwrap()
        .status
        .success());
    success(
        command(home.path(), &repo)
            .args(["--identity", "personal", "--dry-run"])
            .output()
            .unwrap(),
    );
    assert_eq!(before, config(&repo));
    success(
        command(home.path(), &repo)
            .args(["--identity", "personal"])
            .output()
            .unwrap(),
    );
    assert_eq!(git(&repo, &["config", "user.name"]), "Personal Name");
    assert_eq!(
        git(&repo, &["config", "user.email"]),
        "personal@example.com"
    );
    assert_eq!(git(&repo, &["config", "user.signingkey"]), "A".repeat(40));
    assert_eq!(git(&repo, &["config", "commit.gpgsign"]), "false");
    assert_eq!(git(&repo, &["config", "gpg.format"]), "ssh");
    let before = config(&repo);
    assert!(success(
        command(home.path(), &repo)
            .args(["--identity", "personal"])
            .output()
            .unwrap()
    )
    .contains("already matches"));
    assert_eq!(before, config(&repo));
}

#[test]
fn remote_recommends_but_does_not_choose_and_other_identity_preserves_key() {
    let (home, repo) = fixture();
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "git@github.com:owner/project.git",
        ],
    );
    git(
        &repo,
        &[
            "remote",
            "add",
            "work",
            "https://work.example/team/project.git",
        ],
    );
    let before = config(&repo);
    let text = success(command(home.path(), &repo).arg("--list").output().unwrap());
    assert!(text
        .lines()
        .any(|line| line.contains("personal") && line.contains("recommended")));
    assert!(!command(home.path(), &repo)
        .output()
        .unwrap()
        .status
        .success());
    assert_eq!(before, config(&repo));
    let text = success(
        command(home.path(), &repo)
            .args(["--list", "--remote", "work"])
            .output()
            .unwrap(),
    );
    assert!(text
        .lines()
        .any(|line| line.contains("work") && line.contains("recommended")));
    git(&repo, &["config", "user.signingkey", "existing-key"]);
    success(
        command(home.path(), &repo)
            .args(["--identity", "work"])
            .output()
            .unwrap(),
    );
    assert_eq!(git(&repo, &["config", "user.name"]), "Work Name");
    assert_eq!(git(&repo, &["config", "user.signingkey"]), "existing-key");
}

#[test]
fn unmatched_and_ambiguous_remotes_do_not_block_selection() {
    let (home, repo) = fixture();
    git(
        &repo,
        &["remote", "add", "one", "https://unknown.example/a/b.git"],
    );
    assert!(
        !success(command(home.path(), &repo).arg("--list").output().unwrap())
            .contains("recommended")
    );
    git(
        &repo,
        &["remote", "add", "two", "https://github.com/a/b.git"],
    );
    assert!(
        !success(command(home.path(), &repo).arg("--list").output().unwrap())
            .contains("recommended")
    );
    success(
        command(home.path(), &repo)
            .args(["--identity", "work"])
            .output()
            .unwrap(),
    );
    let before = config(&repo);
    assert!(!command(home.path(), &repo)
        .args(["--remote", "missing", "--identity", "work"])
        .output()
        .unwrap()
        .status
        .success());
    assert!(!command(home.path(), &repo)
        .args(["--identity", "missing"])
        .output()
        .unwrap()
        .status
        .success());
    assert_eq!(before, config(&repo));
}

#[test]
fn legacy_literal_case_is_enumerated_without_execution_or_overwrite() {
    let (home, repo) = fixture();
    fs::remove_file(home.path().join(".git-clone-init.toml")).unwrap();
    let legacy = "#!/bin/bash\ncase \"$url\" in\n *@github.com:*|*//github.com/*)\n name='Legacy Name'\n email='legacy@example.com'\n signingkey=''\n ;;\nesac\n";
    fs::write(home.path().join(".git-clone-init"), legacy).unwrap();
    assert!(
        success(command(home.path(), &repo).arg("--list").output().unwrap()).contains("profile-1")
    );
    success(
        command(home.path(), &repo)
            .args(["--identity", "profile-1"])
            .output()
            .unwrap(),
    );
    assert_eq!(git(&repo, &["config", "user.name"]), "Legacy Name");
    assert_eq!(
        fs::read_to_string(home.path().join(".git-clone-init")).unwrap(),
        legacy
    );
    assert!(!home.path().join(".git-clone-init.toml").exists());
    // Expressions and arbitrary Bash must fail without ever running a command.
    fs::write(
        home.path().join(".git-clone-init"),
        legacy.replace("name='Legacy Name'", "name=$(touch injected)"),
    )
    .unwrap();
    let before = config(&repo);
    assert!(!command(home.path(), &repo)
        .args(["--identity", "profile-1"])
        .output()
        .unwrap()
        .status
        .success());
    assert!(!home.path().join("injected").exists());
    assert_eq!(before, config(&repo));
    // Structured configuration wins over legacy scripts.
    fs::write(home.path().join(".git-clone-init.toml"), PROFILES).unwrap();
    success(
        command(home.path(), &repo)
            .args(["--identity", "personal"])
            .output()
            .unwrap(),
    );
}

#[test]
fn invalid_profiles_and_lock_conflicts_leave_configuration_intact() {
    let (home, repo) = fixture();
    let before = config(&repo);
    for text in [
        "not valid TOML",
        "identities = []",
        &PROFILES.replace("id = \"work\"", "id = \"personal\""),
        &PROFILES.replace("email = \"personal@example.com\"", "email = \"\""),
    ] {
        fs::write(home.path().join(".git-clone-init.toml"), text).unwrap();
        assert!(!command(home.path(), &repo)
            .args(["--identity", "personal"])
            .output()
            .unwrap()
            .status
            .success());
        assert_eq!(before, config(&repo));
    }
    fs::write(home.path().join(".git-clone-init.toml"), PROFILES).unwrap();
    fs::write(repo.join(".git/config.lock"), "other writer").unwrap();
    assert!(!command(home.path(), &repo)
        .args(["--identity", "personal"])
        .output()
        .unwrap()
        .status
        .success());
    assert_eq!(before, config(&repo));
    assert_eq!(
        fs::read_to_string(repo.join(".git/config.lock")).unwrap(),
        "other writer"
    );
}
