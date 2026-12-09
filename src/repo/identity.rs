use super::{checked, Repo};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs,
    io::{self, IsTerminal, Write},
    path::Path,
};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Profiles {
    identities: Vec<Identity>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    id: String,
    name: String,
    email: String,
    #[serde(default)]
    signingkey: String,
    #[serde(default)]
    patterns: Vec<String>,
}

fn load(home: &Path) -> Result<Vec<Identity>> {
    let path = home.join(".git-clone-init.toml");
    let profiles = match fs::read_to_string(&path) {
        Ok(text) => toml::from_str::<Profiles>(&text).context("Parse ~/.git-clone-init.toml")?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let text = fs::read_to_string(home.join(".git-clone-init"))
                .context("Create ~/.git-clone-init.toml with [[identities]] entries (id, name, email, optional signingkey and patterns)")?;
            let profiles = legacy(&text).context("Legacy rules must be simple case branches with literal assignments; migrate complex Bash to ~/.git-clone-init.toml")?;
            println!("Using read-only legacy identities (profile-1, profile-2, ...). Prefer ~/.git-clone-init.toml; Bash is never executed.");
            profiles
        }
        Err(e) => return Err(e).context("Read ~/.git-clone-init.toml"),
    };
    if profiles.identities.is_empty() {
        bail!("No identities configured");
    }
    let mut ids = BTreeSet::new();
    for profile in &profiles.identities {
        if profile.id.trim().is_empty() || !ids.insert(&profile.id) {
            bail!("Identity IDs must be non-empty and unique");
        }
        if profile.name.trim().is_empty() || profile.email.trim().is_empty() {
            bail!("Identity {} requires non-empty name and email", profile.id);
        }
        if [
            &profile.id,
            &profile.name,
            &profile.email,
            &profile.signingkey,
        ]
        .iter()
        .any(|v| v.chars().any(char::is_control))
        {
            bail!("Identity values must not contain control characters");
        }
        for pattern in &profile.patterns {
            globset::Glob::new(pattern).context("Invalid remote recommendation pattern")?;
        }
    }
    Ok(profiles.identities)
}

// Deliberately narrow compatibility reader. Reject unsupported shell constructs
// instead of evaluating code or treating expressions as literal identity values.
fn legacy(text: &str) -> Result<Profiles> {
    let mut identities = Vec::new();
    let mut current: Option<Identity> = None;
    let mut started = false;
    let mut ended = false;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line == "case \"$url\" in" && !started {
            started = true;
            continue;
        }
        if !started || ended {
            bail!("Unsupported Bash statement");
        }
        if line == "esac" && current.is_none() {
            ended = true;
            continue;
        }
        if line == ";;" {
            identities.push(
                current
                    .take()
                    .context("Branch terminator without a branch")?,
            );
            continue;
        }
        if current.is_none() {
            let patterns = line.strip_suffix(')').context("Expected a case pattern")?;
            if patterns.contains(['$', '`', '(', ';', '\\', '\'', '"']) {
                bail!("Unsupported case pattern");
            }
            current = Some(Identity {
                id: format!("profile-{}", identities.len() + 1),
                name: String::new(),
                email: String::new(),
                signingkey: String::new(),
                patterns: patterns.split('|').map(|p| p.trim().to_owned()).collect(),
            });
            continue;
        }
        let (key, raw) = line
            .split_once('=')
            .context("Expected a literal identity assignment")?;
        let value = literal(raw.trim())?;
        let profile = current.as_mut().context("Missing branch")?;
        match key.trim() {
            "name" => profile.name = value,
            "email" => profile.email = value,
            "signingkey" => profile.signingkey = value,
            _ => bail!("Unsupported Bash assignment"),
        }
    }
    if !ended || current.is_some() {
        bail!("Incomplete case statement");
    }
    Ok(Profiles { identities })
}
fn literal(raw: &str) -> Result<String> {
    if let Some(inner) = raw.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
        if inner.contains('\'') {
            bail!("Unsupported quoting");
        }
        return Ok(inner.to_owned());
    }
    if raw.contains(['$', '`', ';', '&', '|', '<', '>', '(', ')', '\\']) {
        bail!("Identity values must be literal");
    }
    let words = shell_words::split(raw)?;
    if words.len() != 1 {
        bail!("Expected a single literal value");
    }
    Ok(words[0].clone())
}

