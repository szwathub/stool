mod identity;

use crate::cli::repo::{Commands, RepoCommand, Signingkey};
use anyhow::{bail, Context, Result};
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

fn checked(output: Output) -> Result<Vec<u8>> {
    if !output.status.success() {
        bail!(
            "Command failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output.stdout)
}

struct Repo {
    path: PathBuf,
}
impl Repo {
    fn git(&self) -> Command {
        let mut cmd = Command::new("git");
        cmd.arg("-C").arg(&self.path);
        cmd
    }
    fn output(&self, args: &[&str]) -> Result<String> {
        let bytes = checked(self.git().args(args).output().context("Run Git")?)?;
        Ok(String::from_utf8(bytes)?.trim().to_owned())
    }
    fn config(&self, key: &str) -> Result<Option<String>> {
        let output = self.git().args(["config", "--get", key]).output()?;
        if output.status.code() == Some(1) {
            return Ok(None);
        }
        Ok(Some(String::from_utf8(checked(output)?)?.trim().to_owned()))
    }
    fn format(&self) -> Result<()> {
        let format = self
            .config("gpg.format")?
            .unwrap_or_else(|| "openpgp".into());
        if format != "openpgp" {
            bail!("Effective gpg.format={format} is incompatible with OpenPGP keys; configuration was not changed");
        }
        Ok(())
    }
    fn gpg(&self) -> Result<Command> {
        // Git treats these names as aliases; the last occurrence wins across scopes.
        let output = self
            .git()
            .args([
                "config",
                "--null",
                "--get-regexp",
                r"^gpg\.(program|openpgp\.program)$",
            ])
            .output()?;
        let program = if output.status.code() == Some(1) {
            "gpg".to_owned()
        } else {
            let text = String::from_utf8(checked(output)?)?;
            text.split('\0')
                .filter_map(|record| record.split_once('\n').map(|(_, value)| value))
                .next_back()
                .context("Read GPG program configuration")?
                .to_owned()
        };
        let mut cmd = Command::new(program);
        cmd.current_dir(&self.path);
        Ok(cmd)
    }
    fn scope(&self) -> Result<PathBuf> {
        let path = self.output(&[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "config",
        ])?;
        println!("Repository configuration: {path} (shared by linked worktrees)");
        Ok(PathBuf::from(path))
    }
    fn status(&self) -> Result<()> {
        self.scope()?;
        for key in ["user.signingkey", "gpg.format", "commit.gpgsign"] {
            let out = self
                .git()
                .args(["config", "--show-origin", "--show-scope", "--get", key])
                .output()?;
            if out.status.code() == Some(1) {
                println!(
                    "{key}: unset{}",
                    if key == "gpg.format" {
                        " (default: openpgp)"
                    } else {
                        ""
                    }
                );
            } else {
                println!("{key}: {}", String::from_utf8(checked(out)?)?.trim());
            }
        }
        Ok(())
    }
    fn keys(&self) -> Result<Vec<Key>> {
        let bytes = checked(
            self.gpg()?
                .args([
                    "--batch",
                    "--with-colons",
                    "--with-fingerprint",
                    "--with-subkey-fingerprint",
                    "--list-secret-keys",
                ])
                .output()
                .context("List GPG signing keys")?,
        )?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        Ok(parse_keys(&String::from_utf8(bytes)?, now))
    }
    fn verify(&self, key: Option<&str>) -> Result<()> {
        self.format()?;
        let dir = tempfile::tempdir()?;
        let data = dir.path().join("probe");
        let signature = dir.path().join("probe.sig");
        fs::write(&data, b"stool repository signing key verification\n")?;
        let mut gpg = self.gpg()?;
        gpg.args(["--status-fd", "1", "--detach-sign", "--output"])
            .arg(&signature);
        if let Some(key) = key {
            gpg.arg("--local-user").arg(key);
        }
        let result = gpg
            .arg(&data)
            .output()
            .context("Sign temporary data (GPG may require pinentry or a hardware key)")?;
        checked(result)?;
        checked(
            self.gpg()?
                .arg("--verify")
                .arg(&signature)
                .arg(&data)
                .output()?,
        )?;
        println!("Local signing and verification succeeded (does not establish hosting-provider Verified status).");
        Ok(())
    }
    fn update(&self, path: &Path, key: Option<&str>) -> Result<()> {
        let changes = match key {
            Some(key) => vec![
                ("user.signingkey", Some(key)),
                ("commit.gpgsign", Some("true")),
            ],
            None => vec![("user.signingkey", None)],
        };
        self.update_config(path, &changes)
    }
    fn update_config(&self, path: &Path, changes: &[(&str, Option<&str>)]) -> Result<()> {
        // Use Git's conventional config lock and stage all settings before replacement.
        if fs::symlink_metadata(path)?.file_type().is_symlink() {
            bail!(
                "Repository config is a symlink; refusing to replace it: {}",
                path.display()
            );
        }
        let lock = path.with_file_name("config.lock");
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock)
            .context("Lock repository configuration; another Git process may be writing")?;
        struct Cleanup(Option<PathBuf>);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                if let Some(path) = &self.0 {
                    let _ = fs::remove_file(path);
                }
            }
        }
        let mut cleanup = Cleanup(Some(lock.clone()));
        let original = fs::read(path)?;
        file.write_all(&original)?;
        file.sync_all()?;
        drop(file);
        fs::set_permissions(&lock, fs::metadata(path)?.permissions())?;
        let edit = |args: &[&str]| -> Result<()> {
            let result = self
                .git()
                .arg("config")
                .arg("--file")
                .arg(&lock)
                .args(args)
                .output()?;
            checked(result)?;
            Ok(())
        };
        for (key, value) in changes {
            match value {
                Some(value) => edit(&["--replace-all", key, value])?,
                None => edit(&["--unset-all", key])?,
            }
        }
        fs::rename(&lock, path).context("Replace repository configuration")?;
        cleanup.0 = None;
        Ok(())
    }
}

