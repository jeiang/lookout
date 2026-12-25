//! One collection: every machine and check in parallel, then one row, the new log lines, the alerts and one state file.

use crate::metrics::{self, broken, one_value, parse};
use crate::{COMPLETE, Res, alert, check, host, http, logs, plain, ring};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const TIMEOUT: Duration = Duration::from_secs(8);
const CHECK_EVERY: u64 = 5;
const AWAY: &str = "its machine does not answer";

/// What one collection finds out on its way.
pub struct Round {
    pub now: u64,
    /// What the last collection left for this one, and what this one leaves for the next.
    pub memory: Value,
    pub next: Value,
    pub values: BTreeMap<String, f32>,
    problems: Vec<Value>,
    events: Vec<Value>,
}

impl Round {
    /// The key says which problem it is, because the words may change from minute to minute.
    pub fn bad(&mut self, place: &str, key: &str, what: String) {
        let key = format!("{place} {key}");
        if !self.problems.iter().any(|p| p["key"] == json!(key)) {
            self.problems
                .push(json!({"key": key, "host": place, "what": what}));
        }
    }

    pub fn event(&mut self, place: &str, kind: &str, what: String) {
        self.events
            .push(json!({"from": self.now, "host": place, "kind": kind, "what": what}));
    }
}

pub fn config(path: &str) -> Res<(Value, PathBuf)> {
    let cfg: Value = serde_json::from_slice(&fs::read(path)?)?;
    let dir = PathBuf::from(cfg["dir"].as_str().ok_or("dir is missing")?);
    Ok((cfg, dir))
}

fn load(path: &Path) -> Value {
    fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_else(|| json!({}))
}

fn store(path: &Path, v: &Value) -> Res<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, serde_json::to_vec(v)?)?;
    Ok(fs::rename(&tmp, path)?)
}

fn text(b: Vec<u8>) -> String {
    String::from_utf8_lossy(&b).into_owned()
}

fn pairs(v: &Value) -> Vec<(String, Value)> {
    v.as_object()
        .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default()
}

fn each<T: Send>(
    items: &[(String, Value)],
    f: impl Fn(&str, &Value) -> T + Sync,
) -> Vec<(String, T)> {
    std::thread::scope(|s| {
        let jobs: Vec<_> = items
            .iter()
            .map(|(k, v)| (k.clone(), s.spawn(|| f(k, v))))
            .collect();
        jobs.into_iter()
            .map(|(k, j)| (k, j.join().expect("a worker panicked")))
            .collect()
    })
}

