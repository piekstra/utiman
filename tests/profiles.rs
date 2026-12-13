//! utiman against stand-in CLIs on a PATH of the test's own, with HOME in a temporary
//! directory: which arguments each CLI is called with, with and without a profile set,
//! and what a `profiles.toml` that does not read stops.

#![cfg(unix)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::Duration;

use serde_json::Value;

/// A stand-in CLI that writes `<name> <args>` to `args.log` and prints a balance and a
/// due date far ahead.
fn stand_in(home: &Path, name: &str) {
    let path = home.join("bin").join(name);
    std::fs::write(
        &path,
        format!(
            "#!/bin/sh\necho \"{name} $*\" >> '{}'\necho 'Balance: 12.00'\necho 'Due: 2099-01-31'\n",
            home.join("args.log").display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A home with a stand-in `fpl`, whose manifest has `profile-flag`, and `acme`, a user
/// provider whose manifest has none.
fn home() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("bin")).unwrap();
    stand_in(dir.path(), "fpl");
    stand_in(dir.path(), "acme");
    let providers = dir.path().join(".config/utiman/providers");
    std::fs::create_dir_all(&providers).unwrap();
    std::fs::write(
        providers.join("acme.toml"),
        "id = \"acme\"\nname = \"Acme Water\"\nbinary = \"acme\"\nrepo = \"https://example.com\"\n\
         [auth]\nrequired = true\nlogin-command = \"acme auth login\"\n\
         [summary]\nargs = [\"balance\"]\nformat = \"text\"\nbalance-fields = [\"Balance\"]\n\
         due-date-fields = [\"Due\"]\n",
    )
    .unwrap();
    dir
}

fn command(home: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_utiman"));
    c.env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env(
            "PATH",
            format!("{}:/bin:/usr/bin", home.join("bin").display()),
        );
    c
}

fn utiman(home: &Path, args: &[&str]) -> Output {
    command(home).args(args).output().unwrap()
}

/// The calls made since the last look, sorted.
fn calls_of(home: &Path) -> Vec<String> {
    let log = std::fs::read_to_string(home.join("args.log")).unwrap_or_default();
    let mut calls: Vec<String> = log.lines().map(str::to_string).collect();
    calls.sort();
    let _ = std::fs::remove_file(home.join("args.log"));
    calls
}

fn check(home: &Path) -> Value {
    let out = utiman(home, &["check", "--json"]);
    assert_eq!(out.status.code(), Some(0), "nothing is due soon: {out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

fn break_file(home: &Path) {
    let config = home.join(".config/utiman");
    std::fs::write(config.join("profiles.toml"), "[profiles]\nfpl = \"$(x)\"\n").unwrap();
}

#[test]
fn a_cli_is_called_as_before_until_a_profile_is_set() {
    let home = home();
    check(home.path());
    assert_eq!(
        calls_of(home.path()),
        ["acme balance", "fpl accounts balance"]
    );

    let out = utiman(home.path(), &["profile", "set", "fpl", "home"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    check(home.path());
    assert_eq!(
        calls_of(home.path()),
        ["acme balance", "fpl --profile home accounts balance"]
    );
    let listed = String::from_utf8(utiman(home.path(), &["profile", "list"]).stdout).unwrap();
    assert!(listed.contains("fpl | home"), "{listed}");

    let out = utiman(home.path(), &["profile", "unset", "fpl"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    check(home.path());
    assert_eq!(
        calls_of(home.path()),
        ["acme balance", "fpl accounts balance"]
    );
}

#[test]
fn a_bad_name_or_provider_is_refused_and_nothing_is_written() {
    let home = home();
    for args in [
        &["profile", "set", "fpl", "--all"][..],
        &["profile", "set", "fpl", "Home"],
        &["profile", "set", "fpl", "a;b"],
        &["profile", "set", "nothing", "home"],
        // A CLI without profiles takes none.
        &["profile", "set", "acme", "home"],
    ] {
        let out = utiman(home.path(), args);
        assert!(!out.status.success(), "{args:?}: {out:?}");
    }
    assert!(!home.path().join(".config/utiman/profiles.toml").exists());
}

/// An unreadable file stops the CLIs with profiles alone: the others are read, the
/// error is reported for the stopped ones, and `set` writes the file anew.
#[test]
fn an_unreadable_file_stops_only_the_clis_with_profiles() {
    let home = home();
    break_file(home.path());
    let v = check(home.path());
    assert_eq!(calls_of(home.path()), ["acme balance"]);
    assert_eq!(v["due"][0]["name"], "Acme Water", "{v}");
    assert_eq!(v["errors"][0]["name"], "FPL Electric", "{v}");
    let reason = v["errors"][0]["reason"].as_str().unwrap();
    assert!(reason.contains("profiles.toml does not read"), "{reason}");
    assert!(reason.contains("utiman profile set|unset"), "{reason}");
    assert!(reason.contains("profiles.toml.bak"), "{reason}");

    let out = utiman(home.path(), &["profile", "list"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");

    let out = utiman(home.path(), &["profile", "set", "fpl", "home"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("kept as"),
        "{out:?}"
    );
    let config = home.path().join(".config/utiman");
    let kept = std::fs::read_to_string(config.join("profiles.toml.bak")).unwrap();
    assert!(kept.contains("$(x)"), "{kept}");
    let written = std::fs::read_to_string(config.join("profiles.toml")).unwrap();
    assert!(written.starts_with("version = 1"), "{written}");
    // An `unset` of an id that is not there writes nothing.
    let before = std::fs::metadata(config.join("profiles.toml"))
        .unwrap()
        .modified()
        .unwrap();
    std::thread::sleep(Duration::from_millis(20));
    let out = utiman(home.path(), &["profile", "unset", "acme"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let after = std::fs::metadata(config.join("profiles.toml"))
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(before, after);
    check(home.path());
    assert_eq!(
        calls_of(home.path()),
        ["acme balance", "fpl --profile home accounts balance"]
    );
}

#[test]
fn a_stale_entry_is_listed_and_warned_about() {
    let home = home();
    let config = home.path().join(".config/utiman");
    std::fs::write(
        config.join("profiles.toml"),
        "[profiles]\nfpl = \"home\"\nacme = \"work\"\ngone = \"other\"\n",
    )
    .unwrap();
    let listed = String::from_utf8(utiman(home.path(), &["profile", "list"]).stdout).unwrap();
    assert!(listed.contains("acme | work (stale"), "{listed}");
    assert!(listed.contains("gone | other (stale"), "{listed}");
    let out = utiman(home.path(), &["check", "--json"]);
    let warned = String::from_utf8_lossy(&out.stderr);
    assert_eq!(warned.matches("warning").count(), 2, "{warned}");
}

/// The dashboard's server, on a free port, until dropped.
struct Server(Child, u16);

impl Server {
    fn start(home: &Path) -> Server {
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let child = command(home)
            .args(["--port", &port.to_string(), "--no-open"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        // Dropped, it is stopped and waited for, also when it does not start.
        let server = Server(child, port);
        for _ in 0..100 {
            if TcpStream::connect(("127.0.0.1", port)).is_ok() {
                return server;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the server did not start");
    }

    /// The status and the JSON of a request.
    fn call(&self, method: &str, path: &str) -> (u16, Value) {
        let mut s = TcpStream::connect(("127.0.0.1", self.1)).unwrap();
        write!(
            s,
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut raw = String::new();
        s.read_to_string(&mut raw).unwrap();
        let status = raw.split(' ').nth(1).unwrap().parse().unwrap();
        let body = raw.split_once("\r\n\r\n").map_or("", |(_, b)| b);
        (status, serde_json::from_str(body).unwrap_or(Value::Null))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn the_dashboard_passes_the_profile_and_shows_it() {
    let home = home();
    utiman(home.path(), &["profile", "set", "fpl", "home"]);
    let server = Server::start(home.path());
    let (status, v) = server.call("GET", "/api/providers");
    assert_eq!(status, 200);
    let fpl = v["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "fpl")
        .unwrap();
    assert_eq!(fpl["profile"], "home");
    assert_eq!(
        fpl["auth"]["login-command"],
        "fpl --profile home auth login"
    );
    calls_of(home.path());
    let (status, v) = server.call("GET", "/api/providers/fpl/summary");
    assert_eq!((status, &v["state"]), (200, &Value::from("ok")), "{v}");
    for path in [
        "/api/providers/fpl/auth-status",
        "/api/providers/fpl/series/bills",
    ] {
        server.call("GET", path);
    }
    server.call("POST", "/api/providers/fpl/op/outages");
    assert_eq!(
        calls_of(home.path()),
        [
            "fpl --profile home accounts balance",
            "fpl --profile home auth status --json",
            "fpl --profile home bills list",
            "fpl --profile home outages list",
        ]
    );
}

#[test]
fn the_dashboard_lists_every_provider_over_an_unreadable_file() {
    let home = home();
    break_file(home.path());
    let server = Server::start(home.path());
    let (status, v) = server.call("GET", "/api/providers");
    assert_eq!(status, 200);
    let find = |id: &str| {
        v["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == id)
            .cloned()
            .unwrap()
    };
    assert!(find("fpl")["profile_error"]
        .as_str()
        .unwrap()
        .contains("does not read"));
    assert!(find("acme").get("profile_error").is_none());
    // The version probes of the listing.
    calls_of(home.path());
    let (status, v) = server.call("GET", "/api/providers/fpl/summary");
    assert_eq!(status, 200);
    assert_eq!(v["state"], "error");
    assert!(
        v["stderr"].as_str().unwrap().contains("does not read"),
        "{v}"
    );
    let (status, v) = server.call("GET", "/api/providers/fpl/auth-status");
    assert_eq!(status, 500, "{v}");
    let (status, v) = server.call("GET", "/api/providers/acme/summary");
    assert_eq!((status, &v["state"]), (200, &Value::from("ok")), "{v}");
    assert_eq!(calls_of(home.path()), ["acme balance"]);
}

/// A file that cannot be read at all, unlike one that does not parse, is left alone by
/// `set` and `unset`: there is nothing to keep, and it may be the owner's.
#[test]
fn a_path_that_cannot_be_read_is_left_alone() {
    let home = home();
    let path = home.path().join(".config/utiman/profiles.toml");
    std::fs::create_dir(&path).unwrap();
    for args in [
        &["profile", "set", "fpl", "home"][..],
        &["profile", "unset", "fpl"],
    ] {
        let out = utiman(home.path(), args);
        assert_eq!(out.status.code(), Some(1), "{args:?}: {out:?}");
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(
            said.contains("cannot be read") && said.contains("left as it is"),
            "{said}"
        );
    }
    assert!(path.is_dir());
    assert!(!home
        .path()
        .join(".config/utiman/profiles.toml.bak")
        .exists());
    let v = check(home.path());
    assert!(
        v["errors"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("cannot be read"),
        "{v}"
    );
}

/// A newer format is reported as newer, with no `set|unset` advice, and left alone.
#[test]
fn a_newer_file_is_reported_as_newer() {
    let home = home();
    let path = home.path().join(".config/utiman/profiles.toml");
    std::fs::write(&path, "version = 2\n[profiles]\nfpl = \"home\"\n").unwrap();
    let v = check(home.path());
    let reason = v["errors"][0]["reason"].as_str().unwrap();
    assert!(
        reason.contains("update utiman") && !reason.contains("set|unset"),
        "{reason}"
    );
    let out = utiman(home.path(), &["profile", "set", "fpl", "work"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(std::fs::read_to_string(&path)
        .unwrap()
        .contains("version = 2"));
}
