# Everything about lookout is set here: which machines, which units, which checks, how long logs stay.
self: {
  config,
  lib,
  pkgs,
  ...
}: let
  cfg = config.services.lookout;
  packages = self.packages.${pkgs.stdenv.hostPlatform.system};
  lookout = lib.getExe packages.default;
  # Where the numbers of one line in a graph come from.
  source = {
    metric = lib.mkOption {
      type = lib.types.str;
      example = "caddy_http_request_duration_seconds";
    };
    as = lib.mkOption {
      type = lib.types.strMatching "value|rate|p[0-9.]+";
      default = "value";
      description = "The number itself, how fast it rises in a second, or a percentile of a histogram such as p95.";
    };
    match = lib.mkOption {
      type = lib.types.attrsOf lib.types.str;
      default = {};
      example = {code = "5..";};
      description = "Regular expressions that the labels must fit.";
    };
    of = lib.mkOption {
      type = lib.types.nullOr lib.types.str;
      default = null;
      description = "A metric to divide by.";
    };
    times = lib.mkOption {
      type = lib.types.number;
      default = 1;
      example = 60;
    };
  };
  # Nothing here writes outside its state directory or gains rights.
  sandbox = {
    NoNewPrivileges = true;
    ProtectSystem = "strict";
    ProtectHome = true;
    PrivateTmp = true;
    PrivateDevices = true;
    ProtectKernelTunables = true;
    ProtectKernelModules = true;
    RestrictSUIDSGID = true;
    RestrictNamespaces = true;
    LockPersonality = true;
    MemoryDenyWriteExecute = true;
    CapabilityBoundingSet = "";
    # Without systemd's own "Started" lines, as this runs every minute, but with what the program itself says.
    LogLevelMax = "notice";
    SyslogLevel = "warning";
  };
  # One answer and gone, also when the other side leaves in the middle or never says a word.
  answer = {
    unitConfig.CollectMode = "inactive-or-failed";
    serviceConfig =
      sandbox
      // {
        StandardInput = "socket";
        StandardOutput = "socket";
        StandardError = "journal";
        RuntimeMaxSec = "1m";
      };
  };
  perConnection = port: address: {
    wantedBy = ["sockets.target"];
    listenStreams = ["${address}${toString port}"];
    socketConfig = {
      Accept = true;
      MaxConnections = 16;
      FreeBind = true;
    };
  };
  file = pkgs.writeText "lookout.json" (builtins.toJSON {
    dir = "/var/lib/lookout";
    inherit (cfg.collector) checks blocky metrics;
    hosts =
      lib.mapAttrs (_: h: {
        inherit (h) address note;
        max_cpu = h.maxCpu;
      })
      cfg.collector.hosts;
    log_days = cfg.collector.logDays;
    alerts = {
      inherit (cfg.collector.alerts) after link;
      webhook_file = lib.mapNullable (_: "/run/credentials/lookout-collect.service/webhook") cfg.collector.alerts.webhookFile;
      ping_file = lib.mapNullable (_: "/run/credentials/lookout-collect.service/ping") cfg.collector.alerts.pingFile;
    };
  });
