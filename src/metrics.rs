//! Prometheus text: reading it, and turning it into the series a graph needs.

use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

pub type Metrics = BTreeMap<String, f64>;

/// How far back a percentile looks: long enough to have some requests in it.
const WINDOW: u64 = 300;

pub fn parse(text: &str) -> Metrics {
    text.lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.rsplit_once(' '))
        .filter_map(|(k, v)| Some((k.to_string(), v.parse().ok()?)))
        .collect()
}

pub fn label<'a>(series: &'a str, key: &str) -> &'a str {
    let with = |lead: char| {
        series
            .find(&format!("{lead}{key}=\""))
            .map(|i| i + key.len() + 3)
    };
    let at = with('{').or_else(|| with(',')).unwrap_or(series.len());
    series[at..].split('"').next().unwrap_or("")
}

/// The series of one metric, by its whole name.
pub fn series<'a>(m: &'a Metrics, name: &'a str) -> impl Iterator<Item = (&'a str, f64)> {
    m.range(name.to_string()..)
        .take_while(move |(k, _)| k.starts_with(name))
        .filter(move |(k, _)| k.len() == name.len() || k.as_bytes()[name.len()] == b'{')
        .map(|(k, v)| (k.as_str(), *v))
}

fn matcher(v: &Value) -> Vec<(String, Regex)> {
    let one = |(k, r): (&String, &Value)| {
        Some((
            k.clone(),
            Regex::new(&format!("^(?:{})$", r.as_str()?)).ok()?,
        ))
    };
    v.as_object()
        .into_iter()
        .flatten()
        .filter_map(one)
        .collect()
}

/// A percentile the way Prometheus computes it: linear within the bucket it falls into.
fn quantile(q: f64, buckets: &[(f64, f64)]) -> f64 {
    let total = buckets.last().map(|b| b.1).unwrap_or(0.0);
    if total <= 0.0 {
        return f64::NAN;
    }
    let rank = q * total;
    let i = buckets
        .iter()
        .position(|b| b.1 >= rank)
        .unwrap_or(buckets.len() - 1);
    let (from, below) = if i == 0 { (0.0, 0.0) } else { buckets[i - 1] };
    let (to, upto) = buckets[i];
    // Beyond the last limit nothing is known but that limit.
    if to.is_infinite() || upto <= below {
        from
    } else {
        from + (to - from) * (rank - below) / (upto - below)
    }
}

/// Every series of one graph as (name, value). The state of counters lives in `old` and goes on in `next`.
pub fn graph(
    m: &Metrics,
    g: &Value,
    now: u64,
    old: &Value,
    next: &mut Map<String, Value>,
) -> Vec<(String, f64)> {
    let mut out = Vec::new();
    let mut add = |name: String, s: &Value, extra: Option<(&str, &str)>| {
        let wanted = matcher(&s["match"]);
        let fits = |k: &str| {
            extra.is_none_or(|(l, v)| label(k, l) == v)
                && wanted.iter().all(|(l, r)| r.is_match(label(k, l)))
        };
        let total = |metric: &str| {
            let v: Vec<f64> = series(m, metric)
                .filter(|(k, _)| fits(k))
                .map(|x| x.1)
                .collect();
            if v.is_empty() {
                f64::NAN
            } else {
                v.iter().sum()
            }
        };
        let metric = s["metric"].as_str().unwrap_or("");
        let how = s["as"].as_str().unwrap_or("value");
        let v = if let Some(q) = how.strip_prefix('p').and_then(|p| p.parse::<f64>().ok()) {
            let mut sum: BTreeMap<u64, (f64, f64)> = BTreeMap::new();
            for (k, v) in series(m, &format!("{metric}_bucket")).filter(|(k, _)| fits(k)) {
                let le: f64 = label(k, "le").parse().unwrap_or(f64::INFINITY);
                sum.entry(le.to_bits()).or_insert((le, 0.0)).1 += v;
            }
            let have: Vec<(f64, f64)> = sum.into_values().collect();
            let mut past: Vec<Value> = old[&name].as_array().cloned().unwrap_or_default();
            past.retain(|p| p[0].as_u64().is_some_and(|t| t + WINDOW + 90 > now));
            let first: Vec<f64> = past
                .first()
                .and_then(|p| p[1].as_array())
                .into_iter()
                .flatten()
                .filter_map(Value::as_f64)
                .collect();
            // A service that began again counts from zero.
            let reset = first.len() != have.len() || first.last() > have.last().map(|b| &b.1);
            let grown: Vec<(f64, f64)> = have
                .iter()
                .enumerate()
                .map(|(i, b)| (b.0, b.1 - if reset { 0.0 } else { first[i] }))
                .collect();
            let v = if past.is_empty() {
                f64::NAN
            } else {
                quantile(q / 100.0, &grown)
            };
            if reset {
                past.clear();
            }
            past.push(json!([now, have.iter().map(|b| b.1).collect::<Vec<_>>()]));
            next.insert(name.clone(), json!(past));
            v
        } else if how == "rate" {
            let v = total(metric);
            let (was, at) = (
                old[&name][1].as_f64().unwrap_or(f64::NAN),
                old[&name][0].as_u64().unwrap_or(now),
            );
            next.insert(name.clone(), json!([now, v]));
            if v >= was && now > at {
                (v - was) / (now - at) as f64
            } else {
                f64::NAN
            }
        } else {
            total(metric)
        };
        let of = s["of"].as_str().map(total).unwrap_or(1.0);
        out.push((name, v / of * s["times"].as_f64().unwrap_or(1.0)));
    };
    for (name, s) in g["series"].as_object().into_iter().flatten() {
        add(name.clone(), s, None);
    }
    // One series for each value of a label.
    if let Some(by) = g["by"]["label"].as_str() {
        let metric = g["by"]["metric"].as_str().unwrap_or("");
        let find = if g["by"]["as"].as_str().is_some_and(|h| h.starts_with('p')) {
            format!("{metric}_bucket")
        } else {
            metric.to_string()
        };
        let mut sums: BTreeMap<&str, f64> = BTreeMap::new();
        for (k, v) in series(m, &find) {
            *sums.entry(label(k, by)).or_default() += v;
        }
        let mut names: Vec<(&str, f64)> = sums.into_iter().filter(|(k, _)| !k.is_empty()).collect();
        names.sort_by(|a, b| b.1.total_cmp(&a.1));
        for (v, _) in names
            .into_iter()
            .take(g["by"]["max"].as_u64().unwrap_or(8) as usize)
        {
            add(v.replace([',', '*', ' '], "_"), &g["by"], Some((by, v)));
        }
    }
    out
}

