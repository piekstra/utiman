//! Which profile of a provider's CLI utiman acts for.
//!
//! A CLI whose manifest has `profile-flag` keeps a login per profile and wants it named
//! on every command that reads an account. utiman passes `<flag> <name>` before the
//! manifest's arguments once a profile is set for the provider
//! (`utiman profile set <id> <name>`), and runs the CLI as the manifest says until then.
//! The names are kept in `~/.config/utiman/profiles.toml`; they are not secret.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::manifest::{Manifest, Provider};

/// The file as it is kept.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    /// The file's format: a newer utiman's file is reported as newer, not as damaged.
    #[serde(default = "first_version")]
    version: u32,
    /// Provider id → the profile name its CLI is called with.
    #[serde(default)]
    profiles: BTreeMap<String, String>,
}

/// The format this utiman writes and reads.
const VERSION: u32 = 1;

fn first_version() -> u32 {
    VERSION
}

/// Why the file does not read.
#[derive(Debug)]
enum Unread {
    /// Written by a newer utiman: left as it is.
    Newer(u32),
    /// Not readable at all (permissions, a directory in its place): left as it is.
    Unopened(std::io::Error),
    /// Content that does not parse: damaged, or written by hand wrongly.
    Bad(anyhow::Error),
}

impl Unread {
    /// What is said of `path`, with the way out each case has.
    fn said(&self, path: &Path) -> String {
        let shown = path.display();
        match self {
            Unread::Newer(v) => format!(
                "{shown} is of format version {v}, from a newer utiman than this one (version \
                 {VERSION}), so utiman runs no CLI with profiles: update utiman"
            ),
            Unread::Unopened(e) => format!(
                "{shown} cannot be read ({e}), so utiman runs no CLI with profiles: make it a file \
                 utiman may read"
            ),
            Unread::Bad(e) => format!(
                "{shown} does not read ({e:#}), so utiman runs no CLI with profiles: fix the \
                 file, or `utiman profile set|unset` keeps it as {} and writes it anew",
                backup_name(path).display()
            ),
        }
    }
}

/// The profiles set, or why the file does not read. An unreadable file stops only the
/// CLIs with profiles: utiman does not run one for whichever login it would pick.
#[derive(Debug)]
pub struct Profiles {
    set: std::result::Result<BTreeMap<String, String>, String>,
}

/// `~/.config/utiman/profiles.toml`, beside the user manifests.
pub fn path() -> PathBuf {
    crate::manifest::user_providers_dir()
        .parent()
        .map(|p| p.join("profiles.toml"))
        .unwrap_or_else(|| PathBuf::from("profiles.toml"))
}

/// Held around every read and every change of the file, so a change is never lost and a
/// read never sees half of one.
fn lock(path: &Path, exclusive: bool) -> Result<Option<File>> {
    let lock_path = path.with_extension("toml.lock");
    let file = match File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
    {
        Ok(file) => file,
        // Nothing to read yet, and no folder to lock in.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !exclusive => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("cannot open {}", lock_path.display())),
    };
    if exclusive {
        file.lock()
    } else {
        file.lock_shared()
    }
    .with_context(|| format!("cannot lock {}", lock_path.display()))?;
    Ok(Some(file))
}

/// The names in the file; none when there is no file.
fn read(path: &Path) -> std::result::Result<BTreeMap<String, String>, Unread> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(Unread::Unopened(e)),
    };
    // The version first, so a newer format is not taken for a damaged one.
    let version = toml::from_str::<toml::Table>(&text)
        .ok()
        .and_then(|t| t.get("version").and_then(toml::Value::as_integer));
    if let Some(v) = version.filter(|v| *v > i64::from(VERSION)) {
        return Err(Unread::Newer(u32::try_from(v).unwrap_or(u32::MAX)));
    }
    let file: Stored = toml::from_str(&text)
        .map_err(|e| Unread::Bad(anyhow::Error::new(e).context("it is not valid")))?;
    for name in file.profiles.values() {
        check_name(name).map_err(Unread::Bad)?;
    }
    Ok(file.profiles)
}

/// A name beside `path` that is not taken: `profiles.toml.bak`, then `.bak.1`, ...
fn backup_name(path: &Path) -> PathBuf {
    let first = path.with_extension("toml.bak");
    if !first.exists() {
        return first;
    }
    (1..)
        .map(|n| path.with_extension(format!("toml.bak.{n}")))
        .find(|p| !p.exists())
        .expect("a free name")
}

