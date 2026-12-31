//! The page, and what agents, fleet-monitor and the page ask. Text by default, because most readers pay per word;
//! `as=json` for programs. Started by systemd for one connection.

use crate::time::{iso, span, words};
use crate::{Res, alert, collect, http, logs, ring, time};
use serde_json::{Map, Value, json};
use std::fmt::Write;
use std::fs;
use std::path::Path;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const HELP: &str = include_str!("help.txt");
const NAMES_MAX: usize = 400;

struct Ask<'a> {
    req: &'a http::Request,
    cfg: &'a Value,
    dir: &'a Path,
    now: u64,
    json: bool,
}

/// What the asker did wrong, in words they can act on.
struct Bad(String);

impl<E: std::fmt::Display> From<E> for Bad {
    fn from(e: E) -> Self {
        Bad(e.to_string())
    }
}

type Answer = Result<String, Bad>;

pub fn run(path: &str) -> Res<()> {
    let (cfg, dir) = collect::config(path)?;
    let req = http::read_request()?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let ask = Ask {
        req: &req,
        cfg: &cfg,
        dir: &dir,
        now,
        json: req.get("as") == "json",
    };
    let answer = match req.path.as_str() {
        "/" => return http::reply(200, "text/html; charset=utf-8", include_bytes!("page.html")),
        "/page.js" => {
            return http::reply(
                200,
                "text/javascript; charset=utf-8",
                include_bytes!("page.js"),
            );
        }
        "/page.css" => {
            return http::reply(200, "text/css; charset=utf-8", include_bytes!("page.css"));
        }
        "/icon.svg" => {
            return http::reply(
                200,
                "image/svg+xml",
                include_str!("icon.svg")
                    .replace(
                        "#98bb6c",
                        if req.get("bad").is_empty() {
                            "#98bb6c"
                        } else {
                            "#ff5d62"
                        },
                    )
                    .as_bytes(),
            );
        }
        "/app.webmanifest" => {
            return http::reply(
                200,
                "application/manifest+json",
                include_bytes!("app.webmanifest"),
            );
        }
        "/api" | "/api/" | "/llms.txt" => {
            return http::reply(200, "text/plain; charset=utf-8", HELP.as_bytes());
        }
        "/api/now" => ask.now(),
        "/api/names" => ask.names(),
        "/api/stats" => ask.stats(),
        "/api/series" => ask.series(),
        "/api/logs" => ask.logs(),
        "/api/logs/count" => ask.count(),
        "/api/history" => ask.history(),
        _ => {
            return http::reply(
                404,
                "text/plain; charset=utf-8",
                b"no such page; GET /api explains what there is\n",
            );
        }
    };
    match answer {
        Ok(body) => http::reply(
            200,
            if ask.json {
                "application/json"
            } else {
                "text/plain; charset=utf-8"
            },
            body.as_bytes(),
        ),
        Err(Bad(why)) => http::reply(
            400,
            "text/plain; charset=utf-8",
            format!("{why}\nGET /api explains the parameters.\n").as_bytes(),
        ),
    }
}

/// `*` stands for any text.
fn fits(pattern: &str, name: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or("");
    let Some(mut rest) = name.strip_prefix(first) else {
        return false;
    };
    let mut parts = parts.peekable();
    if parts.peek().is_none() {
        return rest.is_empty();
    }
    while let Some(p) = parts.next() {
        if parts.peek().is_none() {
            return rest.ends_with(p);
        }
        let Some(i) = rest.find(p) else { return false };
        rest = &rest[i + p.len()..];
    }
    true
}

/// The unit a series is in, told by its name; a service's graphs say theirs in the configuration.
fn unit(cfg: &Value, name: &str) -> String {
    if name.starts_with("check.") {
        return if name.ends_with(".up") { "%" } else { "ms" }.into();
    }
    // A machine's name has no dot, a service's series may have a slash behind one.
    if let Some((host, u)) = name.split_once('/')
        && !host.contains('.')
    {
        return if u.ends_with(".mem") { "B" } else { "%" }.into();
    }
    let (first, rest) = name.split_once('.').unwrap_or((name, ""));
    if let Some(g) = rest
        .split_once('.')
        .and_then(|(g, _)| cfg["metrics"][first]["graphs"][g]["unit"].as_str())
    {
        return g.into();
    }
    let key = rest.split([':', '.']).next().unwrap_or("");
    match key {
        "cpu" | "mem" | "disk" | "waits" | "busy" | "gpu" => "%",
        "used" | "swap" | "ram" | "vram" => "B",
        "rx" | "tx" | "read" | "write" => "B/s",
        "reads" | "writes" => "/s",
        "temp" => "°C",
        "watts" => "W",
        "log" => "/min",
        _ => "",
    }
    .into()
}

