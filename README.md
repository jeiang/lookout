# lookout

One page, Discord alerts and an API for a handful of NixOS machines. Nothing of it stays running: systemd starts it for
one question or one minute's work, and it ends.

![The overview](docs/overview.png)

- **Graphs** of every machine and every service: CPU, memory, disks, network, temperatures, GPU, and any service with a Prometheus endpoint
- **Logs** of all machines in one search, by words or pattern, machine, unit and severity
- **Checks** of web pages, ports, names in DNS, certificates and domains
- **Alerts** in Discord: one message when a problem has lasted five minutes, one when it is over. *Notify me* on the page
  says the same on your computer while the page is open, and as an installed app it counts the problems on its icon
- **Answers for agents**: short text over plain HTTP; `/api` explains itself

![One machine](docs/machine.png)

## Set it up

```nix
# Every machine, with `inputs.lookout.nixosModules.default` among its modules:
services.lookout.agent = {
  enable = true;
  units = ["caddy.service" "restic-backups-data.timer"];
};

# One of them:
services.lookout.collector = {
  enable = true;
  hosts.web = {
    address = "10.0.0.1:9110";
    note = "Caddy";
    maxCpu = 20; # percent, as an average of six hours
  };
  checks.Website = {
    url = "https://example.org";
    body = "a text the page must contain";
  };
  metrics.caddy = {
    url = "10.0.0.1:2019/metrics";
    graphs.requests = {
      title = "Web requests";
      unit = "/min";
      stack = true;
      by = {
        metric = "caddy_http_request_duration_seconds_count";
        label = "code";
        as = "rate";
        times = 60;
      };
    };
  };
  alerts = {
    webhookFile = "/run/secrets/discord-webhook";
    pingFile = "/run/secrets/healthchecks-url";
    link = "https://lookout.example.org/";
  };
};
```

[nix/module.nix](nix/module.nix) has every option with its meaning.

**Who may see it.** Neither the page nor the machines ask for a password. Port 9110 of a machine gives its whole journal to
whoever reaches it, and port 9111 gives everything of all machines. Open both to a private network only. The page listens
on 127.0.0.1 unless `collector.address` says otherwise.

## Ask it

```fish
curl -sg 'http://127.0.0.1:9111/api/now'
curl -sg 'http://127.0.0.1:9111/api/stats?names=*/*.mem&range=24h&sort=max&limit=10'
curl -sg 'http://127.0.0.1:9111/api/logs/count?q=status":5&by=host,unit&range=7d'
```

`/api` lists every question, and `as=json` gives JSON. Everything is a GET and read-only.

## What counts as a problem

- a machine that does not answer, or whose log cannot be read;
- a service that failed, or failed and has not run since; that systemd restarted more than once in 24 hours; or that it cannot start at all;
- a disk or the memory above 90%, or more CPU than `maxCpu` over six hours;
- a warning from a drive (`agent.smart`), new btrfs errors, a restic backup older than 36 hours;
- a check that fails, a certificate that ends in ten days, a domain that ends in thirty;
- a number that breaks one of your `rules` in `collector.metrics`.

One cause gives one line: a machine that is down hides what runs on it, and if hardly any machine answers, the message says
that the trouble is probably at the collector itself. While Discord is away, messages wait. `pingFile` holds an address
that is fetched every five minutes, so that healthchecks.io notices when lookout itself stops.

## How it works

| | Started by | Does |
|---|---|---|
| `lookout agent` | a connection to port 9110 | prints this machine's numbers with [unitstat](agent/unitstat.c), or its new journal lines |
| `lookout collect` | a timer, every minute | asks all machines at once, runs the checks every five minutes, writes the files, sends the alerts |
| `lookout serve` | a connection to port 9111 | answers one request for the page or the API |

Everything is in `/var/lib/lookout`. Graphs are three files of fixed size: a minute for 3 days, ten minutes for 92 days, two
hours for 3 years. Logs are one compressed file for each machine and day, kept 35 days.

## What it costs

Measured with `just vm cost`: three machines, one of them with the web log of a busy site. The search was measured on a Mac
with an M3 Pro.

| | |
|---|---|
| Processes that stay | none |
| One collection of three machines | 40 to 70 ms of CPU and 5 to 7 MB of memory, curl included |
| Written to disk where it collects | about 0.5 GB a day |
| Graph files | 252 MB, whatever happens |
| A count over a day of logs from six machines, 219 MB | 0.13 to 0.35 s |

## What it cannot do

- Formulas over several series. It gives the smallest, average, 95th percentile and largest of each one.
- Fast searches over long times: ten days of such logs take 0.5 to 1 second in a virtual machine, where VictoriaLogs takes 0.03.
- Traces.
- More than 1,024 series. It reports when there is no room for a new one. Six machines with 25 services take about 590.

## Work on it

`just` in `nix develop` lists the recipes. [AGENTS.md](AGENTS.md) says what to run after which change.
