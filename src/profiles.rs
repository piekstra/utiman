//! Which profile of a provider's CLI utiman acts for.
//!
//! A CLI whose manifest has `profile-flag` keeps a login per profile and wants it named
//! on every command that reads an account. utiman passes `<flag> <name>` before the
//! manifest's arguments once a profile is set for the provider
//! (`utiman profile set <id> <name>`), and runs the CLI as the manifest says until then.
//! The names are kept in `~/.config/utiman/profiles.toml`; they are not secret.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::manifest::Manifest;

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profiles {
    /// Provider id → the profile name its CLI is called with.
    #[serde(default)]
    pub profiles: BTreeMap<String, String>,
}

/// `~/.config/utiman/profiles.toml`, beside the user manifests.
pub fn path() -> PathBuf {
    crate::manifest::user_providers_dir()
        .parent()
        .map(|p| p.join("profiles.toml"))
        .unwrap_or_else(|| PathBuf::from("profiles.toml"))
}

/// The names set so far. A file that does not read is an error: a provider's CLI is
/// not run without the profile it was given.
pub fn load() -> Result<Profiles> {
    let path = path();
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Profiles::default()),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    let profiles: Profiles =
        toml::from_str(&text).with_context(|| format!("{} is not valid", path.display()))?;
    for name in profiles.profiles.values() {
        check_name(name).with_context(|| format!("in {}", path.display()))?;
    }
    Ok(profiles)
}

fn save(profiles: &Profiles) -> Result<()> {
    let path = path();
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(&path, toml::to_string(profiles)?)
        .with_context(|| format!("cannot write {}", path.display()))
}

/// The family's profile names (cli-common's `ProfileName`): 1 to 64 lowercase letters,
/// digits, `-` or `_`, starting with a letter or a digit. So a name is never read as a
/// flag, and is safe in the command shown for a terminal.
pub fn check_name(name: &str) -> Result<()> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        && name
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    if !ok {
        bail!(
            "{name:?} is not a profile name: use 1 to 64 lowercase letters, digits, `-` or `_`, \
             starting with a letter or a digit"
        );
    }
    Ok(())
}

impl Profiles {
    /// The profile `m`'s CLI is called with: none until one is set, or when the CLI has
    /// no profiles.
    pub fn of<'a>(&'a self, m: &'a Manifest) -> Option<(&'a str, &'a str)> {
        let flag = m.profile_flag.as_deref()?;
        let name = self.profiles.get(&m.id)?;
        Some((flag, name))
    }

    /// `args` for `m`'s CLI: the profile first, when one is set.
    pub fn args(&self, m: &Manifest, args: &[String]) -> Vec<String> {
        let mut out = Vec::with_capacity(args.len() + 2);
        if let Some((flag, name)) = self.of(m) {
            out.push(flag.to_string());
            out.push(name.to_string());
        }
        out.extend_from_slice(args);
        out
    }

    /// A command line for the user's terminal, with the profile after the binary's name.
    pub fn command(&self, m: &Manifest, command: &str) -> String {
        let Some((flag, name)) = self.of(m) else {
            return command.to_string();
        };
        match command.strip_prefix(&m.binary) {
            Some(rest) if rest.is_empty() || rest.starts_with(' ') => {
                format!("{} {flag} {name}{rest}", m.binary)
            }
            _ => format!("{command} {flag} {name}"),
        }
    }

    /// `m` as the dashboard shows it: its terminal commands with the profile.
    pub fn shown(&self, mut m: Manifest) -> Manifest {
        let login = m.auth.as_ref().and_then(|a| a.login_command.as_deref());
        let login = login.map(|cmd| self.command(&m, cmd));
        let setup = m.setup_command.as_deref().map(|cmd| self.command(&m, cmd));
        if let Some(auth) = m.auth.as_mut() {
            auth.login_command = login;
        }
        m.setup_command = setup;
        m
    }
}

/// `utiman profile set`: refused for a provider whose CLI has no profiles.
pub fn set(m: &Manifest, name: &str) -> Result<()> {
    if m.profile_flag.is_none() {
        bail!(
            "{} has no profiles: its manifest has no `profile-flag`",
            m.id
        );
    }
    check_name(name)?;
    let mut profiles = load()?;
    profiles.profiles.insert(m.id.clone(), name.to_string());
    save(&profiles)
}

/// `utiman profile unset`: the CLI is called as its manifest says again.
pub fn unset(id: &str) -> Result<bool> {
    let mut profiles = load()?;
    let had = profiles.profiles.remove(id).is_some();
    if had {
        save(&profiles)?;
    }
    Ok(had)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(flag: Option<&str>) -> Manifest {
        let mut m = crate::manifest::parse_manifest(
            "id = \"acme\"\nname = \"Acme\"\nbinary = \"acme\"\nrepo = \"https://example.com\"\n\
             setup-command = \"acme config set account <n>\"\n\
             [auth]\nrequired = true\nlogin-command = \"acme auth login\"\n",
        )
        .unwrap();
        m.profile_flag = flag.map(str::to_string);
        m
    }

    fn with(id: &str, name: &str) -> Profiles {
        Profiles {
            profiles: BTreeMap::from([(id.to_string(), name.to_string())]),
        }
    }

    #[test]
    fn a_cli_is_called_as_before_until_a_profile_is_set() {
        let args = vec!["accounts".to_string(), "balance".to_string()];
        let m = manifest(Some("--profile"));
        assert_eq!(Profiles::default().args(&m, &args), args);
        assert_eq!(with("other", "home").args(&m, &args), args);
        assert_eq!(
            with("acme", "home").args(&m, &args),
            ["--profile", "home", "accounts", "balance"]
        );
        // A CLI without profiles never gets the flag.
        assert_eq!(with("acme", "home").args(&manifest(None), &args), args);
    }

    #[test]
    fn the_terminal_commands_name_the_profile() {
        let m = with("acme", "home").shown(manifest(Some("--profile")));
        let auth = m.auth.unwrap();
        assert_eq!(
            auth.login_command.as_deref(),
            Some("acme --profile home auth login")
        );
        assert_eq!(
            m.setup_command.as_deref(),
            Some("acme --profile home config set account <n>")
        );
        let p = with("acme", "home");
        let m = manifest(Some("--profile"));
        assert_eq!(p.command(&m, "acmex login"), "acmex login --profile home");
        assert_eq!(p.command(&m, "acme"), "acme --profile home");
    }

    #[test]
    fn only_family_profile_names_are_taken() {
        for good in ["home", "work-2", "a_b", "9"] {
            check_name(good).unwrap();
        }
        for bad in ["", "-x", "Home", "a b", "a;b", "_a", &"a".repeat(65)] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_file_with_a_bad_name_is_refused() {
        let p: Profiles = toml::from_str("[profiles]\nfpl = \"$(x)\"\n").unwrap();
        assert!(check_name(&p.profiles["fpl"]).is_err());
        assert!(toml::from_str::<Profiles>("other = 1\n").is_err());
    }
}
