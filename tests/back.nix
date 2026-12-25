# A machine that was away and came back leaves no problem behind, a registry that is asked once a day included.
{
  testers,
  module,
}:
testers.runNixOSTest {
  name = "lookout-back";
  nodes.m = {pkgs, ...}: {
    imports = [module];
    environment.systemPackages = [pkgs.nftables];
    networking.firewall.enable = false;
    systemd.services.whois = {
      wantedBy = ["multi-user.target"];
      serviceConfig.ExecStart = "${pkgs.socat}/bin/socat TCP-LISTEN:43,reuseaddr,fork EXEC:${pkgs.writeShellScript "registry" ''
        read -r domain
        echo "Registry Expiry Date: $(date -d '100 days' +%F)T00:00:00Z"
      ''}";
    };
    services.lookout = {
      agent.enable = true;
      collector = {
        enable = true;
        # Two names for one machine; only the second goes away.
        hosts = {
          here.address = "127.0.0.1:9110";
          away.address = "127.0.0.2:9110";
        };
        checks.Domain.url = "whois://127.0.0.2/example.org";
      };
    };
  };
  testScript = ''
    import json
    m.wait_for_unit("multi-user.target")
    m.succeed("systemctl stop lookout-collect.timer")
    m.wait_until_succeeds("test $(systemctl show -P ActiveState lookout-collect) = inactive")

    def collect():
        m.succeed("systemctl start lookout-collect")
        s = json.loads(m.succeed("cat /var/lib/lookout/state.json"))
        print("STATE", [(c["name"], c["ok"], c["note"], c.get("domain_days")) for c in s["checks"]], [(p["host"], p["what"]) for p in s["problems"]])
        return s

    s = collect()
    assert s["checks"][0]["ok"] and not s["problems"], s["problems"]
    m.succeed("nft 'add table inet t; add chain inet t in { type filter hook input priority 0; }; add rule inet t in ip daddr 127.0.0.2 tcp dport 9110 reject'")
    s = collect()
    assert not s["checks"][0]["ok"] and [p["host"] for p in s["problems"]] == ["away"], s["problems"]
    m.succeed("nft delete table inet t")
    s = collect()
    assert s["checks"][0]["ok"] and s["checks"][0]["domain_days"] in (99, 100) and not s["problems"], s["problems"]
  '';
}
