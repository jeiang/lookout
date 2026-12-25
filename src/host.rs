//! What one machine's numbers mean: its series, its units, its problems and what happened to it.

use crate::collect::Round;
use crate::metrics::{Metrics, broken, label, series};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// Temperatures worth a line, by the driver that reports them.
const SENSORS: [(&str, &str, &str); 4] = [
    ("k10temp", "Tctl", "CPU"),
    ("coretemp", "Package id 0", "CPU"),
    ("amdgpu", "junction", "GPU"),
    ("nvme", "Composite", ""),
];

/// The states of a unit. Anything else is systemd's reason why it cannot start one.
const STATES: [&str; 8] = [
    "active",
    "reloading",
    "refreshing",
    "activating",
    "deactivating",
    "inactive",
    "failed",
    "maintenance",
];

pub fn host(name: &str, m: &Metrics, r: &mut Round) -> Value {
    let now = r.now;
    let old = r.memory["counters"][name].clone();
    let one = |k: &str| m.get(k).copied().unwrap_or(f64::NAN);
    let elapsed = now as f64 - old["at"].as_f64().unwrap_or(f64::NAN);
    let mut counters = Map::new();
    let mut rate = |key: &str, v: f64| {
        counters.insert(key.into(), json!(v));
        let was = old[key].as_f64().unwrap_or(f64::NAN);
        if v >= was && elapsed > 0.0 {
            (v - was) / elapsed
        } else {
            f64::NAN
        }
    };
    let mut put = |key: &str, v: f64| {
        r.values.insert(format!("{name}.{key}"), v as f32);
        v
    };

    // CPU time by what it was spent on, in percent of all cores.
    let cores = series(m, "node_cpu_seconds_total")
        .filter(|(k, _)| label(k, "mode") == "idle")
        .count()
        .max(1) as f64;
    let mut share = |key: &str, modes: &[&str]| {
        100.0
            * rate(
                &format!("cpu.{key}"),
                series(m, "node_cpu_seconds_total")
                    .filter(|(k, _)| modes.contains(&label(k, "mode")))
                    .map(|x| x.1)
                    .sum(),
            )
            / cores
    };
    let (user, system, irq) = (
        share("user", &["user", "nice"]),
        share("system", &["system"]),
        share("irq", &["irq", "softirq"]),
    );
    put("cpu.user", user);
    put("cpu.system", system);
    put("cpu.irq", irq);
    put("cpu.iowait", share("iowait", &["iowait"]));
    put("cpu.steal", share("steal", &["steal"]));
    let cpu = put("cpu", user + system + irq);
    put("load", one("node_load1"));

    let mem = |k: &str| one(&format!("node_memory_{k}_bytes"));
    let (total, avail) = (mem("MemTotal"), mem("MemAvailable"));
    let percent = put("mem", 100.0 * (1.0 - avail / total));
    let used = put("used", total - avail);
    let swap = put("swap", mem("SwapTotal") - mem("SwapFree"));
    // Shared memory is counted as cache by the kernel, but only a program can free it.
    let apps = put("ram.apps", mem("AnonPages") + mem("Shmem"));
    let cache = put(
        "ram.cache",
        mem("Cached") + mem("Buffers") + mem("SReclaimable") - mem("Shmem"),
    );
    let free = put("ram.free", mem("MemFree"));
    put("ram.kernel", total - apps - cache - free);

    for (kind, short) in [("cpu", "cpu"), ("memory", "memory"), ("io", "disk")] {
        put(
            &format!("waits.{short}"),
            100.0
                * rate(
                    &format!("waits.{short}"),
                    one(&format!("node_pressure_{kind}_waiting_seconds_total")),
                ),
        );
    }

    // Partitions and mapped devices repeat what their disk reports.
    let disks: Vec<&str> = series(m, "node_disk_read_bytes_total")
        .map(|(k, _)| label(k, "device"))
        .filter(|d| !["dm-", "zram", "loop"].iter().any(|p| d.starts_with(p)))
        .collect();
    let whole = |d: &str| !disks.iter().any(|o| d.len() > o.len() && d.starts_with(o));
    let disk = |metric: &str| -> f64 {
        series(m, metric)
            .filter(|(k, _)| disks.contains(&label(k, "device")) && whole(label(k, "device")))
            .map(|x| x.1)
            .sum()
    };
    put("read", rate("read", disk("node_disk_read_bytes_total")));
    let write = put(
        "write",
        rate("write", disk("node_disk_written_bytes_total")),
    );
    put(
        "reads",
        rate("reads", disk("node_disk_reads_completed_total")),
    );
    put(
        "writes",
        rate("writes", disk("node_disk_writes_completed_total")),
    );
    let busiest = series(m, "node_disk_io_time_seconds_total")
        .filter(|(k, _)| disks.contains(&label(k, "device")) && whole(label(k, "device")))
        .map(|(k, v)| 100.0 * rate(&format!("busy:{}", label(k, "device")), v))
        .fold(f64::NAN, f64::max);
    put("busy", busiest.min(100.0));

    // The mesh runs inside the outer interfaces, so it is not added to the total.
    let (mut rx, mut tx) = (0.0, 0.0);
    for (k, v) in series(m, "node_network_receive_bytes_total") {
        let dev = label(k, "device");
        if dev == "lo"
            || ["veth", "podman", "br-", "ifb"]
                .iter()
                .any(|p| dev.starts_with(p))
        {
            continue;
        }
        let (i, o) = (
            rate(&format!("rx:{dev}"), v),
            rate(
                &format!("tx:{dev}"),
                one(&format!(
                    "node_network_transmit_bytes_total{{device=\"{dev}\"}}"
                )),
            ),
        );
        if one(&format!(
            "node_network_transmit_bytes_total{{device=\"{dev}\"}}"
        )) + v
            > 0.0
        {
            put(&format!("rx:{dev}"), i);
            put(&format!("tx:{dev}"), o);
        }
        if !dev.starts_with("w") {
            (rx, tx) = (rx + i, tx + o);
        }
    }
    put("rx", rx);
    put("tx", tx);
    put("tcp", one("node_sockstat_TCP_inuse"));
    put("conntrack", one("node_nf_conntrack_entries"));

    let mut mounts: BTreeMap<String, Value> = BTreeMap::new();
    for (k, size) in series(m, "node_filesystem_size_bytes") {
        let (dev, mount) = (label(k, "device").to_string(), label(k, "mountpoint"));
        let left = one(&k.replace("_size_", "_avail_"));
        // One device mounted in many places, as btrfs subvolumes are, is one filesystem under its shortest name.
        if mounts
            .get(&dev)
            .is_none_or(|d| d["mount"].as_str().is_some_and(|o| o.len() > mount.len()))
        {
            mounts.insert(dev, json!({"mount": mount, "used": 100.0 * (1.0 - left / size), "size": size, "free": left}));
        }
    }
    let mut disks: Vec<Value> = mounts.into_values().collect();
    disks.sort_by(|a, b| a["mount"].as_str().cmp(&b["mount"].as_str()));
    for d in &disks {
        put(
            &format!("disk:{}", d["mount"].as_str().unwrap_or("")),
            d["used"].as_f64().unwrap_or(f64::NAN),
        );
    }
    let fullest = put(
        "disk",
        disks
            .iter()
            .filter_map(|d| d["used"].as_f64())
            .fold(f64::NAN, f64::max),
    );

    let mut temps = Vec::new();
    for (k, v) in series(m, "node_hwmon_temp_celsius") {
        let Some((_, _, what)) = SENSORS
            .iter()
            .find(|(chip, sensor, _)| label(k, "chip") == *chip && label(k, "sensor") == *sensor)
        else {
            continue;
        };
        let what = if what.is_empty() {
            label(k, "device")
        } else {
            what
        };
        put(&format!("temp:{what}"), v);
        temps.push(json!({"name": what, "celsius": v}));
    }
    if m.contains_key("gpu_busy_percent") {
        put("gpu", one("gpu_busy_percent"));
        put("vram", one("gpu_vram_used_bytes"));
        put("watts", one("gpu_power_watts"));
    }

    for d in &disks {
        let (mount, used) = (
            d["mount"].as_str().unwrap_or(""),
            d["used"].as_f64().unwrap_or(0.0),
        );
        if used > 90.0 {
            r.bad(
                name,
                &format!("disk {mount}"),
                format!("{mount} is {used:.0}% full"),
            );
        }
    }
    if percent > 90.0 {
        r.bad(name, "memory", format!("memory is {percent:.0}% used"));
    }

    let states: BTreeMap<&str, &str> = series(m, "node_systemd_unit_state")
        .filter(|(_, v)| *v == 1.0)
        .map(|(k, _)| (label(k, "name"), label(k, "state")))
        .collect();
    let day = json!({"when": "rises", "within": 86_400});
    let mut rules = Map::new();
    let mut rising = |rule: &Value, key: &str, v: f64| {
        broken(
            rule,
            v,
            now,
            &old["rules"][key],
            rules.entry(key).or_insert(Value::Null),
        )
    };
    for (k, v) in series(m, "node_btrfs_device_errors_total") {
        if rising(&day, k, v) {
            r.bad(
                name,
                k,
                format!(
                    "btrfs counts new {} on device {}",
                    label(k, "type"),
                    label(k, "device")
                ),
            );
        }
    }
    let mut drives = Vec::new();
    for (k, ok) in series(m, "smart_ok") {
        let d = label(k, "device");
        let one = |what: &str| one(&format!("smart_{what}{{device=\"{d}\"}}"));
        if ok != 1.0
            || one("critical_warning") > 0.0
            || one("used_percent") >= 90.0
            || rising(&day, &format!("media {d}"), one("media_errors"))
        {
            r.bad(
                name,
                &format!("drive {d}"),
                format!("the drive {d} is failing"),
            );
        }
        drives.push(json!({"device": d, "healthy": ok == 1.0, "worn": one("used_percent"), "celsius": one("celsius")}));
    }

    // Once may be chance.
    let twice = json!({"when": "rises", "within": 86_400, "limit": 1});
    for (k, n) in series(m, "node_systemd_service_restart_total") {
        if rising(&twice, k, n) {
            let u = label(k, "name");
            r.bad(
                name,
                &format!("{u} restarts"),
                format!("systemd restarted {u} more than once in 24 hours"),
            );
        }
    }

    let (mut failed, mut units) = (Map::new(), Vec::new());
    let mut names: Vec<&str> = series(m, "unit_cpu_seconds_total")
        .map(|(k, _)| label(k, "name"))
        .collect();
    names.extend(
        states
            .keys()
            .filter(|n| !names.contains(n))
            .copied()
            .collect::<Vec<_>>(),
    );
    for u in names {
        let mem = one(&format!("unit_memory_anon_bytes{{name=\"{u}\"}}"))
            + one(&format!("unit_memory_swap_bytes{{name=\"{u}\"}}"));
        let cpu = 100.0
            * rate(
                &format!("cpu:{u}"),
                one(&format!("unit_cpu_seconds_total{{name=\"{u}\"}}")),
            );
        // A running unit gets a graph if it is watched or holds 4 MiB. A run-* unit gets none, because its name never comes back.
        if !u.starts_with("run-") && (mem > 4e6 || states.contains_key(u) && mem.is_finite()) {
            r.values.insert(format!("{name}/{u}.mem"), mem as f32);
            r.values.insert(format!("{name}/{u}.cpu"), cpu as f32);
        }
        let state = states.get(u).copied().unwrap_or("active");
        let start = one(&format!("unit_started_seconds{{name=\"{u}\"}}"));
        if state == "failed" {
            r.bad(name, u, format!("{u} has failed"));
            failed.insert(u.into(), json!(start));
        } else if let Some(at) = old["failed"][u]
            .as_f64()
            .filter(|at| start.is_nan() || start <= *at || state == "activating")
        {
            // A deploy resets the state; only a run that ends well settles it.
            r.bad(name, u, format!("{u} has failed and not run since"));
            failed.insert(u.into(), json!(at));
        }
        if !STATES.contains(&state) {
            r.bad(name, u, format!("systemd cannot start {u}: {state}"));
        }
        units.push(json!({"name": u, "state": state, "watched": states.contains_key(u), "mem": mem, "cpu": cpu, "since": start}));
    }
    // systemd forgets a unit that nothing refers to, and then says nothing about it.
    for (u, at) in old["failed"].as_object().into_iter().flatten() {
        if !units.iter().any(|x: &Value| x["name"] == json!(u)) {
            r.bad(name, u, format!("{u} has failed and not run since"));
            failed.insert(u.clone(), at.clone());
        }
    }
    let timers: Vec<Value> = series(m, "node_systemd_timer_last_trigger_seconds")
        .map(|(k, last)| {
            let t = label(k, "name");
            if t.starts_with("restic-backups-") && last > 0.0 && now as f64 - last > 36.0 * 3600.0 {
                r.bad(
                    name,
                    t,
                    format!("{t} last ran {:.0} hours ago", (now as f64 - last) / 3600.0),
                );
            }
            json!({"name": t, "last": last})
        })
        .collect();

    let boot = one("node_boot_time_seconds");
    let system = series(m, "nixos_system").next().map(|(k, _)| {
        label(k, "path")
            .trim_start_matches("/nix/store/")
            .to_string()
    });
    if old["boot"].as_f64().is_some_and(|b| boot > b + 60.0) {
        r.event(name, "boot", "started again".into());
    }
    if let (Some(s), Some(was)) = (&system, old["system"].as_str())
        && s != was
    {
        r.event(
            name,
            "deploy",
            format!(
                "switched to {}",
                s.split_once('-')
                    .map(|x| x.0)
                    .unwrap_or(s)
                    .chars()
                    .take(8)
                    .collect::<String>()
            ),
        );
    }
    for (k, v) in [
        ("at", json!(now)),
        ("boot", json!(boot)),
        ("system", json!(system)),
        ("failed", Value::Object(failed)),
        ("rules", Value::Object(rules)),
    ] {
        counters.insert(k.into(), v);
    }
    r.next["counters"][name] = Value::Object(counters);
    let release = m
        .keys()
        .find(|k| k.starts_with("node_uname_info"))
        .map(|k| label(k, "release").to_string());
    json!({"name": name, "up": true, "release": release, "system": system, "reboot": one("nixos_reboot_needed") == 1.0, "boot": boot, "uptime": now as f64 - boot, "cpu": cpu, "cores": cores, "load": one("node_load1"),
        "mem": percent, "total": total, "used": used, "swap": swap, "disk": fullest, "disks": disks, "rx": rx, "tx": tx, "write": write, "temps": temps, "gpu": m.get("gpu_busy_percent"), "drives": drives, "units": units, "timers": timers})
}