pub fn run(path: &str) -> Res<()> {
    let (cfg, dir) = config(path)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let (memory, before) = (
        load(&dir.join("memory.json")),
        load(&dir.join("state.json")),
    );
    let mut r = Round {
        now,
        next: memory.clone(),
        memory,
        values: BTreeMap::new(),
        problems: Vec::new(),
        events: Vec::new(),
    };

    let cursors = r.memory["cursor"].clone();
    let answers = each(&pairs(&cfg["hosts"]), |name, h| {
        let addr = h["address"].as_str().unwrap_or("");
        let metrics = http::get(addr, "/metrics", TIMEOUT)
            .map(|b| parse(&text(b)))
            .and_then(|m| {
                if m.contains_key(COMPLETE) {
                    Ok(m)
                } else {
                    Err("the answer is cut off".into())
                }
            });
        let cursor = cursors[name]
            .as_str()
            .unwrap_or("")
            .replace(';', "%3B")
            .replace('=', "%3D");
        // Whoever does not answer once is not asked twice.
        let journal = metrics.is_ok().then(|| {
            http::get(
                addr,
                &format!("/journal?after={cursor}"),
                Duration::from_secs(20),
            )
            .map(text)
        });
        (metrics, journal)
    });
    let mut hosts = Vec::new();
    for (name, (found, journal)) in answers {
        if let Some(Err(e)) = journal.map(|j| keep(&dir, &name, &j?, &mut r)) {
            r.bad(
                &name,
                "journal",
                format!("sends no log lines: {}", plain(&e)),
            );
        }
        let mut h = match found {
            Ok(m) => host::host(&name, &m, &mut r),
            Err(e) => {
                r.bad(&name, "down", "does not answer".into());
                json!({"name": name, "up": false, "error": plain(&e)})
            }
        };
        h["note"] = cfg["hosts"][&name]["note"].clone();
        h["address"] = json!(cfg["hosts"][&name]["address"].as_str().map(machine));
        hosts.push(h);
    }
    let cut_off = hosts.len() > 2 && hosts.iter().filter(|h| up(h)).count() <= 1;
    // That a machine is down says it all: what runs on it is not asked, and gets no line of its own.
    let down: Vec<&str> = hosts
        .iter()
        .filter(|h| !up(h))
        .filter_map(|h| cfg["hosts"][h["name"].as_str()?]["address"].as_str())
        .map(machine)
        .collect();
    let on_it = |url: &Value| url.as_str().is_some_and(|u| down.contains(&machine(u)));
    let back = before["hosts"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|o| !up(o) && hosts.iter().any(|h| up(h) && h["name"] == o["name"]));

    let (mut watched, mut graphs, mut mute) = (Vec::new(), Vec::new(), Vec::new());
    for (name, answer) in each(&pairs(&cfg["metrics"]), |_, s| {
        if on_it(&s["url"]) {
            Err(AWAY.into())
        } else {
            http::metrics(s["url"].as_str().unwrap_or(""), TIMEOUT).map(|b| parse(&text(b)))
        }
    }) {
        let m = match answer {
            Ok(m) if !m.is_empty() => m,
            other => {
                if !on_it(&cfg["metrics"][&name]["url"]) {
                    r.bad(
                        &name,
                        "metrics",
                        format!(
                            "gives no metrics{}",
                            other
                                .err()
                                .map(|e| format!(": {}", plain(&e)))
                                .unwrap_or_default()
                        ),
                    );
                }
                mute.push(json!(format!("{name} metrics")));
                mute.extend(
                    pairs(&cfg["metrics"][&name]["rules"])
                        .iter()
                        .map(|(rule, _)| json!(format!("{name} {rule}"))),
                );
                Default::default()
            }
        };
        let service = &cfg["metrics"][&name];
        for (rule, spec) in pairs(&service["rules"])
            .into_iter()
            .filter(|_| !m.is_empty())
        {
            let key = format!("{name}: {rule}");
            let when = spec["when"].as_str().unwrap_or("rises");
            let take = |k: &Value| k.as_str().map(|k| one_value(&m, k, when));
            let value =
                take(&spec["metric"]).unwrap_or(f64::NAN) / take(&spec["of"]).unwrap_or(1.0);
            let bad = broken(
                &spec,
                value,
                now,
                &r.memory["rules"][&key],
                &mut r.next["rules"][&key],
            );
            if bad {
                r.bad(&name, &rule, rule.clone());
            }
            watched.push(json!({"service": name, "rule": rule, "value": value, "ok": !bad}));
        }
        for (id, g) in pairs(&service["graphs"]) {
            let mut series = Vec::new();
            for (s, v) in metrics::graph(
                &m,
                &g,
                now,
                &r.memory["graphs"][&name][&id],
                r.next["graphs"][&name].take_map(&id),
            ) {
                series.push(s.clone());
                r.values.insert(format!("{name}.{id}.{s}"), v as f32);
            }
            graphs.push(json!({"service": name, "id": id, "title": g["title"], "unit": g["unit"], "stack": g["stack"], "room": g["room"], "series": series}));
        }
    }

    let dns: Map<String, Value> = each(&pairs(&cfg["blocky"]), |_, addr| {
        if on_it(addr) {
            None
        } else {
            http::get(addr.as_str().unwrap_or(""), "/api/stats", TIMEOUT)
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        }
    })
    .into_iter()
    .map(|(name, v)| {
        let v = v.unwrap_or_else(|| {
            if !on_it(&cfg["blocky"][&name]) {
                r.bad(&name, "blocky", "Blocky gives no statistics".into());
            }
            Value::Null
        });
        (name, v)
    })
    .collect();

    let mut checks: Vec<Value> =
        if before["checks"].is_null() || (back || now / 60 % CHECK_EVERY == 0) && !cut_off {
            let old = |name: &str| {
                before["checks"]
                    .as_array()
                    .and_then(|l| l.iter().find(|c| c["name"] == json!(name)))
                    .cloned()
                    .unwrap_or_default()
            };
            let ask = each(&pairs(&cfg["checks"]), |name, c| {
                if on_it(&c["url"]) {
                    Value::Null
                } else {
                    check::check(c, &old(name), now)
                }
            });
            ask.into_iter()
                .map(|(name, mut v)| {
                    v["name"] = json!(name);
                    v["url"] = cfg["checks"][&name]["url"].clone();
                    v
                })
                .collect()
        } else {
            before["checks"].as_array().cloned().unwrap_or_default()
        };
    for c in checks.iter_mut().filter(|c| on_it(&c["url"])) {
        // A registry is asked again as soon as it is back, although its answers are good for a day.
        (c["ok"], c["note"], c["asked"]) = (json!(false), json!(AWAY), Value::Null);
    }
    for c in &checks {
        let name = c["name"].as_str().unwrap_or("");
        r.values.insert(
            format!("check.{name}.up"),
            if c["ok"] == json!(true) { 100.0 } else { 0.0 },
        );
        if on_it(&c["url"]) {
            mute.push(json!(format!("{name} check")));
        } else if c["ok"] != json!(true) {
            r.bad(
                name,
                "check",
                c["note"].as_str().unwrap_or("fails").to_string(),
            );
        } else if let Some(ms) = c["ms"].as_f64() {
            r.values.insert(format!("check.{name}"), ms as f32);
        }
        for (key, thing, least) in [
            ("cert_days", "certificate", 10),
            ("domain_days", "domain", 30),
        ] {
            if c[key].as_i64().is_some_and(|d| d < least) {
                r.bad(name, thing, format!("the {thing} ends in {} days", c[key]));
            }
        }
    }

    let cols = columns(&dir, &r.values)?;
    if cols.len() < r.values.len() {
        r.bad(
            "lookout",
            "columns",
            format!("no room for {} new series", r.values.len() - cols.len()),
        );
    }
    ring::push(
        &dir,
        now,
        &cols.iter().map(|(name, c)| (*c, r.values[name])).collect(),
    )?;
    for (name, h) in pairs(&cfg["hosts"]) {
        let (Some(limit), Some(col)) = (h["max_cpu"].as_f64(), cols.get(&format!("{name}.cpu")))
        else {
            continue;
        };
        let mean = ring::mean(&dir, now, 6 * 3600, *col)?;
        if mean > limit {
            r.bad(
                &name,
                "cpu",
                format!("{mean:.0}% CPU over the last 6 hours"),
            );
        }
    }

    silence(&mut r, &hosts, &mute, cut_off, &before);
    settle(&cfg, &dir, &mut r, &before);
    alert::record(&dir, &r.events)?;
    store(&dir.join("memory.json"), &r.next)?;
    // Which machine a service or a check is on, if its address is one of theirs.
    let on: Map<String, Value> = pairs(&cfg["metrics"])
        .into_iter()
        .chain(pairs(&cfg["checks"]))
        .filter_map(|(name, c)| {
            let at = machine(c["url"].as_str()?);
            let host = hosts.iter().find(|h| h["address"] == json!(at))?;
            Some((name, host["name"].clone()))
        })
        .collect();
    let state = json!({"now": now, "after": cfg["alerts"]["after"], "on": on, "hosts": hosts, "checks": checks, "dns": dns, "watched": watched, "graphs": graphs, "problems": r.problems});
    store(&dir.join("state.json"), &state)?;
    if now / 60 % CHECK_EVERY == 0 && !unheard(&cfg, &r.problems, now) {
        alert::ping(&cfg);
    }
    if now / 60 % (24 * 60) == 7 * 60 || !dir.join("logs").exists() {
        logs::tidy(&dir, now, cfg["log_days"].as_u64().unwrap_or(35))?;
    }
    Ok(())
}