fn remote_url(repo: &Repo, selected: Option<&str>) -> Result<Option<String>> {
    let names = repo.output(&["remote"])?;
    let names: Vec<_> = names.lines().collect();
    let name = match selected {
        Some(name) if names.contains(&name) => Some(name),
        Some(_) => bail!("The selected remote does not exist"),
        None if names.len() == 1 => Some(names[0]),
        None if names.contains(&"origin") => Some("origin"),
        None => None,
    };
    if let Some(name) = name {
        match repo.output(&["remote", "get-url", "--", name]) {
            Ok(url) if !url.is_empty() => return Ok(Some(url)),
            _ => println!("Remote URL unavailable; no recommendation."),
        }
    }
    Ok(None)
}

pub(super) fn apply(
    repo: &Repo,
    remote: Option<&str>,
    selected: Option<&str>,
    list: bool,
    dry_run: bool,
) -> Result<()> {
    let profiles = load(&crate::common::config::home()?)?;
    let url = remote_url(repo, remote)?;
    for (i, profile) in profiles.iter().enumerate() {
        let recommended = profile.patterns.iter().any(|pattern| {
            url.as_deref().is_some_and(|url| {
                globset::Glob::new(pattern)
                    .expect("validated glob")
                    .compile_matcher()
                    .is_match(url)
            })
        });
        println!(
            "{}: {} — {} <{}> | signingkey: {}{}",
            i + 1,
            profile.id,
            profile.name,
            profile.email,
            if profile.signingkey.trim().is_empty() {
                "<preserve existing>"
            } else {
                &profile.signingkey
            },
            if recommended { " [recommended]" } else { "" }
        );
    }
    if list {
        return Ok(());
    }
    let profile = if let Some(id) = selected {
        profiles
            .iter()
            .find(|p| p.id == id)
            .context("Unknown identity ID; use --list to see available identities")?
    } else {
        if !io::stdin().is_terminal() {
            bail!("Non-interactive input requires --identity <ID>; remote recommendations are not applied automatically");
        }
        eprint!("Select identity [1-{}] (no default): ", profiles.len());
        io::stderr().flush()?;
        let mut reply = String::new();
        io::stdin().read_line(&mut reply)?;
        let index = reply
            .trim()
            .parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .context("Invalid identity selection; configuration was not changed")?;
        profiles
            .get(index)
            .context("Invalid identity selection; configuration was not changed")?
    };
    let mut values = vec![
        ("user.name", profile.name.as_str()),
        ("user.email", profile.email.as_str()),
    ];
    if profile.signingkey.trim().is_empty() {
        println!("No signingkey selected; preserving the existing signing key.");
    } else {
        values.push(("user.signingkey", profile.signingkey.as_str()));
    }
    let path = repo.scope()?;
    let mut changes = Vec::new();
    for (key, value) in values {
        let output = repo
            .git()
            .args(["config", "--local", "--get", key])
            .output()?;
        let old = if output.status.code() == Some(1) {
            None
        } else {
            let mut text = String::from_utf8(checked(output)?)?;
            if text.ends_with('\n') {
                text.pop();
            }
            Some(text)
        };
        if old.as_deref() != Some(value) {
            println!(
                "{key} (local): {:?} -> {value:?}",
                old.as_deref().unwrap_or("<unset>")
            );
            changes.push((key, Some(value)));
        }
    }
    if changes.is_empty() {
        println!("Repository identity already matches; no configuration changed.");
    } else if dry_run {
        println!("Preview only: Git configuration was not changed.");
    } else {
        repo.update_config(&path, &changes)?;
        println!("Updated repository identity: {}", profile.id);
    }
    Ok(())
}