#[derive(Debug)]
struct Key {
    fingerprint: String,
    uid: String,
    signers: Vec<String>,
}
fn valid_fingerprint(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}
fn parse_keys(text: &str, now: u64) -> Vec<Key> {
    let mut keys: Vec<Key> = Vec::new();
    let mut primary_valid = false;
    let mut pending: Option<(bool, bool)> = None;
    for line in text.lines() {
        let fields: Vec<_> = line.split(':').collect();
        let f = |n| fields.get(n).copied().unwrap_or("");
        match f(0) {
            "sec" | "ssb" => {
                let primary = f(0) == "sec";
                let valid = !matches!(f(1), "r" | "e" | "d" | "i")
                    && !f(11).contains('D')
                    && (f(6).is_empty()
                        || f(6) == "0"
                        || f(6).parse::<u64>().is_ok_and(|expiry| expiry > now));
                if primary {
                    primary_valid = valid;
                    keys.push(Key {
                        fingerprint: String::new(),
                        uid: String::new(),
                        signers: Vec::new(),
                    });
                }
                pending = Some((
                    primary,
                    primary_valid
                        && valid
                        && f(11).contains('s')
                        && !f(11).contains('D')
                        && f(14) != "#",
                ));
            }
            "fpr" => {
                if let (Some((primary, usable)), Some(key)) = (pending.take(), keys.last_mut()) {
                    if valid_fingerprint(f(9)) {
                        if primary {
                            key.fingerprint = f(9).to_owned();
                        }
                        if usable {
                            key.signers.push(f(9).to_owned());
                        }
                    }
                }
            }
            "uid" if !matches!(f(1), "r" | "e" | "i") => {
                if let Some(key) = keys.last_mut() {
                    if key.uid.is_empty() {
                        key.uid = f(9).to_owned();
                    }
                }
            }
            _ => {}
        }
    }
    keys.into_iter()
        .filter(|k| !k.fingerprint.is_empty() && !k.signers.is_empty())
        .collect()
}