/// The names set so far. Never fails: a file that does not read is an error for the
/// CLIs with profiles alone, which names the file and the way out.
pub fn load() -> Profiles {
    let path = path();
    let set = match lock(&path, false) {
        Ok(_held) => read(&path).map_err(|e| e.said(&path)),
        Err(e) => Err(format!(
            "{} cannot be locked ({e:#}), so utiman runs no CLI with profiles",
            path.display()
        )),
    };
    Profiles { set }
}

/// Change the file under the lock. It is written whole to a file beside it, synced, and
/// renamed over it, so it is always the old content or the new one. A file that does
/// not read is written anew after saying so.
fn change(f: impl FnOnce(&mut BTreeMap<String, String>) -> bool) -> Result<bool> {
    let path = path();
    let dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let _held = lock(&path, true)?;
    let (mut profiles, fresh) = match read(&path) {
        Ok(profiles) => (profiles, false),
        Err(e @ (Unread::Newer(_) | Unread::Unopened(_))) => {
            bail!("{}; it is left as it is", e.said(&path))
        }
        Err(e @ Unread::Bad(_)) => {
            // Kept under a name never written over, for whoever wants what was in it.
            let kept = backup_name(&path);
            fs::rename(&path, &kept)
                .with_context(|| format!("cannot keep {} as {}", path.display(), kept.display()))?;
            let Unread::Bad(why) = e else {
                unreachable!("matched above")
            };
            eprintln!(
                "utiman: {} does not read ({why:#}); it is kept as {}, and written anew",
                path.display(),
                kept.display()
            );
            (BTreeMap::new(), true)
        }
    };
    let changed = f(&mut profiles);
    if !changed && !fresh {
        return Ok(false);
    }
    let text = toml::to_string(&Stored {
        version: VERSION,
        profiles,
    })?;
    let tmp = path.with_extension(format!("toml.{}.tmp", std::process::id()));
    let written = (|| -> std::io::Result<()> {
        let mut file = File::create(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&tmp, &path)?;
        // The rename itself, on disk.
        File::open(dir)?.sync_all()
    })();
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written.with_context(|| format!("cannot write {}", path.display()))?;
    Ok(changed)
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

/// Why an entry of the file is not used.
#[derive(Debug, PartialEq, Eq)]
pub enum Stale {
    /// No provider has this id.
    Unknown,
    /// The provider's CLI has no profiles (no `profile-flag`).
    NoProfiles,
}

impl Stale {
    pub fn said(&self) -> &'static str {
        match self {
            Stale::Unknown => "no provider has this id",
            Stale::NoProfiles => {
                "its manifest has no `profile-flag`, so the CLI is called with none"
            }
        }
    }
}

impl Profiles {
    #[cfg(test)]
    pub fn of_names(names: &[(&str, &str)]) -> Profiles {
        Profiles {
            set: Ok(names
                .iter()
                .map(|(id, name)| (id.to_string(), name.to_string()))
                .collect()),
        }
    }

    #[cfg(test)]
    pub fn unreadable(why: &str) -> Profiles {
        Profiles {
            set: Err(why.to_string()),
        }
    }

    /// Why the file does not read, when it does not.
    pub fn error(&self) -> Option<&str> {
        self.set.as_ref().err().map(String::as_str)
    }