/// One number for all series of a metric: the one that comes closest to breaking the rule, or the sum of a count.
/// `name{key="value"}` takes only the series with that label.
pub fn one_value(m: &Metrics, metric: &str, when: &str) -> f64 {
    let (name, labels) = metric.split_once('{').unwrap_or((metric, ""));
    let labels: Vec<&str> = labels.trim_end_matches('}').split(',').collect();
    let values = series(m, name)
        .filter(|(k, _)| labels.iter().all(|l| k.contains(l)))
        .map(|x| x.1);
    match when {
        "above" => values.fold(f64::NAN, f64::max),
        "below" | "older" => values.fold(f64::NAN, f64::min),
        // A count of nothing is often not there.
        _ => values.sum(),
    }
}

/// Whether a value breaks its rule. What a rule has to remember goes from `old` to `next`.
pub fn broken(rule: &Value, v: f64, now: u64, old: &Value, next: &mut Value) -> bool {
    let (limit, within) = (
        rule["limit"].as_f64().unwrap_or(0.0),
        rule["within"].as_u64().unwrap_or(3600),
    );
    let when = rule["when"].as_str().unwrap_or("rises");
    match when {
        "any" => v > limit,
        // A number that is missing must not look like one that is well.
        "older" => v.is_nan() || now as f64 - v > within as f64,
        "above" | "below" => {
            let over = v.is_nan()
                || if when == "above" {
                    v > limit
                } else {
                    v < limit
                };
            let since = old["since"].as_u64().unwrap_or(now);
            *next = if over {
                json!({"since": since})
            } else {
                Value::Null
            };
            over && now.saturating_sub(since) >= within
        }
        _ => {
            // When it went up and by how much, with the rises of a sixtieth of the time as one.
            let mut rises: Vec<(u64, f64)> =
                serde_json::from_value(old["rises"].clone()).unwrap_or_default();
            rises.retain(|r| r.0 + within > now);
            // A counter that went down began again at zero.
            let rise = old["v"]
                .as_f64()
                .map_or(0.0, |was| if v < was { v } else { v - was })
                .max(0.0);
            match rises.last_mut() {
                Some(last) if now.saturating_sub(last.0) < within / 60 => last.1 += rise,
                _ if rise > 0.0 => rises.push((now, rise)),
                _ => {}
            }
            let first = old["first"].as_u64().unwrap_or(now);
            *next = json!({"v": v, "rises": rises, "first": first});
            if when == "stalls" {
                rises.is_empty() && now.saturating_sub(first) > within
            } else {
                rises.iter().map(|r| r.1).sum::<f64>() > limit
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules() {
        let run = |rule: Value, seen: &[(u64, f64)]| {
            let mut old = Value::Null;
            seen.iter()
                .map(|(now, v)| {
                    let mut next = Value::Null;
                    let bad = broken(&rule, *v, *now, &old, &mut next);
                    old = next;
                    bad
                })
                .collect::<Vec<_>>()
        };
        let rises = json!({"when": "rises", "within": 100});
        // The first value is no rise; a rise stays for a while; a restart from zero counts only what came after it.
        assert_eq!(
            run(
                rises.clone(),
                &[(0, 5.0), (60, 5.0), (120, 6.0), (180, 6.0), (240, 6.0)]
            ),
            [false, false, true, true, false]
        );
        assert_eq!(
            run(rises, &[(0, 5.0), (60, 0.0), (120, 1.0)]),
            [false, false, true]
        );
        assert_eq!(
            run(
                json!({"when": "stalls", "within": 100}),
                &[(0, 1.0), (60, 1.0), (120, 1.0), (180, 2.0), (240, 2.0)]
            ),
            [false, false, true, false, false]
        );
        // The limit is for the whole time, not for one step.
        let few = json!({"when": "rises", "within": 100, "limit": 1});
        assert_eq!(
            run(
                few.clone(),
                &[
                    (0, 0.0),
                    (30, 1.0),
                    (60, 1.0),
                    (90, 2.0),
                    (120, 2.0),
                    (180, 2.0)
                ]
            ),
            [false, false, false, true, true, false]
        );
        assert_eq!(
            run(few, &[(0, 0.0), (30, 1.0), (200, 2.0)]),
            [false, false, false]
        );
        assert_eq!(
            run(
                json!({"when": "above", "limit": 0.9, "within": 0}),
                &[(0, 0.95), (60, 0.5)]
            ),
            [true, false]
        );
        // It has to last, and a number that is missing counts as over the limit.
        assert_eq!(
            run(
                json!({"when": "above", "limit": 0.9, "within": 100}),
                &[
                    (0, 0.95),
                    (60, 0.5),
                    (120, 0.95),
                    (180, f64::NAN),
                    (240, 0.95),
                    (300, 0.5)
                ]
            ),
            [false, false, false, false, true, false]
        );
        assert_eq!(
            run(json!({"when": "any"}), &[(0, 0.0), (60, 2.0), (120, 2.0)]),
            [false, true, true]
        );
        assert_eq!(
            run(
                json!({"when": "older", "within": 100}),
                &[(1000, 950.0), (1060, 950.0)]
            ),
            [false, true]
        );
    }

    #[test]
    fn totals_take_the_whole_name() {
        let m = parse("a_total{x=\"1\"} 2\na_total{x=\"2\"} 3\na_total_more 9\na 1\n");
        let v = |k: &str, when: &str| one_value(&m, k, when);
        assert_eq!(
            (v("a_total", "rises"), v("a", "rises"), v("b", "rises")),
            (5.0, 1.0, 0.0)
        );
        assert_eq!(
            (
                v("a_total", "above"),
                v("a_total", "older"),
                v("a_total{x=\"1\"}", "rises")
            ),
            (3.0, 2.0, 2.0)
        );
        assert!(v("b", "above").is_nan());
        assert_eq!((v("b", "any"), v("a_total", "any")), (0.0, 5.0));
        assert_eq!(
            (
                label("a{type=\"x\",response_type=\"y\"}", "type"),
                label("a{response_type=\"y\"}", "type")
            ),
            ("x", "")
        );
    }

    #[test]
    fn graphs_like_prometheus() {
        let text = |a: u32, b: u32, c: u32| {
            parse(&format!(
                "t_count{{code=\"200\"}} {c}\nt_count{{code=\"404\"}} {a}\nt_bucket{{le=\"0.1\"}} {a}\nt_bucket{{le=\"0.2\"}} {b}\nt_bucket{{le=\"+Inf\"}} {c}\n"
            ))
        };
        let g = json!({"series": {"ok": {"metric": "t_count", "as": "rate", "match": {"code": "2.."}}, "p50": {"metric": "t", "as": "p50", "times": 1000}}, "by": {"metric": "t_count", "label": "code", "as": "rate", "max": 1}});
        let mut first = Map::new();
        let v = graph(&text(0, 0, 0), &g, 1000, &Value::Null, &mut first);
        assert!(v.iter().all(|x| x.1.is_nan()));
        let mut second = Map::new();
        // 60 requests in 60 seconds, half of them below 0.1 s, all of them below 0.2 s.
        let v: BTreeMap<String, f64> = graph(
            &text(30, 60, 60),
            &g,
            1060,
            &Value::Object(first),
            &mut second,
        )
        .into_iter()
        .collect();
        assert_eq!((v["ok"], v["p50"].round(), v["200"]), (1.0, 100.0, 1.0));
        assert!(!v.contains_key("404"));
        // A restart: counted from zero, never negative.
        let v: BTreeMap<String, f64> = graph(
            &text(10, 10, 10),
            &g,
            1120,
            &Value::Object(second),
            &mut Map::new(),
        )
        .into_iter()
        .collect();
        assert!(v["ok"].is_nan() && v["p50"] > 0.0 && v["p50"] <= 100.0);
        assert_eq!(quantile(0.95, &[(0.1, 0.0), (f64::INFINITY, 5.0)]), 0.1);
    }
}