/// Stores a machine's new log lines and counts them. Without the closing cursor the answer is cut off, and the same lines
/// come again next time.
fn keep(dir: &Path, name: &str, answer: &str, r: &mut Round) -> Res<()> {
    let answer = answer.trim_end();
    let (lines, cursor) = answer
        .rsplit_once("#cursor ")
        .or(answer.strip_suffix("#cursor").map(|l| (l, "")))
        .ok_or("the answer is cut off")?;
    logs::append(dir, name, lines)?;
    r.next["cursor"][name] = json!(cursor);
    let of = |what: fn(&str) -> bool| {
        lines
            .lines()
            .filter(|l| l.split('\t').nth(2).is_some_and(what))
            .count() as f32
    };
    for (kind, n) in [
        ("errors", of(|p| p < "4")),
        ("warnings", of(|p| p == "4")),
        ("lines", of(|p| p > "4")),
    ] {
        r.values.insert(format!("{name}.log.{kind}"), n);
    }
    Ok(())
}

fn up(host: &Value) -> bool {
    host["up"] == json!(true)
}

/// The machine in "172.17.0.2:9110" or "http://172.17.0.2:9000/health".
fn machine(url: &str) -> &str {
    let host = url
        .split_once("://")
        .map_or(url, |x| x.1)
        .split('/')
        .next()
        .unwrap_or("");
    host.rsplit_once(':').map_or(host, |x| x.0)
}