/// Four digits are enough for a graph, and keep the answer short.
fn short(v: f64) -> f64 {
    if v == 0.0 || !v.is_finite() {
        return v;
    }
    let d = 10f64.powi(3 - v.abs().log10().floor() as i32);
    (v * d).round() / d
}

fn number(v: f64) -> Value {
    if v.is_nan() {
        Value::Null
    } else {
        json!(short(v))
    }
}

fn human(v: f64, unit: &str) -> String {
    if v.is_nan() {
        return "-".into();
    }
    if let Some(per) = unit.strip_prefix('B') {
        let (mut v, mut i) = (v, 0);
        while v.abs() >= 1024.0 && i < 4 {
            (v, i) = (v / 1024.0, i + 1);
        }
        return format!(
            "{} {}{per}",
            short((v * 10.0).round() / 10.0),
            ["B", "KiB", "MiB", "GiB", "TiB"][i]
        );
    }
    let v = short(if v.abs() >= 1.0 {
        (v * 100.0).round() / 100.0
    } else {
        v
    });
    if unit.is_empty() {
        v.to_string()
    } else {
        format!("{v} {unit}")
    }
}

impl Ask<'_> {
    fn file(&self, name: &str) -> Result<Value, Bad> {
        let b = fs::read(self.dir.join(name)).map_err(|_| {
            Bad(format!(
                "{name} is not there yet: nothing has been collected"
            ))
        })?;
        Ok(serde_json::from_slice(&b)?)
    }

    /// The stretch of time asked for: `range` back from now, or `from` and `to`.
    fn window(&self, usual: u64) -> Result<(u64, u64), Bad> {
        let at = |k: &str, or: u64| {
            match self.req.get(k) {
            "" => Ok(or),
            s => time::at(s, self.now).ok_or(Bad(format!("{k}={s} is no time: use a span like 6h, or 2026-12-24T18:00 (UTC), or epoch seconds"))),
        }
        };
        let range = match self.req.get("range") {
            "" => usual,
            s => span(s)
                .filter(|s| *s > 0)
                .ok_or(Bad(format!("range={s} is no span: use 90m, 6h, 7d, 1y")))?,
        };
        let to = at("to", self.now)?.min(self.now);
        let from = at("from", to.saturating_sub(range))?;
        if from >= to {
            Err(Bad("from lies after to".into()))
        } else {
            Ok((from, to))
        }
    }

    fn limit(&self, usual: usize, most: usize) -> Result<usize, Bad> {
        match self.req.get("limit") {
            "" => Ok(usual),
            s => s
                .parse::<usize>()
                .map(|n| n.clamp(1, most))
                .map_err(|_| Bad(format!("limit={s} is no number"))),
        }
    }

    /// The columns of the series asked for, in the order asked for.
    fn select(&self) -> Result<Vec<(String, usize)>, Bad> {
        let cols = self.file("columns.json")?;
        let all: Vec<(&String, usize)> = cols
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(k, v)| Some((k, v.as_u64()? as usize)))
            .collect();
        let wanted = self.req.get("names");
        if wanted.is_empty() {
            return Err(Bad("names is missing: a comma-separated list, * for any text, such as names=vida.cpu,*/garret*.mem".into()));
        }
        let mut out: Vec<(String, usize)> = Vec::new();
        for p in wanted.split(',').filter(|p| !p.is_empty()) {
            let hits: Vec<_> = all.iter().filter(|(n, _)| fits(p, n)).collect();
            if hits.is_empty() && !self.json {
                let word = p
                    .trim_matches('*')
                    .rsplit(['.', '/', '*'])
                    .next()
                    .unwrap_or("")
                    .to_lowercase();
                let near: Vec<&str> = all
                    .iter()
                    .filter(|(n, _)| !word.is_empty() && n.to_lowercase().contains(&word))
                    .map(|(n, _)| n.as_str())
                    .take(8)
                    .collect();
                return Err(Bad(format!(
                    "nothing is called {p}{}",
                    if near.is_empty() {
                        "; GET /api/names lists all".into()
                    } else {
                        format!("; close: {}", near.join(", "))
                    }
                )));
            }
            for (n, c) in hits {
                if !out.iter().any(|o| o.1 == *c) {
                    out.push(((*n).clone(), *c));
                }
            }
        }
        if out.len() > NAMES_MAX {
            Err(Bad(format!(
                "{} series are too many; the most is {NAMES_MAX}",
                out.len()
            )))
        } else {
            Ok(out)
        }
    }

    fn names(&self) -> Answer {
        let cols = self.file("columns.json")?;
        let pattern = self.req.get("names");
        let found: Vec<(&String, String)> = cols
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(k, _)| pattern.is_empty() || pattern.split(',').any(|p| fits(p, k)))
            .map(|(k, _)| (k, unit(self.cfg, k)))
            .collect();
        if self.json {
            return Ok(json!(
                found
                    .iter()
                    .map(|(k, u)| json!({"name": k, "unit": u}))
                    .collect::<Vec<_>>()
            )
            .to_string());
        }
        Ok(found
            .iter()
            .map(|(k, u)| {
                if u.is_empty() {
                    format!("{k}\n")
                } else {
                    format!("{k}\t{u}\n")
                }
            })
            .collect())
    }

    fn stats(&self) -> Answer {
        let (from, to) = self.window(86_400)?;
        let picked = self.select()?;
        let idx: Vec<usize> = picked.iter().map(|p| p.1).collect();
        let (_, step, rows) = ring::range(self.dir, from, to, self.now, u64::MAX, &idx)?;
        struct Line {
            name: String,
            v: [f64; 5],
            when: u64,
        }
        let first = from / step * step;
        let mut lines: Vec<Line> = Vec::new();
        for ((name, _), points) in picked.into_iter().zip(rows) {
            let mut avg: Vec<f64> = points.iter().map(|p| p.0).filter(|v| !v.is_nan()).collect();
            if avg.is_empty() {
                continue;
            }
            let last = points
                .iter()
                .rev()
                .take(3)
                .map(|p| p.0)
                .find(|v| !v.is_nan())
                .unwrap_or(f64::NAN);
            let (at, max) = points
                .iter()
                .enumerate()
                .filter(|(_, p)| !p.1.is_nan())
                .fold(
                    (0, f64::NEG_INFINITY),
                    |a, (i, p)| if p.1 > a.1 { (i, p.1) } else { a },
                );
            let mean = avg.iter().sum::<f64>() / avg.len() as f64;
            avg.sort_by(f64::total_cmp);
            let p95 = avg[((avg.len() - 1) as f64 * 0.95).round() as usize];
            lines.push(Line {
                name,
                v: [last, avg[0], mean, p95, max],
                when: first + at as u64 * step,
            });
        }
        let heads = ["last", "min", "avg", "p95", "max"];
        let sort = self.req.get("sort");
        if !sort.is_empty() {
            let k = heads
                .iter()
                .position(|h| *h == sort)
                .ok_or(Bad(format!("sort={sort} is none of {}", heads.join(", "))))?;
            lines.sort_by(|a, b| {
                b.v[k]
                    .total_cmp(&a.v[k])
                    .then(a.v[k].is_nan().cmp(&b.v[k].is_nan()))
            });
            lines.sort_by_key(|l| l.v[k].is_nan());
        }
        lines.truncate(self.limit(100, NAMES_MAX)?);
        if self.json {
            let row = |l: &Line| {
                let mut o: Map<String, Value> = heads
                    .iter()
                    .zip(l.v)
                    .map(|(h, v)| (h.to_string(), number(v)))
                    .collect();
                o.insert("name".into(), json!(l.name));
                o.insert("unit".into(), json!(unit(self.cfg, &l.name)));
                o.insert("max_at".into(), json!(l.when));
                Value::Object(o)
            };
            return Ok(json!({"from": from, "to": to, "step": step, "stats": lines.iter().map(row).collect::<Vec<_>>()}).to_string());
        }
        let mut out = format!(
            "{} to {}, one value per {}\nname\tlast\tmin\tavg\tp95\tmax\tmax at\n",
            iso(from),
            iso(to),
            every(step)
        );
        for l in &lines {
            let u = unit(self.cfg, &l.name);
            writeln!(
                out,
                "{}\t{}\t{}",
                l.name,
                l.v.map(|v| human(v, &u)).join("\t"),
                iso(l.when)
            )?;
        }
        Ok(out)
    }

    fn series(&self) -> Answer {
        let (from, to) = self.window(3 * 3600)?;
        let picked = self.select()?;
        let points = match self.req.get("points") {
            "" if self.json => 480,
            "" => 60,
            s => s
                .parse::<u64>()
                .map_err(|_| Bad(format!("points={s} is no number")))?
                .clamp(1, 2000),
        };
        let idx: Vec<usize> = picked.iter().map(|p| p.1).collect();
        let (first, step, rows) = ring::range(self.dir, from, to, self.now, points, &idx)?;
        if self.json {
            let max = !self.req.get("max").is_empty();
            let one = |r: &Vec<(f64, f64)>| {
                let mut o = json!({"avg": r.iter().map(|p| number(p.0)).collect::<Vec<_>>()});
                if max {
                    o["max"] = json!(r.iter().map(|p| number(p.1)).collect::<Vec<_>>());
                }
                o
            };
            let map: Map<String, Value> = picked
                .iter()
                .zip(&rows)
                .map(|((n, _), r)| (n.clone(), one(r)))
                .collect();
            return Ok(json!({"from": first, "step": step, "series": map}).to_string());
        }
        let units: Vec<String> = picked.iter().map(|(n, _)| unit(self.cfg, n)).collect();
        let mut out = format!("averages over {}\ntime", every(step));
        for (n, _) in &picked {
            write!(out, "\t{n}")?;
        }
        out.push('\n');
        for i in 0..rows.first().map(Vec::len).unwrap_or(0) {
            if rows.iter().all(|r| r[i].0.is_nan()) {
                continue;
            }
            out.push_str(&iso(first + i as u64 * step));
            for (r, u) in rows.iter().zip(&units) {
                write!(out, "\t{}", human(r[i].0, u))?;
            }
            out.push('\n');
        }
        Ok(out)
    }

    fn query(&self, usual: u64, most: usize) -> Result<logs::Query, Bad> {
        let (from, to) = self.window(usual)?;
        let q = self.req.get("q");
        // Upper case in the words makes the search exact.
        let text = regex::bytes::RegexBuilder::new(q)
            .case_insensitive(!q.chars().any(char::is_uppercase))
            .multi_line(true)
            .build()?;
        let prio = match self.req.get("prio") {
            "" => 7,
            "error" | "errors" => 3,
            "warning" | "warnings" => 4,
            s => s.parse().ok().filter(|p| *p < 8).ok_or(Bad(format!(
                "prio={s} is neither errors, warnings nor 0 to 7"
            )))?,
        };
        Ok(logs::Query {
            text,
            host: self.req.get("host").into(),
            unit: self.req.get("unit").into(),
            from,
            to,
            prio,
            limit: self.limit(100, most)?,
        })
    }

    fn logs(&self) -> Answer {
        let start = Instant::now();
        let q = self.query(3600, 10_000)?;
        let (hits, read) = logs::search(self.dir, &q)?;
        if self.json {
            let line = |h: &logs::Hit| json!({"time": h.time as f64 / 1e6, "host": h.host, "unit": h.unit, "prio": h.prio, "message": h.message.replace(logs::LINE_END, "\n")});
            return Ok(json!({"lines": hits.iter().map(line).collect::<Vec<_>>(), "read": read, "ms": start.elapsed().as_millis() as u64}).to_string());
        }
        let width: usize = self.req.get("width").parse().unwrap_or(400);
        let mut out = String::new();
        for h in &hits {
            let cut = h
                .message
                .char_indices()
                .nth(width)
                .map(|(i, _)| i)
                .unwrap_or(h.message.len());
            writeln!(
                out,
                "{}\t{}\t{}\t{}\t{}{}",
                iso(h.time / 1_000_000),
                h.host,
                h.unit,
                h.prio,
                h.message[..cut].replace(logs::LINE_END, " ⏎ "),
                if cut < h.message.len() { "…" } else { "" }
            )?;
        }
        writeln!(
            out,
            "#{} lines, newest first, {:.0} MB read in {} ms{}",
            hits.len(),
            read as f64 / 1e6,
            start.elapsed().as_millis(),
            if hits.len() == q.limit {
                "; there may be more, raise limit or narrow the search"
            } else {
                ""
            }
        )?;
        Ok(out)
    }

    fn count(&self) -> Answer {
        let start = Instant::now();
        let mut q = self.query(86_400, 10_000)?;
        q.limit = self.limit(30, 10_000)?;
        let by: Vec<&str> = match self.req.get("by") {
            "" => vec!["host", "unit"],
            s => s.split(',').collect(),
        };
        let keys = by
            .iter()
            .map(|b| {
                logs::Key::new(b).ok_or(Bad(format!(
                    "by={b} is none of host, unit, prio, match, message, or a span such as 1h"
                )))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if keys.iter().any(|k| matches!(k, logs::Key::Match)) && q.text.captures_len() < 2 {
            return Err(Bad(
                "by=match needs a group in q, such as q=status\":(\\d+)".into(),
            ));
        }
        let (counts, total, read) = logs::count(self.dir, &q, &keys)?;
        if self.json {
            let rows: Vec<Value> = counts
                .iter()
                .map(|(k, n)| json!({"by": k, "count": n}))
                .collect();
            return Ok(
                json!({"from": q.from, "to": q.to, "total": total, "counts": rows}).to_string(),
            );
        }
        let mut out = format!("count\t{}\n", by.join("\t"));
        for (k, n) in &counts {
            writeln!(out, "{n}\t{}", k.join("\t"))?;
        }
        writeln!(
            out,
            "#{total} lines in all, {} to {}, {:.0} MB read in {} ms",
            iso(q.from),
            iso(q.to),
            read as f64 / 1e6,
            start.elapsed().as_millis()
        )?;
        Ok(out)
    }

    fn history(&self) -> Answer {
        let (from, to) = self.window(7 * 86_400)?;
        let (host, kind) = (self.req.get("host"), self.req.get("kind"));
        let mut all = alert::history(self.dir, from, to);
        for p in self.file("state.json")?["problems"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if p["since"].as_u64() <= Some(to) {
                all.push(json!({"from": p["since"], "to": Value::Null, "host": p["host"], "kind": "problem", "what": p["what"]}));
            }
        }
        all.retain(|e| {
            (host.is_empty() || e["host"] == json!(host))
                && (kind.is_empty() || e["kind"] == json!(kind))
        });
        all.sort_by_key(|e| std::cmp::Reverse(e["from"].as_u64()));
        all.truncate(self.limit(200, 5000)?);
        if self.json {
            return Ok(json!(all).to_string());
        }
        let mut out = String::from("began\tlasted\thost\tkind\twhat\n");
        for e in &all {
            let (at, s) = (e["from"].as_u64().unwrap_or(0), |k: &str| {
                e[k].as_str().unwrap_or("").to_string()
            });
            let lasted = match (e["to"].as_u64(), s("kind").as_str()) {
                (Some(t), _) => words(t.saturating_sub(at)),
                (None, "problem") => "still open".into(),
                _ => String::new(),
            };
            writeln!(
                out,
                "{}\t{lasted}\t{}\t{}\t{}",
                iso(at),
                s("host"),
                s("kind"),
                s("what")
            )?;
        }
        Ok(out)
    }

    fn now(&self) -> Answer {
        let s = self.file("state.json")?;
        if self.json {
            return Ok(s.to_string());
        }
        let list = |k: &str| s[k].as_array().cloned().unwrap_or_default();
        let (hosts, checks, problems, watched) = (
            list("hosts"),
            list("checks"),
            list("problems"),
            list("watched"),
        );
        let at = s["now"].as_u64().unwrap_or(0);
        let ok = |v: &[Value]| v.iter().filter(|c| c["ok"] == json!(true)).count();
        let mut out = format!(
            "collected {}, {} ago\n",
            iso(at),
            words(self.now.saturating_sub(at))
        );
        writeln!(
            out,
            "{} of {} machines answer, {} of {} checks are good, {} of {} rules hold",
            hosts.iter().filter(|h| h["up"] == json!(true)).count(),
            hosts.len(),
            ok(&checks),
            checks.len(),
            ok(&watched),
            watched.len()
        )?;
        writeln!(
            out,
            "\nPROBLEMS{}",
            if problems.is_empty() {
                ": none"
            } else {
                "\nsince\tfor\twhere\twhat"
            }
        )?;
        for p in &problems {
            let since = p["since"].as_u64().unwrap_or(at);
            writeln!(
                out,
                "{}\t{}\t{}\t{}",
                iso(since),
                words(at.saturating_sub(since)),
                p["host"].as_str().unwrap_or(""),
                p["what"].as_str().unwrap_or("")
            )?;
        }
        writeln!(
            out,
            "\nMACHINES\nname\tcpu\tmemory\tswap\tfullest disk\treceived\tsent\tup for\tsystem\tbiggest units"
        )?;
        for h in &hosts {
            let n = |k: &str| h[k].as_f64().unwrap_or(f64::NAN);
            if h["up"] != json!(true) {
                writeln!(
                    out,
                    "{}\tdoes not answer: {}",
                    h["name"].as_str().unwrap_or(""),
                    h["error"].as_str().unwrap_or("")
                )?;
                continue;
            }
            let mut units: Vec<&Value> = h["units"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|u| u["mem"].is_f64())
                .collect();
            units.sort_by(|a, b| {
                b["mem"]
                    .as_f64()
                    .unwrap_or(0.0)
                    .total_cmp(&a["mem"].as_f64().unwrap_or(0.0))
            });
            let units: Vec<String> = units
                .iter()
                .take(4)
                .map(|u| {
                    format!(
                        "{} {}",
                        u["name"]
                            .as_str()
                            .unwrap_or("")
                            .trim_end_matches(".service"),
                        human(u["mem"].as_f64().unwrap_or(0.0), "B")
                    )
                })
                .collect();
            let system = h["system"]
                .as_str()
                .unwrap_or("")
                .chars()
                .take(8)
                .collect::<String>();
            writeln!(
                out,
                "{}\t{}\t{} of {}\t{}\t{}\t{}\t{}\t{}\t{system}{}\t{}",
                h["name"].as_str().unwrap_or(""),
                human(n("cpu"), "%"),
                human(n("used"), "B"),
                human(n("total"), "B"),
                human(n("swap"), "B"),
                human(n("disk"), "%"),
                human(n("rx"), "B/s"),
                human(n("tx"), "B/s"),
                words(n("uptime") as u64),
                if h["reboot"] == json!(true) {
                    ", needs a reboot"
                } else {
                    ""
                },
                units.join(", ")
            )?;
        }
        Ok(out)
    }
}

fn every(step: u64) -> String {
    if step.is_multiple_of(86_400) {
        format!("{} d", step / 86_400)
    } else if step.is_multiple_of(3600) {
        format!("{} h", step / 3600)
    } else {
        format!("{} min", step / 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns() {
        assert!(
            fits("vida.cpu", "vida.cpu")
                && fits("*.cpu", "vida.cpu")
                && fits("*", "x")
                && fits("*/garret*.mem", "peria/garret-pusher.service.mem")
        );
        assert!(
            !fits("vida.cpu", "vida.cpu.user")
                && !fits("*.cpu", "vida.cpu.user")
                && !fits("a*b*c", "abab")
                && !fits("", "x")
        );
    }

    #[test]
    fn numbers_for_people() {
        assert_eq!(
            (
                human(1.5 * 1024.0 * 1024.0, "B/s"),
                human(37.123_456, "%"),
                human(0.012_345_6, "ms"),
                human(f64::NAN, "B"),
                human(512.0, "B")
            ),
            (
                "1.5 MiB/s".into(),
                "37.12 %".into(),
                "0.01235 ms".into(),
                "-".into(),
                "512 B".into()
            )
        );
        assert_eq!(
            (short(123_456.0), short(-0.001_234_56), short(0.0)),
            (123_500.0, -0.001_235, 0.0)
        );
        let cfg = json!({"metrics": {"caddy": {"graphs": {"latency": {"unit": "ms"}}}}});
        assert_eq!(
            [
                "vida.disk:/nix",
                "vida.rx:wt0",
                "vida/caddy.service.mem",
                "caddy.latency.p95",
                "check.Website",
                "vida.load",
                "crowdsec.bans.http/probing"
            ]
            .map(|n| unit(&cfg, n)),
            ["%", "B/s", "B", "ms", "ms", "", ""]
        );
    }
    #[test]
    fn help_lists_every_api_route() {
        let source = include_str!("api.rs");
        let block = source
            .split("match req.path.as_str()")
            .nth(1)
            .unwrap_or("")
            .split("_ =>")
            .next()
            .unwrap_or("");
        let help = include_str!("help.txt");
        let missing: Vec<_> = block
            .split('"')
            .filter(|part| part.starts_with("/api") && !part.contains(' ') && !part.contains('?'))
            .filter(|route| !help.contains(*route))
            .collect();
        assert!(
            missing.is_empty(),
            "help.txt is missing API routes: {missing:?}"
        );
    }
}
