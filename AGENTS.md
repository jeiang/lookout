# Agent instructions

lookout is one Rust program that systemd starts three ways (`agent`, `collect`, `serve`), and `agent/unitstat.c`, which
prints one machine's numbers. [README.md](README.md) says what it does.

## Gate

- Every change: `just check` and `just test`.
- A change to collecting, checks, alerts, logs, the page, or `nix/module.nix`: also `just vm machines` (half an hour) and
  `just vm back`. A change to what is stored or how often: `just vm cost`.
- VM tests need an x86_64 Linux builder. From a Mac:
  `just vm back --eval-store auto --store ssh-ng://artemis.jeiang.vpn`.

## Rules

- **Nothing stays**: each process ends after its answer. A feature that needs a daemon belongs elsewhere.
- **Read-only**: the page and the API take GET alone.
- **One cause, one line**: a new kind of problem goes through `Round::bad`, and `silence` in `collect.rs` decides what a
  machine that is down hides.
- **Secrets**: the webhook's address reaches curl through its standard input, never an argument, a log, or a file under
  `/var/lib/lookout`.
- **Files outlive updates**: a series keeps its column in `columns.json` for good, and a change of `ring::LEVELS`,
  `ring::COLUMNS`, or the log format loses what is stored.
- **`src/help.txt` is the manual that agents read**: change it with the API.
- **The page has no libraries and no build step.**