    /// The profile `m`'s CLI is called with: none until one is set, or when the CLI has
    /// no profiles. An unreadable file is an error for a CLI with profiles alone.
    pub fn of<'a>(
        &'a self,
        m: &'a Manifest,
    ) -> std::result::Result<Option<(&'a str, &'a str)>, String> {
        let Some(flag) = m.profile_flag.as_deref() else {
            return Ok(None);
        };
        let set = self.set.as_ref().map_err(Clone::clone)?;
        Ok(set.get(&m.id).map(|name| (flag, name.as_str())))
    }

    /// `args` for `m`'s CLI: the profile first, when one is set.
    pub fn args(&self, m: &Manifest, args: &[String]) -> std::result::Result<Vec<String>, String> {
        let mut out = Vec::with_capacity(args.len() + 2);
        if let Some((flag, name)) = self.of(m)? {
            out.push(flag.to_string());
            out.push(name.to_string());
        }
        out.extend_from_slice(args);
        Ok(out)
    }

    /// A command line for the user's terminal, with the profile after the binary's name.
    /// With the file unreadable, the command as the manifest has it; the card says why.
    pub fn command(&self, m: &Manifest, command: &str) -> String {
        let Ok(Some((flag, name))) = self.of(m) else {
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

    /// The entries no provider uses, and why.
    pub fn stale(&self, providers: &[Provider]) -> Vec<(String, String, Stale)> {
        let Ok(set) = &self.set else {
            return Vec::new();
        };
        set.iter()
            .filter_map(|(id, name)| {
                let why = match providers.iter().find(|p| &p.manifest.id == id) {
                    None => Stale::Unknown,
                    Some(p) if p.manifest.profile_flag.is_none() => Stale::NoProfiles,
                    Some(_) => return None,
                };
                Some((id.clone(), name.clone(), why))
            })
            .collect()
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
    change(|set| {
        set.insert(m.id.clone(), name.to_string());
        true
    })?;
    Ok(())
}

/// `utiman profile unset`: the CLI is called as its manifest says again. Whether a name
/// was set.
pub fn unset(id: &str) -> Result<bool> {
    change(|set| set.remove(id).is_some())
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
        Profiles::of_names(&[(id, name)])
    }

    #[test]
    fn a_cli_is_called_as_before_until_a_profile_is_set() {
        let args = vec!["accounts".to_string(), "balance".to_string()];
        let m = manifest(Some("--profile"));
        assert_eq!(Profiles::of_names(&[]).args(&m, &args).unwrap(), args);
        assert_eq!(with("other", "home").args(&m, &args).unwrap(), args);
        assert_eq!(
            with("acme", "home").args(&m, &args).unwrap(),
            ["--profile", "home", "accounts", "balance"]
        );
        // A CLI without profiles never gets the flag.
        assert_eq!(
            with("acme", "home").args(&manifest(None), &args).unwrap(),
            args
        );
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
    fn an_unreadable_file_stops_only_the_clis_with_profiles() {
        let broken = Profiles::unreadable("profiles.toml does not read");
        let args = vec!["balance".to_string()];
        let err = broken
            .args(&manifest(Some("--profile")), &args)
            .unwrap_err();
        assert!(err.contains("does not read"), "{err}");
        assert_eq!(broken.args(&manifest(None), &args).unwrap(), args);
        // The command shown is the manifest's; the card says why.
        let m = broken.shown(manifest(Some("--profile")));
        assert_eq!(
            m.auth.unwrap().login_command.as_deref(),
            Some("acme auth login")
        );
    }

    #[test]
    fn entries_no_provider_uses_are_stale() {
        let provider = |flag: Option<&str>| Provider {
            manifest: manifest(flag),
            source: crate::manifest::Source::Builtin,
            path: None,
        };
        let p = Profiles::of_names(&[("acme", "home"), ("gone", "work")]);
        let stale = p.stale(&[provider(Some("--profile"))]);
        assert_eq!(stale, [("gone".into(), "work".into(), Stale::Unknown)]);
        let stale = p.stale(&[provider(None)]);
        assert_eq!(stale.len(), 2);
        assert_eq!(stale[0].2, Stale::NoProfiles);
    }

    #[test]
    fn a_backup_never_overwrites_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profiles.toml");
        assert_eq!(backup_name(&path), dir.path().join("profiles.toml.bak"));
        std::fs::write(dir.path().join("profiles.toml.bak"), "").unwrap();
        assert_eq!(backup_name(&path), dir.path().join("profiles.toml.bak.1"));
        std::fs::write(dir.path().join("profiles.toml.bak.1"), "").unwrap();
        assert_eq!(backup_name(&path), dir.path().join("profiles.toml.bak.2"));
    }

    #[test]
    fn a_file_with_a_bad_name_or_key_does_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("profiles.toml");
        std::fs::write(&path, "[profiles]\nfpl = \"$(x)\"\n").unwrap();
        assert!(read(&path).is_err());
        std::fs::write(&path, "other = 1\n").unwrap();
        assert!(read(&path).is_err());
        std::fs::write(&path, "").unwrap();
        assert!(read(&path).unwrap().is_empty());
        // A newer format is reported as newer, not as damaged.
        std::fs::write(&path, "version = 2\n[profiles]\nfpl = \"home\"\nnew = 1\n").unwrap();
        assert!(matches!(read(&path), Err(Unread::Newer(2))));
        std::fs::write(&path, "version = 1\n[profiles]\nfpl = \"home\"\n").unwrap();
        assert_eq!(read(&path).unwrap()["fpl"], "home");
        assert!(read(&dir.path().join("none.toml")).unwrap().is_empty());
    }
}