pub fn run(args: &RepoCommand) -> Result<()> {
    let repo = Repo {
        path: fs::canonicalize(args.path.as_deref().unwrap_or(Path::new(".")))?,
    };
    repo.output(&["rev-parse", "--git-dir"])
        .context("Select a Git repository with --path")?;
    let command = match &args.command {
        Commands::Config {
            remote,
            identity,
            list,
            dry_run,
        } => {
            return identity::apply(
                &repo,
                remote.as_deref(),
                identity.as_deref(),
                *list,
                *dry_run,
            )
        }
        Commands::Signingkey { command } => command,
    };
    match command {
        None => repo.status(),
        Some(Signingkey::List) => {
            let keys = repo.keys()?;
            if keys.is_empty() {
                println!("No usable OpenPGP secret signing keys found.");
            }
            for key in keys {
                println!("{}  {}", key.fingerprint, key.uid);
            }
            Ok(())
        }
        Some(Signingkey::Set {
            fingerprint,
            dry_run,
        }) => {
            repo.format()?;
            if fingerprint.is_none() && !io::stdin().is_terminal() {
                bail!("Non-interactive input requires a full key fingerprint");
            }
            let keys = repo.keys()?;
            let selected = if let Some(value) = fingerprint {
                let value = value.to_ascii_uppercase();
                if !valid_fingerprint(&value) {
                    bail!("Use a full primary key or signing subkey fingerprint");
                }
                let key = keys
                    .iter()
                    .find(|k| k.fingerprint == value || k.signers.contains(&value))
                    .context("No usable secret signing key matches this fingerprint")?;
                // Primary keys allow GPG to select a signing subkey; explicit subkeys are pinned.
                if key.fingerprint == value {
                    value
                } else {
                    format!("{value}!")
                }
            } else {
                if keys.is_empty() {
                    bail!("No usable OpenPGP secret signing keys found");
                }
                for (i, key) in keys.iter().enumerate() {
                    println!("{}: {}  {}", i + 1, key.fingerprint, key.uid);
                }
                eprint!("Select signing key [1-{}]: ", keys.len());
                io::stderr().flush()?;
                let mut reply = String::new();
                io::stdin().read_line(&mut reply)?;
                let index = reply
                    .trim()
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| n.checked_sub(1))
                    .context("Invalid key selection")?;
                keys.get(index)
                    .context("Invalid key selection")?
                    .fingerprint
                    .clone()
            };
            let path = repo.scope()?;
            println!(
                "{} user.signingkey={selected}, commit.gpgsign=true",
                if *dry_run { "Would set" } else { "Setting" }
            );
            if !dry_run {
                repo.verify(Some(&selected))?;
                repo.update(&path, Some(&selected))?;
            }
            Ok(())
        }
        Some(Signingkey::Verify) => {
            repo.format()?;
            let key = match repo.config("user.signingkey")? {
                Some(key) => key,
                None => {
                    // Git uses the committer identity when no signing key is configured.
                    let ident = repo.output(&["var", "GIT_COMMITTER_IDENT"])?;
                    ident
                        .rsplitn(3, ' ')
                        .nth(2)
                        .context("Read Git committer identity")?
                        .to_owned()
                }
            };
            repo.verify(Some(&key))
        }
        Some(Signingkey::Reset { dry_run }) => {
            let path = repo.scope()?;
            let output = repo
                .git()
                .args(["config", "--local", "--get-all", "user.signingkey"])
                .output()?;
            if output.status.code() == Some(1) {
                println!("No local signing key override to reset.");
                return Ok(());
            }
            checked(output)?;
            println!(
                "{} local user.signingkey; automatic signing and signing format remain unchanged",
                if *dry_run { "Would remove" } else { "Removing" }
            );
            if !dry_run {
                repo.update(&path, None)?;
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(kind: &str, validity: &str, expires: &str, caps: &str, material: &str) -> String {
        let mut fields = [""; 16];
        fields[0] = kind;
        fields[1] = validity;
        fields[6] = expires;
        fields[11] = caps;
        fields[14] = material;
        fields.join(":")
    }

    #[test]
    fn filters_unusable_keys_and_keeps_hardware_signing_subkeys() {
        let a = "A".repeat(40);
        let b = "B".repeat(40);
        let listing = format!(
            "{}\nfpr:::::::::{a}:\nuid:::::::::Alice:\n{}\nfpr:::::::::{b}:\n",
            record("sec", "u", "", "cSC", "#"),
            record("ssb", "u", "200", "s", "token")
        );
        let keys = parse_keys(&listing, 100);
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].signers, vec![b]);
        assert!(parse_keys(&listing, 300).is_empty());
        assert!(parse_keys(&listing.replace("sec:u", "sec:r"), 100).is_empty());
        assert!(!valid_fingerprint("ABC123"));
    }

    fn repository() -> (tempfile::TempDir, Repo) {
        let dir = tempfile::tempdir().unwrap();
        let repo = Repo {
            path: dir.path().to_owned(),
        };
        repo.output(&["init"]).unwrap();
        (dir, repo)
    }

    #[test]
    fn updates_and_reset_preserve_unrelated_configuration() {
        let (_dir, repo) = repository();
        repo.output(&["config", "--local", "user.email", "alice@example.com"])
            .unwrap();
        repo.output(&["config", "--local", "gpg.format", "openpgp"])
            .unwrap();
        let path = repo.scope().unwrap();
        repo.update(&path, Some(&"A".repeat(40))).unwrap();
        assert_eq!(
            repo.config("commit.gpgsign").unwrap().as_deref(),
            Some("true")
        );
        repo.update(&path, None).unwrap();
        assert_eq!(
            repo.config("user.email").unwrap().as_deref(),
            Some("alice@example.com")
        );
        assert_eq!(
            repo.config("gpg.format").unwrap().as_deref(),
            Some("openpgp")
        );
        assert_eq!(
            repo.config("commit.gpgsign").unwrap().as_deref(),
            Some("true")
        );
        let output = repo
            .git()
            .args(["config", "--local", "--get", "user.signingkey"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
    }

    #[test]
    fn existing_git_lock_preserves_config() {
        let (_dir, repo) = repository();
        let path = repo.scope().unwrap();
        let before = fs::read(&path).unwrap();
        fs::write(path.with_file_name("config.lock"), "someone else's lock").unwrap();
        assert!(repo.update(&path, Some(&"A".repeat(40))).is_err());
        assert_eq!(before, fs::read(path).unwrap());
    }

    #[test]
    fn rejects_other_signing_formats_without_changes() {
        let (_dir, repo) = repository();
        repo.output(&["config", "--local", "gpg.format", "ssh"])
            .unwrap();
        assert!(repo.format().is_err());
        assert_eq!(repo.config("gpg.format").unwrap().as_deref(), Some("ssh"));
    }
    #[test]
    fn failed_second_edit_never_replaces_original_configuration() {
        let (_dir, repo) = repository();
        let path = repo.scope().unwrap();
        let before = fs::read(&path).unwrap();
        assert!(repo
            .update_config(
                &path,
                &[
                    ("user.name", Some("Staged identity")),
                    ("invalid-key", Some("rejected")),
                ]
            )
            .is_err());
        assert_eq!(before, fs::read(&path).unwrap());
        assert!(!path.with_file_name("config.lock").exists());
    }
}