in {
  options.services.lookout = {
    agent = {
      enable = lib.mkEnableOption "answering the collector";
      port = lib.mkOption {
        type = lib.types.port;
        default = 9110;
      };
      units = lib.mkOption {
        type = lib.types.listOf lib.types.str;
        default = [];
        description = "Units and timers whose state is reported.";
      };
      smart = lib.mkEnableOption "reading the drives' own health every hour, which needs root";
    };
    collector = {
      enable = lib.mkEnableOption "the collector and its page";
      port = lib.mkOption {
        type = lib.types.port;
        default = 9111;
      };
      address = lib.mkOption {
        type = lib.types.str;
        default = "127.0.0.1:";
        description = "Where the page listens, with a trailing colon, or empty for every address.";
      };
      hosts = lib.mkOption {
        type = lib.types.attrsOf (lib.types.submodule {
          options = {
            address = lib.mkOption {
              type = lib.types.str;
              example = "172.17.0.1:9110";
            };
            maxCpu = lib.mkOption {
              type = lib.types.nullOr lib.types.ints.positive;
              default = null;
              description = "Percent of all cores that is too much as an average of six hours.";
            };
            note = lib.mkOption {
              type = lib.types.str;
              default = "";
              description = "What the machine is for, shown beside its name.";
            };
          };
        });
        default = {};
      };
      checks = lib.mkOption {
        type = lib.types.attrsOf (lib.types.submodule {
          options = {
            url = lib.mkOption {
              type = lib.types.str;
              description = "http(s)://..., tcp://host:port, dns://server[:port]/name, or when a domain runs out: whois://server/domain, rdap://server/path.";
            };
            status = lib.mkOption {
              type = lib.types.nullOr lib.types.int;
              default = 200;
              description = "The answer that counts as good; null takes any.";
            };
            body = lib.mkOption {
              type = lib.types.nullOr lib.types.str;
              default = null;
              description = "Text the page must contain.";
            };
          };
        });
        default = {};
      };
      metrics = lib.mkOption {
        type = lib.types.attrsOf (lib.types.submodule {
          options = {
            url = lib.mkOption {
              type = lib.types.str;
              example = "172.17.0.4:9101/metrics";
            };
            rules = lib.mkOption {
              default = {};
              description = "What must not happen, keyed by the words the page shows.";
              type = lib.types.attrsOf (lib.types.submodule {
                options = {
                  metric = lib.mkOption {
                    type = lib.types.str;
                    example = "mail_organizer_apply_total{result=\"failed\"}";
                  };
                  of = lib.mkOption {
                    type = lib.types.nullOr lib.types.str;
                    default = null;
                    description = "A metric to divide by.";
                  };
                  when = lib.mkOption {
                    type = lib.types.enum ["rises" "stalls" "above" "below" "any" "older"];
                    default = "rises";
                    description = ''
                      `rises`: it went up by more than the limit within the time.
                      `stalls`: it did not go up within the time.
                      `above`, `below`: it was over or under the limit all the time; a number that is missing counts as such.
                      `any`: it is above the limit; a number that is missing is zero.
                      `older`: it is a point in time that lies back further.
                    '';
                  };
                  limit = lib.mkOption {
                    type = lib.types.number;
                    default = 0;
                  };
                  within = lib.mkOption {
                    type = lib.types.ints.positive;
                    default = 3600;
                    description = "The time in seconds.";
                  };
                };
              });
            };
            graphs = lib.mkOption {
              default = {};
              description = "Graphs of the service, keyed by a short name that becomes part of the names of their series.";
              type = lib.types.attrsOf (lib.types.submodule {
                options = {
                  title = lib.mkOption {type = lib.types.str;};
                  unit = lib.mkOption {
                    type = lib.types.str;
                    default = "";
                    example = "B/s";
                  };
                  stack = lib.mkOption {
                    type = lib.types.bool;
                    default = false;
                  };
                  room = lib.mkOption {
                    type = lib.types.nullOr lib.types.int;
                    default = null;
                    description = "Its place on the overview; null leaves it out there.";
                  };
                  series = lib.mkOption {
                    type = lib.types.attrsOf (lib.types.submodule {options = source;});
                    default = {};
                  };
                  by = lib.mkOption {
                    default = null;
                    description = "One line for each value of a label, the biggest ones.";
                    type = lib.types.nullOr (lib.types.submodule {
                      options =
                        source
                        // {
                          label = lib.mkOption {type = lib.types.str;};
                          max = lib.mkOption {
                            type = lib.types.ints.positive;
                            default = 8;
                          };
                        };
                    });
                  };
                };
              });
            };
          };
        });
        default = {};
        description = "Services with a Prometheus endpoint of their own.";
      };
      blocky = lib.mkOption {
        type = lib.types.attrsOf lib.types.str;
        default = {};
        description = "HTTP addresses of Blocky instances with statistics.enable.";
      };
      alerts = {
        webhookFile = lib.mkOption {
          type = lib.types.nullOr lib.types.str;
          default = null;
          description = "File with the address of a Discord webhook.";
        };
        pingFile = lib.mkOption {
          type = lib.types.nullOr lib.types.str;
          default = null;
          description = "File with an address that is fetched every five minutes, so that healthchecks.io notices when lookout itself stops.";
        };
        after = lib.mkOption {
          type = lib.types.ints.unsigned;
          default = 300;
          description = "Seconds a problem lasts before Discord hears of it.";
        };
        link = lib.mkOption {
          type = lib.types.str;
          default = "";
          description = "The page's address for the messages.";
        };
      };
      logDays = lib.mkOption {
        type = lib.types.ints.positive;
        default = 35;
      };
    };
  };

  config = lib.mkMerge [
    (lib.mkIf cfg.agent.enable {
      systemd.sockets.lookout-agent = perConnection cfg.agent.port "";
      systemd.services."lookout-agent@" = lib.mkMerge [
        answer
        {
          path = [config.systemd.package];
          serviceConfig = {
            ExecStart = lib.escapeShellArgs ([lookout "agent" (lib.getExe packages.unitstat)] ++ cfg.agent.units);
            DynamicUser = true;
            SupplementaryGroups = ["systemd-journal"];
          };
        }
      ];
    })
    (lib.mkIf (cfg.agent.enable && cfg.agent.smart) {
      systemd.timers.lookout-smart = {
        wantedBy = ["timers.target"];
        timerConfig = {
          OnBootSec = "1m";
          OnUnitActiveSec = "1h";
        };
      };
      systemd.services.lookout-smart = {
        path = [pkgs.smartmontools pkgs.jq];
        serviceConfig = {
          Type = "oneshot";
          RuntimeDirectory = "lookout";
          RuntimeDirectoryPreserve = true;
          LogLevelMax = "notice";
          SyslogLevel = "warning";
        };
        # smartctl's exit code is a set of findings, and they are all in the JSON.
        script = ''
          for d in $(smartctl --scan | cut -d' ' -f1); do
            smartctl --json --all "$d" | jq -r --arg d "''${d#/dev/}" '
              "smart_ok{device=\"\($d)\"} \(if .smart_status.passed then 1 else 0 end)",
              (.temperature.current // empty | "smart_celsius{device=\"\($d)\"} \(.)"),
              (.nvme_smart_health_information_log // empty |
                "smart_critical_warning{device=\"\($d)\"} \(.critical_warning)",
                "smart_media_errors{device=\"\($d)\"} \(.media_errors)",
                "smart_used_percent{device=\"\($d)\"} \(.percentage_used)")' || true
          done > "$RUNTIME_DIRECTORY/smart.tmp"
          # No drive at all is a failure of its own.
          test -s "$RUNTIME_DIRECTORY/smart.tmp"
          mv "$RUNTIME_DIRECTORY/smart.tmp" "$RUNTIME_DIRECTORY/smart.prom"
        '';
      };
    })
    (lib.mkIf cfg.collector.enable {
      users.users.lookout = {
        isSystemUser = true;
        group = "lookout";
      };
      users.groups.lookout = {};
      systemd = {
        timers.lookout-collect = {
          wantedBy = ["timers.target"];
          timerConfig = {
            OnCalendar = "*:*:05";
            AccuracySec = "1s";
          };
        };
        sockets.lookout = perConnection cfg.collector.port cfg.collector.address;
        services = {
          lookout-collect = {
            path = [pkgs.curl];
            after = ["network-online.target"];
            wants = ["network-online.target"];
            serviceConfig =
              sandbox
              // {
                Type = "oneshot";
                ExecStart = "${lookout} collect ${file}";
                User = "lookout";
                StateDirectory = "lookout";
                # With several machines away, a collection may take longer than its minute.
                TimeoutStartSec = "3m";
                LoadCredential = let
                  inherit (cfg.collector.alerts) webhookFile pingFile;
                in
                  lib.optional (webhookFile != null) "webhook:${webhookFile}" ++ lib.optional (pingFile != null) "ping:${pingFile}";
              };
          };
          "lookout@" = lib.mkMerge [
            answer
            {
              serviceConfig = {
                ExecStart = "${lookout} serve ${file}";
                User = "lookout";
                ReadWritePaths = ["/var/lib/lookout"];
              };
            }
          ];
        };
      };
    })
  ];
}
