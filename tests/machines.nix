# lookout on three machines: what the page and the API say, what Discord hears, and what it costs.
{
  testers,
  lib,
  module,
  chromium,
  # What it costs and what stays behind, instead of what it notices.
  cost ? false,
}: let
  base = {
    imports = [module];
    networking.firewall.enable = false;
    services.journald.settings.Journal.RateLimitBurst = 0;
  };
in
  testers.runNixOSTest {
    name = "lookout${lib.optionalString cost "-cost"}";
    nodes = {
      hub = {pkgs, ...}: {
        imports = [base];
        virtualisation = {
          memorySize = 2048;
          cores = 2;
          diskSize = 4096;
        };
        environment.systemPackages = [chromium pkgs.python3];
        # Stands for Discord and healthchecks.io. While /tmp/refuse exists, it takes nothing.
        systemd.services.discord = {
          wantedBy = ["multi-user.target"];
          serviceConfig.ExecStart = pkgs.writers.writePython3 "discord" {flakeIgnore = ["E501"];} ''
            import http.server
            import os


            class H(http.server.BaseHTTPRequestHandler):
                def do_POST(self):
                    body = self.rfile.read(int(self.headers["Content-Length"]))
                    refuse = os.path.exists("/tmp/refuse")
                    if not refuse:
                        open("/tmp/discord", "ab").write(body + b"\n")
                    self.send_response(500 if refuse else 204)
                    self.end_headers()

                def do_GET(self):
                    open("/tmp/pings", "a").write(self.path + "\n")
                    self.send_response(200)
                    self.end_headers()


            http.server.HTTPServer(("", 8099), H).serve_forever()
          '';
        };
        services.lookout = {
          agent = {
            enable = true;
            # The collector asks its own machine in the middle of its own run.
            units = ["lookout-collect.service" "lookout.socket" "lookout-agent.socket"];
          };
          collector = {
            enable = true;
            hosts = {
              hub.address = "127.0.0.1:9110";
              edge = {
                address = "edge:9110";
                note = "web and logs";
              };
              dns.address = "dns:9110";
              gone.address = "192.168.1.99:9110";
            };
            checks = {
              Website = {
                url = "http://edge/";
                body = "Aidan";
              };
              Wrong = {
                url = "http://edge/";
                body = "something else";
              };
              Port.url = "tcp://edge:80";
              "Any answer" = {
                url = "http://edge:9110/nothing";
                status = null;
              };
              "Closed port".url = "tcp://edge:81";
              Name.url = "dns://dns/good.example.org";
              "Blocked name".url = "dns://dns/ads.example.com";
              Domain.url = "whois://edge/example.org";
            };
            alerts = {
              webhookFile = "${pkgs.writeText "webhook" "http://hub:8099/api/webhooks/1/secret-token"}";
              pingFile = "${pkgs.writeText "ping" "http://hub:8099/ping"}";
              after = 120;
              link = "http://hub:9111/";
            };
            metrics.garret = {
              url = "edge:80/metrics";
              graphs = {
                uploads = {
                  title = "Uploads";
                  unit = "/min";
                  stack = true;
                  room = 1;
                  series.accepted = {
                    metric = "garret_uploads_accepted_total";
                    as = "rate";
                    times = 60;
                  };
                  series.failed = {
                    metric = "garret_uploads_failed_total";
                    as = "rate";
                    times = 60;
                  };
                };
                answers = {
                  title = "Answers";
                  unit = "/min";
                  by = {
                    metric = "garret_http_requests_total";
                    label = "status";
                    as = "rate";
                    times = 60;
                    max = 2;
                  };
                };
                time = {
                  title = "Time to answer";
                  unit = "ms";
                  series.p95 = {
                    metric = "garret_time_seconds";
                    as = "p95";
                    times = 1000;
                  };
                };
              };
              rules = {
                "uploads failed".metric = "garret_uploads_failed_total{x=\"1\"}";
                "the last run is long ago" = {
                  metric = "garret_last_run_seconds";
                  when = "older";
                  within = 300;
                };
                "the bucket is over its quota" = {
                  metric = "garret_gc_usage_bytes";
                  of = "garret_gc_quota_bytes";
                  when = "above";
                  limit = 0.9;
                  within = 30;
                };
                "nothing was uploaded for a while" = {
                  metric = "garret_uploads_accepted_total";
                  when = "stalls";
                  within = 200;
                };
              };
            };
            metrics.blocky = {
              url = "dns:4000/metrics";
              graphs = {
                queries = {
                  title = "DNS answers";
                  unit = "/min";
                  stack = true;
                  room = 2;
                  by = {
                    metric = "blocky_response_total";
                    label = "response_type";
                    as = "rate";
                    times = 60;
                  };
                };
                latency = {
                  title = "DNS answer time";
                  unit = "ms";
                  series = lib.genAttrs ["p50" "p95"] (as: {
                    metric = "blocky_request_duration_seconds";
                    times = 1000;
                    inherit as;
                  });
                };
                clients = {
                  title = "DNS queries by client";
                  unit = "/min";
                  stack = true;
                  by = {
                    metric = "blocky_query_total";
                    label = "client";
                    as = "rate";
                    times = 60;
                  };
                };
              };
            };
            blocky.dns = "dns:4000";
          };
        };
      };
      edge = {pkgs, ...}: {
        imports = [base];
        services.lookout.agent = {
          enable = true;
          units = ["caddy.service" "broken.service" "flaky.service" "once.service" "misspelt.service" "template@.service"];
        };
        environment.systemPackages = [
          pkgs.btrfs-progs
          pkgs.nftables
          # One entry with a line break in it, which only journald's own socket takes.
          (pkgs.writers.writePython3Bin "two-lines" {flakeIgnore = ["E501"];} ''
            import socket
            import struct
            m = b'first line\nsecond line with \\ and "quotes"'
            socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM).sendto(b"MESSAGE\n" + struct.pack("<Q", len(m)) + m + b"\nPRIORITY=3\nSYSLOG_IDENTIFIER=many\n", "/run/systemd/journal/socket")
          '')
        ];
        specialisation.other.configuration.environment.etc.other.text = "a new system";
        # A registry for WHOIS.
        systemd.services.whois = {
          wantedBy = ["multi-user.target"];
          serviceConfig.ExecStart = "${pkgs.socat}/bin/socat TCP-LISTEN:43,reuseaddr,fork EXEC:${pkgs.writeShellScript "registry" ''
            read -r domain
            echo "Domain Name: $domain"
            echo "Registry Expiry Date: $(date -d '100 days' +%F)T00:00:00Z"
          ''}";
        };
        virtualisation.emptyDiskImages = [512];
        systemd.services.flaky = {
          wantedBy = ["multi-user.target"];
          serviceConfig = {
            ExecStart = "${pkgs.coreutils}/bin/sleep 45";
            Restart = "always";
          };
        };
        # Like a backup: it runs, ends, and may fail.
        systemd.services.once = {
          serviceConfig.Type = "oneshot";
          script = "test ! -e /run/once-fails";
          startAt = "yearly";
        };
        services.caddy = {
          enable = true;
          virtualHosts."http://".extraConfig = ''
            root /srv
            handle /metrics {
              file_server
            }
            handle {
              respond "Aidan Pinard"
            }
          '';
        };
        systemd.services.broken = {
          wantedBy = ["multi-user.target"];
          serviceConfig.ExecStart = "${pkgs.coreutils}/bin/false";
        };
        # Lines the size and rate of the edge's access log.
        systemd.services.generator = {
          wantedBy = ["multi-user.target"];
          serviceConfig.ExecStart = pkgs.writers.writePython3 "generator" {flakeIgnore = ["E501"];} ''
            import json
            import random
            import time
            while True:
                print(json.dumps({"level": "info", "ts": time.time(), "logger": "http.log.access", "msg": "handled request", "request": {"remote_ip": "2a01:4ff:f0:%x::1" % random.randrange(65536), "remote_port": str(random.randrange(65536)), "proto": "HTTP/2.0", "method": "POST", "host": "netbird.jeiang.dev:443", "uri": "/signalexchange.SignalExchange/Send", "headers": {"Grpc-Timeout": ["%du" % random.randrange(10**7)], "User-Agent": ["grpc-go/1.85.0"]}}, "bytes_read": random.randrange(4000), "duration": random.random() / 100, "size": 5, "status": 200}), flush=True)
                time.sleep(0.4)
          '';
        };
      };
      dns = {pkgs, ...}: {
        imports = [base];
        environment.systemPackages = [pkgs.dig];
        # A journal in memory, which a reboot empties.
        services.journald.settings.Journal.Storage = "volatile";
        systemd.tmpfiles.rules = ["Z /run/log/journal - root systemd-journal - -"];
        virtualisation.qemu.options = ["-blockdev driver=null-co,node-name=nv0drive,size=67108864" "-device nvme,id=nv0,serial=test,drive=nv0drive"];
        services.lookout.agent = {
          enable = true;
          units = ["blocky.service"];
          smart = true;
        };
        # Three devices that ask for names all day.
        systemd.services.household = {
          wantedBy = ["multi-user.target"];
          path = [pkgs.dig];
          serviceConfig = {
            LogLevelMax = "err";
            ExecStart = pkgs.writers.writePython3 "household" {flakeIgnore = ["E501"];} ''
              import random
              import subprocess
              import time
              names = ["good.example.org"] * 5 + ["mail.example.org"] * 8 + ["music.example.org"] * 3 + ["news.example.org"] * 4 + ["video.example.org"] * 6 + ["ads.example.com"] * 3 + ["tracker.example.net"] * 4 + ["metrics.example.net"] * 2
              while True:
                  subprocess.run(["dig", "+short", "+tries=1", "+time=1", "-b", "127.0.0." + random.choice("22223344444"), "@127.0.0.1", random.choice(names)], stdout=subprocess.DEVNULL)
                  time.sleep(random.expovariate(1 / (0.4 + (time.time() // 300 % 3) / 2)))
            '';
          };
        };
        services.blocky = {
          enable = true;
          settings = {
            ports = {
              dns = 53;
              http = 4000;
            };
            statistics.enable = true;
            prometheus.enable = true;
            clientLookup.clients = {
              laptop = ["127.0.0.2"];
              phone = ["127.0.0.3"];
              television = ["127.0.0.4"];
            };
            upstreams.groups.default = ["127.0.0.1:5300"];
            upstreams.init.strategy = "fast";
            blocking = {
              blockType = "nxDomain";
              clientGroupsBlock.default = ["ads"];
              denylists.ads = [(pkgs.writeText "ads" "ads.example.com\ntracker.example.net\nmetrics.example.net\n")];
            };
            customDNS.mapping = lib.genAttrs ["good.example.org" "mail.example.org" "music.example.org" "news.example.org" "video.example.org"] (_: "192.0.2.1");
          };
        };
      };
    };
    testScript =
      ''
        import json
        start_all()

        def metrics(failed, usage, accepted, answers=0):
            lines = [
                f'garret_uploads_failed_total{{x="1"}} {failed}',
                f"garret_gc_usage_bytes {usage}",
                "garret_gc_quota_bytes 100",
                f"garret_uploads_accepted_total {accepted}",
                f'garret_http_requests_total{{route="a",status="200"}} {answers * 6}',
                f'garret_http_requests_total{{route="b",status="200"}} {answers * 3}',
                f'garret_http_requests_total{{route="a",status="404"}} {answers * 2}',
                f'garret_http_requests_total{{route="a",status="500"}} {answers}',
                f'garret_time_seconds_bucket{{le="0.1"}} {answers * 9}',
                f'garret_time_seconds_bucket{{le="0.5"}} {answers * 10}',
                f'garret_time_seconds_bucket{{le="+Inf"}} {answers * 10}',
                f"garret_last_run_seconds {edge.succeed('date +%s').strip()}",
            ]
            edge.succeed("mkdir -p /srv; cat > /srv/metrics.new << 'EOF'\n" + "\n".join(lines) + "\nEOF\nmv /srv/metrics.new /srv/metrics")

        metrics(3, 50, 7)
        for m in (hub, edge, dns):
            m.wait_for_unit("multi-user.target")
        dns.wait_for_open_port(53)
        dns.succeed("for i in $(seq 30); do dig +short @127.0.0.1 good.example.org >/dev/null; done; for i in $(seq 12); do dig +short @127.0.0.1 ads.example.com >/dev/null; done")
        edge.succeed("logger -t needle 'one in a haystack: Zebra-42'")
        edge.succeed("two-lines; logger -t many -p user.warning 'a warning'")
        edge.succeed("mkfs.btrfs -q -m dup /dev/vdb && mkdir -p /b && mount /dev/vdb /b && dd if=/dev/urandom of=/b/f bs=1M count=20 status=none && sync")
        edge.succeed("touch /run/once-fails")
        edge.fail("systemctl start once")

        def ask(path, host="127.0.0.1"):
            return hub.succeed(f"curl -sS 'http://{host}:9111{path}'")

        def state():
            return json.loads(ask("/api/now?as=json"))

        def problems():
            return [(p["host"], p["what"], p["sent"]) for p in state()["problems"]]

        def rounds(n):
            """Waits for that many collections."""
            for _ in range(n):
                last = hub.succeed("stat -c %Y /var/lib/lookout/state.json").strip()
                hub.wait_until_succeeds(f"test $(stat -c %Y /var/lib/lookout/state.json) != {last}", timeout=130)

        def discord():
            """What Discord took since the last time."""
            out = hub.succeed("touch /tmp/discord; cat /tmp/discord; rm /tmp/discord")
            for line in out.splitlines():
                for e in json.loads(line)["embeds"]:
                    print("DISCORD", e["title"], "|", e["description"].replace("\n", " / "))
            return out

        hub.wait_for_file("/var/lib/lookout/state.json")
        metrics(3, 50, 27, 10)
        rounds(1)
        metrics(3, 50, 47, 20)
        rounds(1)

      ''
      + (
        if cost
        then ''
          import time

          def written():
              return int(hub.succeed("awk '$3==\"vda\"{print $10}' /proc/diskstats")) * 512

          def cpu(unit):
              return hub.succeed(f"systemctl show -P CPUUsageNSec {unit}").strip()

          # Clients that leave in the middle, ask for the wrong thing, or stay without a word.
          hub.succeed("for i in 1 2 3; do timeout 0.02 curl -s http://127.0.0.1:9111/api/names >/dev/null || true; curl -s -X POST http://127.0.0.1:9111/ >/dev/null; done")
          hub.succeed("systemd-run --unit silent-client bash -c 'exec 3<>/dev/tcp/127.0.0.1/9111; read -t 400 <&3; echo $SECONDS > /tmp/silent'")
          hub.wait_until_succeeds("systemctl list-units --plain --no-legend 'lookout@*' | grep -q lookout@")
          rounds(3)
          assert all(p[2] for p in problems()), "everything is said"
          hub.succeed("systemctl stop discord")
          before, busy = written(), int(hub.succeed("awk '/^cpu /{print $2+$4+$7+$8}' /proc/stat"))
          time.sleep(300)
          print("DISK MB in 5 minutes on the collecting machine", (written() - before) / 1e6, "machine CPU s", (int(hub.succeed("awk '/^cpu /{print $2+$4+$7+$8}' /proc/stat")) - busy) / 100)
          print("LAST RUN CPU ms", int(cpu("lookout-collect.service")) / 1e6, hub.succeed("systemctl show -P ExecMainStatus lookout-collect.service").strip())
          print("PEAK of a collection", hub.succeed("systemctl show -P MemoryPeak lookout-collect.service").strip())
          for m in (hub, edge):
              m.wait_until_fails("pgrep lookout", timeout=20)
          assert not hub.succeed("systemctl list-units --all --failed --plain --no-legend").strip()
          held = int(hub.succeed("cat /tmp/silent"))
          print("SILENT CLIENT held its connection for", held, "s")
          assert 55 <= held <= 75
          assert "lookout@" not in hub.succeed("systemctl list-units --all --plain --no-legend 'lookout*'"), "an answer that is still there"
          assert not [p for p in problems() if p[0] == "hub"], "nothing about the collector itself"
          assert "Broken pipe" not in hub.succeed("journalctl -o cat"), "a client that leaves is no news"
          print("SAID", hub.succeed("journalctl -u lookout-collect -u 'lookout@*' -o cat | sort | uniq -c | sort -rn | head -8").strip())
          print("FILES", hub.succeed("cd /var/lib/lookout; du -k --apparent-size *.ring | tr '\n' ' '; du -k *.ring | tr '\n' ' '; du -ab logs | tr '\n' ' '; python3 -c 'import json;print(len(json.load(open(\"columns.json\"))))'").strip())
          print("NOISE lines a minute on edge about the agent", edge.succeed("journalctl --since -5min -o cat | grep -c lookout || true").strip())
        ''
        else ''
          with subtest("the page's own data"):
              s = state()
              print("PROBLEMS", problems())
              for h in s["hosts"]:
                  print("HOST", h["name"], h["up"], h["note"], {k: round(h[k], 1) for k in ("cpu", "mem", "disk", "write", "rx") if h.get(k) is not None}, len(h.get("units", [])), "units")
              assert {h["name"]: h["up"] for h in s["hosts"]} == {"dns": True, "edge": True, "gone": False, "hub": True}
              print("CHECKS", [(c["name"], c["ok"], c["note"], c.get("domain_days")) for c in s["checks"]])
              assert {c["name"] for c in s["checks"] if not c["ok"]} == {"Blocked name", "Closed port", "Wrong"}, s["checks"]
              assert [c["domain_days"] for c in s["checks"] if c["name"] == "Domain"][0] in (99, 100)
              d = s["dns"]["dns"]
              print("DNS", d["summary"]["queries"], "queries", d["summary"]["blocked"], "blocked", d["topBlockedDomains"][:2])
              print("GRAPHS", [(g["service"], g["id"], g["series"]) for g in s["graphs"]])
              assert [g["series"] for g in s["graphs"] if g["id"] == "answers"] == [["200", "404"]], "the two biggest by status"

          with subtest("what an agent asks"):
              assert "/api/stats?names=" in ask("/api")
              for path in ("/api/now", "/api/stats?names=*/*.mem&range=1h&sort=max&limit=5", "/api/series?names=edge.cpu,garret.uploads.*,garret.answers.*,garret.time.*&range=10m", "/api/logs?q=zebra-42", "/api/logs?q=&unit=broken&limit=2", "/api/logs/count?q=user%20(%5Cw%2B)&by=match", "/api/logs/count?by=host,prio&range=1h", "/api/history", "/api/stats?names=edge.cqu", "/api/logs?q=%5B", "/api/series?names=edge.cpu&range=soon"):
                  print("AGENT GET", path, "\n" + ask(path).strip()[:1500])
              many = json.loads(ask("/api/logs?q=second&host=edge&as=json"))["lines"][0]
              assert many["message"] == 'first line\nsecond line with \\ and "quotes"' and many["prio"] == 3, many
              assert json.loads(ask("/api/logs?host=edge&prio=errors&q=&as=json"))["lines"], "errors only"
              assert "first line ⏎ second line" in ask("/api/logs?q=second&host=edge"), "one line per entry in text"
              assert "405 404 400" == hub.succeed("curl -sS -X POST -o /dev/null -w '%{http_code}' http://127.0.0.1:9111/; echo -n ' '; curl -sS -o /dev/null -w '%{http_code}' --path-as-is http://127.0.0.1:9111/../../etc/passwd; echo -n ' '; curl -sS -o /dev/null -w '%{http_code}' 'http://edge:9110/journal?after=%3Btouch%20x'"), "a POST, a path out of the folder, a command in a cursor"

          with subtest("Discord hears of what lasts, once"):
              rounds(2)
              first = discord()
              assert "gone" in first and "does not answer" in first and "broken.service" in first, first
              assert "systemd cannot start misspelt.service: not-found" in first and "systemd cannot start template@.service: unknown" in first, first
              assert "secret-token" not in hub.succeed("journalctl -u lookout-collect -o cat; ps aux; cat /var/lib/lookout/*.json*")
              rounds(2)
              again = discord()
              assert "broken.service" not in again and "does not answer" not in again, "nothing twice"
              assert "/ping" in hub.succeed("cat /tmp/pings")

          with subtest("trouble that comes and goes"):
              hub.succeed("touch /tmp/refuse")
              metrics(4, 95, 47, 30)
              edge.succeed("systemctl reset-failed once")
              # One block of the file goes bad on the disk, behind btrfs's back.
              edge.succeed("l=$(filefrag -v /b/f | awk 'NR==4{print $4*4096}' | tr -d .); p=$(btrfs-map-logical -l $l /dev/vdb | awk '{print $6; exit}'); umount /b; dd if=/dev/zero of=/dev/vdb bs=4096 count=4 seek=$((p/4096)) conv=notrunc status=none; mount /dev/vdb /b; cat /b/f > /dev/null || true")
              dns.send_monitor_command("qom-set /machine/peripheral/nv0 smart_critical_warning 4")
              dns.succeed("systemctl start lookout-smart")
              rounds(4)
              assert discord() == "", "Discord refused"
              passing = {
                  ("edge", "once.service has failed and not run since"),
                  ("garret", "nothing was uploaded for a while"),
                  ("garret", "the bucket is over its quota"),
              }
              assert passing | {
                  ("dns", "the drive nvme0 is failing"),
                  ("edge", "btrfs counts new corruption_errs on device 1"),
                  ("edge", "systemd restarted flaky.service more than once in 24 hours"),
                  ("garret", "uploads failed"),
              } <= {p[:2] for p in problems()}, problems()
              said = hub.succeed("journalctl -u lookout-collect -o cat")
              assert "Discord: curl:" in said and "secret-token" not in said, said
              hub.succeed("rm /tmp/refuse")
              rounds(1)
              assert "uploads failed" in discord(), "told as soon as Discord takes messages again"
              edge.succeed("rm /run/once-fails; systemctl start once")
              metrics(4, 50, 48, 40)
              rounds(2)
              assert not passing & {p[:2] for p in problems()}, problems()
              assert "over" in discord()

          with subtest("a deploy, a reboot and a machine that is away"):
              # broken.service never starts, so the switch reports a failure as well.
              edge.execute("/run/current-system/specialisation/other/bin/switch-to-configuration test")
              edge.succeed("grep new /etc/other")
              dns.shutdown()
              rounds(4)
              told = discord()
              assert "does not answer" in told and "gives no" not in told and "**Name**" not in told, f"one line for one machine: {told}"
              start = int(hub.succeed("date +%s"))
              dns.start()
              dns.wait_for_unit("multi-user.target")
              rounds(3)
              assert "over" in discord()
              print("HISTORY\n" + ask("/api/history"))
              kinds = {(e["host"], e["kind"]) for e in json.loads(ask("/api/history?as=json"))}
              assert {("edge", "deploy"), ("dns", "boot"), ("dns", "problem")} <= kinds, kinds
              first = json.loads(ask("/api/logs?host=dns&q=Linux+version+6&as=json"))["lines"]
              assert first and first[0]["time"] > start, f"the first line of the new boot, from a journal in memory: {first}"

          with subtest("a journal that cannot be read"):
              hub.succeed("systemctl stop lookout-collect.timer")
              memory = json.loads(hub.succeed("cat /var/lib/lookout/memory.json"))
              good = memory["cursor"]["edge"]
              for cursor, there in (("nonsense", True), (good, False)):
                  memory["cursor"]["edge"] = cursor
                  hub.succeed(f"cat > /var/lib/lookout/memory.json << 'EOF'\n{json.dumps(memory)}\nEOF")
                  hub.succeed("systemctl start lookout-collect")
                  said = [p[1] for p in problems() if "log lines" in p[1]]
                  print("JOURNAL", said)
                  assert bool(said) == there, said
                  memory = json.loads(hub.succeed("cat /var/lib/lookout/memory.json"))
              hub.succeed("systemctl start lookout-collect.timer")

          with subtest("a machine that swallows every packet"):
              before = problems()
              edge.succeed("nft 'add table inet silent; add chain inet silent in { type filter hook input priority 0; }; add rule inet silent in iifname eth1 drop'")
              rounds(3)
              hub.wait_until_succeeds("test $(systemctl show -P ActiveState lookout-collect) = inactive")
              took = [int(hub.succeed(f"systemctl show -P ExecMain{k}TimestampMonotonic lookout-collect").strip()) / 1e6 for k in ("Start", "Exit")]
              print("SILENT", round(took[1] - took[0], 1), "s", [p for p in problems() if p not in before])
              assert ("edge", "does not answer") in [p[:2] for p in problems()]
              assert not [p for p in problems() if "gives no" in p[1]] and took[1] - took[0] < 40, problems()
              edge.succeed("nft delete table inet silent")
              rounds(2)
              assert ("edge", "does not answer") not in [p[:2] for p in problems()], problems()

          with subtest("the collecting machine itself is cut off"):
              hub.succeed("ip link set eth1 down")
              rounds(3)
              print("CUT OFF", problems())
              assert ("lookout", "3 of 4 machines do not answer, so the trouble is probably here") in [p[:2] for p in problems()]
              assert not [p for p in problems() if "gives no" in p[1] or p[:2] == ("edge", "does not answer")], "one cause, one line"
              hub.succeed("ip link set eth1 up")
              rounds(2)
              assert "lookout" not in [p[0] for p in problems()], problems()

          r = json.loads(ask("/api/series?names=edge.mem&range=30d&as=json"))
          print("SERIES 30 days", sum(x is not None for x in r["series"]["edge.mem"]["avg"]), "step", r["step"])
          for name, page in (("room", "?range=1h"), ("machine", "machine/edge?range=1h"), ("services", "services?range=1h"), ("dns", "dns?range=1h"), ("logs", "logs?host=edge&unit=many&range=1h"), ("history", "history?range=1h"), ("explore", "explore?names=*.mem&range=1h")):
              said = hub.succeed(f"cd /tmp && HOME=/tmp timeout 90 chromium --headless --no-sandbox --disable-gpu --hide-scrollbars --window-size=1440,1100 --virtual-time-budget=9000 --enable-logging=stderr --screenshot=/tmp/{name}.png 'http://127.0.0.1:9111/#/{page}' 2>&1")
              # The browser notes on its own that it draws a graph once more after the window has got its size.
              assert not [l for l in said.splitlines() if ":CONSOLE:" in l and "ResizeObserver loop" not in l], said
              hub.copy_from_machine(f"/tmp/{name}.png", "")
        ''
      );
  }