/// What gives no answer keeps the problems it had, because nothing newer is known about it. If hardly a machine answers,
/// the trouble is here, and one line says so.
fn silence(r: &mut Round, hosts: &[Value], mute: &[Value], cut_off: bool, before: &Value) {
    let here = |p: &Value| hosts.iter().any(|h| up(h) && h["name"] == p["host"]);
    if cut_off {
        let away = hosts.iter().filter(|h| !up(h)).count();
        r.problems.retain(here);
        r.bad(
            "lookout",
            "cut off",
            format!(
                "{away} of {} machines do not answer, so the trouble is probably here",
                hosts.len()
            ),
        );
    }
    for p in before["problems"].as_array().into_iter().flatten() {
        let quiet = if cut_off {
            !here(p)
        } else {
            mute.contains(&p["key"]) || hosts.iter().any(|h| !up(h) && h["name"] == p["host"])
        };
        if quiet && !r.problems.iter().any(|q| q["key"] == p["key"]) {
            r.problems.push(p.clone());
        }
    }
}

/// Gives each problem its age, tells Discord what is old enough or over, and writes the ended ones into the history.
fn settle(cfg: &Value, dir: &Path, r: &mut Round, before: &Value) {
    let now = r.now;
    let was: Vec<Value> = before["problems"].as_array().cloned().unwrap_or_default();
    let after = cfg["alerts"]["after"].as_u64().unwrap_or(300);
    for p in &mut r.problems {
        let old = was.iter().find(|o| o["key"] == p["key"]);
        p["since"] = old.map(|o| o["since"].clone()).unwrap_or(json!(now));
        p["sent"] = old.map(|o| o["sent"].clone()).unwrap_or(json!(false));
    }
    let mut over: Vec<Value> = r.memory["over"].as_array().cloned().unwrap_or_default();
    for mut o in was
        .into_iter()
        .filter(|o| !r.problems.iter().any(|p| p["key"] == o["key"]))
    {
        r.events.push(json!({"from": o["since"], "to": now, "host": o["host"], "kind": "problem", "what": o["what"]}));
        o["to"] = json!(now);
        if o["sent"] == json!(true) {
            over.push(o);
        }
    }
    // The collection runs at the fifth second of a minute, give or take one.
    let due: Vec<usize> = (0..r.problems.len())
        .filter(|i| {
            r.problems[*i]["sent"] != json!(true)
                && now + 5 >= r.problems[*i]["since"].as_u64().unwrap_or(now) + after
        })
        .collect();
    if !(due.is_empty() && over.is_empty()) {
        let new: Vec<&Value> = due.iter().map(|i| &r.problems[*i]).collect();
        if alert::discord(cfg, dir, &new, &over.iter().collect::<Vec<_>>()) {
            for i in due {
                r.problems[i]["sent"] = json!(true);
            }
            over.clear();
        }
    }
    // What Discord did not take is tried again next minute, for a day.
    over.retain(|o| o["to"].as_u64().is_some_and(|t| t + 86_400 > now));
    r.next["over"] = json!(over);
}

/// When Discord takes nothing for an hour, healthchecks.io has to raise the alarm, and it does when the calls to it stop.
fn unheard(cfg: &Value, problems: &[Value], now: u64) -> bool {
    let long = cfg["alerts"]["after"].as_u64().unwrap_or(300) + 3600;
    problems
        .iter()
        .any(|p| p["sent"] != json!(true) && p["since"].as_u64().is_some_and(|s| now > s + long))
}

trait TakeMap {
    fn take_map(&mut self, key: &str) -> &mut Map<String, Value>;
}

