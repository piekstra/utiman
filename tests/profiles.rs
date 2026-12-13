//! utiman against a stand-in `fpl` on a PATH of the test's own, with HOME in a
//! temporary directory: which arguments the CLI is called with, with and without a
//! profile set.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

/// A home with a stand-in `fpl` that writes its arguments to `args.log` and prints a
/// balance and a due date.
fn home() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let fpl = bin.join("fpl");
    std::fs::write(
        &fpl,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\necho 'Balance: $12.00'\necho 'Due: 2099-01-31'\n",
            dir.path().join("args.log").display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fpl, std::fs::Permissions::from_mode(0o755)).unwrap();
    dir
}

fn utiman(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_utiman"))
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env(
            "PATH",
            format!("{}:/bin:/usr/bin", home.join("bin").display()),
        )
        .args(args)
        .output()
        .unwrap()
}

fn calls_of(home: &Path) -> Vec<String> {
    let log = std::fs::read_to_string(home.join("args.log")).unwrap_or_default();
    let calls = log.lines().map(str::to_string).collect();
    let _ = std::fs::remove_file(home.join("args.log"));
    calls
}

#[test]
fn a_cli_is_called_as_before_until_a_profile_is_set() {
    let home = home();
    let out = utiman(home.path(), &["check", "--json"]);
    assert!(out.status.code().is_some(), "{out:?}");
    let calls = calls_of(home.path());
    assert!(calls.contains(&"accounts balance".to_string()), "{calls:?}");

    let out = utiman(home.path(), &["profile", "set", "fpl", "home"]);
    assert!(out.status.success(), "{out:?}");
    utiman(home.path(), &["check", "--json"]);
    let calls = calls_of(home.path());
    assert_eq!(calls, ["--profile home accounts balance"]);
    let listed = String::from_utf8(utiman(home.path(), &["profile", "list"]).stdout).unwrap();
    assert!(listed.contains("fpl | home"), "{listed}");

    utiman(home.path(), &["profile", "unset", "fpl"]);
    utiman(home.path(), &["check", "--json"]);
    assert_eq!(calls_of(home.path()), ["accounts balance"]);
}

#[test]
fn a_bad_name_or_provider_is_refused_and_nothing_runs() {
    let home = home();
    for args in [
        &["profile", "set", "fpl", "--all"][..],
        &["profile", "set", "fpl", "Home"],
        &["profile", "set", "fpl", "a;b"],
        &["profile", "set", "nothing", "home"],
    ] {
        let out = utiman(home.path(), args);
        assert!(!out.status.success(), "{args:?}: {out:?}");
    }
    assert!(!home.path().join(".config/utiman/profiles.toml").exists());

    // A file that does not read stops the run rather than pick a login.
    let config = home.path().join(".config/utiman");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("profiles.toml"), "[profiles]\nfpl = \"$(x)\"\n").unwrap();
    let out = utiman(home.path(), &["check", "--json"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(calls_of(home.path()).is_empty());
}
