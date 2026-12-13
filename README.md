# utiman

One local dashboard for your utility accounts — electric, water, sewer, and
whatever comes next — built on top of per-provider **CLIs** instead of a pile
of portal logins.

```
┌─ utiman ── localhost:7877 ──────────────────────┐
│  Utilities                         ⟳ Refresh    │
│                                    Total due    │
│  Acme Electric   $142.10  due 07/22  $288.06    │
│  Acme Water       $84.21  due 07/18             │
│  Acme Sewer       $61.75  due 08/01             │
│                                                 │
│  Catalog · install / self-update / check ⤓      │
│  Register a CLI · paste a manifest, done        │
└─────────────────────────────────────────────────┘
```

`utiman` runs a small web server on `127.0.0.1`, opens your browser, and
shells out to provider CLIs behind the scenes. Everything stays on your
machine.

Each provider card drills into a detail view with **charts and history**:
usage per period, bill amounts, payment history (whatever its CLI reports),
plus a **balance-over-time chart** utiman records locally at every refresh —
so there's a trend line even for portals that only show the current balance.
Providers can also expose **downloadable documents** (bill PDFs) and raw
commands. Auth state shows as a signed-in chip per card, with one-click
"open login in Terminal" (credentials never pass through utiman).

## Why CLIs underneath?

Utility portals rarely have APIs. Purpose-built CLIs already solve the hard
parts — auth, scraping, rate-limiting etiquette, keychain storage — and are
independently useful in a terminal or a script. utiman just gives them one
pane of glass. The built-in catalog:

| Provider | CLI | What it is |
|---|---|---|
| [FPL Electric](https://github.com/piekstra/fpl-cli) | `fpl` | Florida Power & Light |
| [Town of Jupiter Water](https://github.com/piekstra/town-of-jupiter-fl-cli) | `tojfl` | Town of Jupiter, FL utility billing |
| [Loxahatchee River Sewer](https://github.com/piekstra/loxahatchee-river-fl-cli) | `lrfl` | Loxahatchee River District |
| [Xfinity Internet](https://github.com/piekstra/xfinity-cli) | `xfin` | Xfinity/Comcast internet |

## Install

```sh
cargo install --git https://github.com/piekstra/utiman
utiman                       # serves http://127.0.0.1:7877 and opens it
```

Or grab a prebuilt binary from the
[Releases](https://github.com/piekstra/utiman/releases) page. However you
installed it, **`utiman self-update`** upgrades it in place from the latest
release — the same mechanism the CLIs it manages use:

```sh
utiman self-update --check   # is a newer version out?
utiman self-update           # download + replace the binary
```

Provider CLIs can be installed from the dashboard's catalog (it runs
`cargo install` for you and streams the log), or however you prefer — utiman
detects anything already on your `PATH`.

Logins happen **in your terminal**, not in the dashboard: when a provider
needs auth, its card tells you what to run (e.g. `fpl init`). utiman never
sees or stores credentials — each CLI keeps its own, typically in the OS
keychain.

## Extending it

Any CLI can become a provider with a small TOML manifest — which binary to
run, how to install/update it, and how to read a balance and due date out of
its output (JSON dot-paths or `Key: value` text labels). Register manifests
from the dashboard, with `utiman register <file>`, or by dropping a file in
`~/.config/utiman/providers/`.

See **[docs/manifests.md](docs/manifests.md)** for the full format, including
self-update support (`self-update-args`) for CLIs that can update themselves.

## CLI

The dashboard is the main interface, but the basics work headless too:

```sh
utiman                        # serve + open browser
utiman --port 9000 --no-open  # serve only
utiman list                   # providers + installed/version status
utiman register acme.toml     # add a provider manifest
utiman check                  # what's due, and how soon
utiman profile set fpl home   # call fpl as its profile `home`
utiman self-update            # upgrade utiman in place
```

### Profiles

A CLI that keeps one login per profile (fpl, xfin, lrfl and tojfl from their releases
with profiles on) wants the profile named on every command that reads an account. Tell
utiman which one to use:

```sh
fpl profiles list              # the CLI's own profiles
utiman profile set fpl home    # from now on: fpl --profile home ...
utiman profile list            # the profile set for each such provider
utiman profile unset fpl       # back to calling fpl with no profile
```

Until a profile is set for a provider, utiman calls its CLI as before, so a CLI from
before profiles keeps working. Set one once that CLI has profiles: without it, its
commands stop and list the profiles. The names are kept in
`~/.config/utiman/profiles.toml`, written whole and renamed into place under a lock; the
sign-in commands the dashboard shows name the profile too. utiman passes the profile to
every command of the CLI except the version, install and update ones.

If `profiles.toml` does not read, utiman runs no CLI with profiles, rather than let it
pick a login: their cards and `utiman check` show the error, and the other providers
work as before. `utiman profile set` or `unset` keeps such a file as `profiles.toml.bak`
(`.bak.1` and on when that is taken, never written over) and writes it anew. A file of
a newer format (`version`), or one that cannot be read at all (permissions, a directory
in its place), is reported as such and left alone. An entry for a
provider that does not exist, or whose CLI has no profiles, is listed as stale by
`utiman profile list`, and `utiman check` warns about it.

### Due-date checks & reminders

`utiman check` runs every installed provider's summary and reports what you
owe, soonest first. It exits `2` when anything is due within `--within` days
(default 5) or overdue, and `--notify` raises a macOS notification — so a cron
job or launchd timer can nag you before a bill is late:

```sh
utiman check                     # text table; a `*` marks due-soon, `!` overdue
utiman check --within 7 --notify # notify about anything due within a week
utiman check --json              # machine-readable, for scripting
```

Paid-in-full accounts are omitted; a provider whose session expired shows the
CLI's own "sign in again" message instead of a balance.

## Security posture

- Binds to `127.0.0.1` only, and rejects requests whose `Host` header isn't
  local (DNS-rebinding guard) — a web page you visit can't drive your CLIs.
- No credentials: auth lives in each CLI (OS keychain); interactive logins
  never pass through utiman.
- Manifests can only name a bare binary (resolved on `PATH`, spawned without
  a shell) — but a manifest *does* choose what runs, so only register
  manifests you trust, same as anything you install.
- Nothing is persisted server-side: account data lives only in the API
  responses your own browser requests.

## Troubleshooting

**A provider card hangs or shows "unknown" auth status on macOS** — the first
time utiman runs a freshly (re)installed CLI that reads the OS keychain,
macOS shows a one-time "allow keychain access" prompt for that binary. Click
**Always Allow** and refresh. (Each `cargo install` update produces a new
binary, so the prompt can reappear after updates.)

## Development

```sh
cargo test                    # manifest parsing, extraction, money handling
cargo run -- --no-open        # local dev server
```

The built-in catalog lives in [`catalog/`](catalog); adding a provider to it
is a PR with one TOML file.

## License

Copyright (C) 2026 Caleb Piekstra. Licensed under the GNU Affero General Public
License, version 3 only (AGPL-3.0-only); see [LICENSE](LICENSE).