impl TakeMap for Value {
    fn take_map(&mut self, key: &str) -> &mut Map<String, Value> {
        if !self[key].is_object() {
            self[key] = json!({});
        }
        self[key].as_object_mut().expect("just made")
    }
}

/// Every series keeps its column for good, so old rows stay readable.
fn columns(dir: &Path, values: &BTreeMap<String, f32>) -> Res<BTreeMap<String, usize>> {
    let path = dir.join("columns.json");
    let mut cols = load(&path);
    let map = cols.as_object_mut().ok_or("columns.json is no object")?;
    let known = map.len();
    let mut out = BTreeMap::new();
    for name in values.keys() {
        let n = map.len();
        let col = match map.get(name).and_then(Value::as_u64) {
            Some(c) => c as usize,
            None if n < ring::COLUMNS => {
                map.insert(name.clone(), json!(n));
                n
            }
            None => continue,
        };
        out.insert(name.clone(), col);
    }
    if map.len() != known {
        store(&path, &cols)?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round(now: u64) -> Round {
        Round {
            now,
            memory: json!({}),
            next: json!({}),
            values: BTreeMap::new(),
            problems: Vec::new(),
            events: Vec::new(),
        }
    }

    #[test]
    fn one_cause_gives_one_line() {
        let hosts = |alda| {
            [("zantark", true), ("alda", alda), ("vida", false)]
                .map(|(name, up)| json!({"name": name, "up": up}))
        };
        let before = json!({"problems": [{"key": "vida x", "host": "vida", "what": "x has failed"}, {"key": "blocky rule", "host": "blocky", "what": "a rule is broken"}, {"key": "blocky check", "host": "blocky", "what": "answers again"}, {"key": "zantark y", "host": "zantark", "what": "is over by now"}]});
        let said = |alda, cut_off| {
            let mut r = round(1000);
            r.bad("vida", "down", "does not answer".into());
            r.bad("zantark", "z", "z has failed".into());
            silence(
                &mut r,
                &hosts(alda),
                &[json!("blocky rule")],
                cut_off,
                &before,
            );
            r.problems
                .iter()
                .map(|p| p["what"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            said(true, false),
            [
                "does not answer",
                "z has failed",
                "x has failed",
                "a rule is broken"
            ],
            "what is on vida keeps what it had"
        );
        assert_eq!(
            said(false, true),
            [
                "z has failed",
                "2 of 3 machines do not answer, so the trouble is probably here",
                "x has failed",
                "a rule is broken",
                "answers again"
            ],
            "nothing is known, so nothing is over"
        );
    }

    #[test]
    fn a_service_is_on_its_machine() {
        for url in [
            "172.17.0.2:9110",
            "http://172.17.0.2:9000/health",
            "dns://172.17.0.2:553/name",
            "tcp://172.17.0.2:80",
        ] {
            assert_eq!(machine(url), "172.17.0.2");
        }
        assert_eq!(
            (machine("https://jeiang.dev"), machine("[2a01::1]:9110")),
            ("jeiang.dev", "[2a01::1]")
        );
    }

    #[test]
    fn a_problem_keeps_its_age_when_its_words_change() {
        let dir = std::env::temp_dir().join(format!("lookout-settle-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let cfg = json!({"alerts": {"after": 300}});
        let mut r = round(1000);
        r.bad("vida", "memory", "memory is 93% used".into());
        r.bad("vida", "memory", "said twice".into());
        settle(&cfg, &dir, &mut r, &json!({}));
        assert_eq!(
            (
                r.problems.len(),
                &r.problems[0]["since"],
                &r.problems[0]["sent"]
            ),
            (1, &json!(1000), &json!(false))
        );
        let before = json!({"problems": r.problems});
        let mut r = round(1060);
        r.bad("vida", "memory", "memory is 94% used".into());
        settle(&cfg, &dir, &mut r, &before);
        assert_eq!(r.problems[0]["since"], json!(1000));
        assert_eq!(
            (
                unheard(&cfg, &r.problems, 1360),
                unheard(&cfg, &r.problems, 1000 + 3901)
            ),
            (false, true)
        );
        // Gone: into the history, but nobody was told, so nobody hears of the end.
        let before = json!({"problems": r.problems});
        let mut r = round(1120);
        settle(&cfg, &dir, &mut r, &before);
        assert_eq!(
            (r.events.len(), &r.events[0]["to"], &r.next["over"]),
            (1, &json!(1120), &json!([]))
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
