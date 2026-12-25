//! Reaching things from outside: web pages, ports and names.

use crate::{Res, http, plain, time};
use serde_json::{Value, json};
use std::io::Write;
use std::net::UdpSocket;
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const TIMEOUT: Duration = Duration::from_secs(8);

/// An A query over UDP, as every client of Blocky sends it.
fn resolve(server: &str, name: &str) -> Res<()> {
    let mut q = vec![0x4c, 0x4f, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for l in name.split('.') {
        q.push(l.len() as u8);
        q.extend_from_slice(l.as_bytes());
    }
    q.extend_from_slice(&[0, 0, 1, 0, 1]);
    let s = UdpSocket::bind("0.0.0.0:0")?;
    s.set_read_timeout(Some(TIMEOUT / 2))?;
    s.connect(if server.contains(':') {
        server.to_string()
    } else {
        format!("{server}:53")
    })?;
    let mut b = [0u8; 1500];
    let mut ask = || s.send(&q).and_then(|_| s.recv(&mut b));
    // One lost packet is no trouble.
    let n = ask().or_else(|_| ask())?;
    match b[3] & 15 {
        _ if n < 12 || b[..2] != q[..2] => Err("a strange answer".into()),
        0 if b[7] > 0 => Ok(()),
        0 => Err("no address in the answer".into()),
        code => Err(format!("DNS error {code}").into()),
    }
}

/// The old answer matters only to a domain.
pub fn check(c: &Value, old: &Value, now: u64) -> Value {
    let url = c["url"].as_str().unwrap_or("");
    if url.starts_with("whois://") || url.starts_with("rdap://") {
        return domain(url, old, now);
    }
    let start = Instant::now();
    let direct = if let Some(addr) = url.strip_prefix("tcp://") {
        http::connect(addr, TIMEOUT).map(|_| ())
    } else if let Some((server, name)) = url.strip_prefix("dns://").and_then(|r| r.split_once('/'))
    {
        resolve(server, name)
    } else {
        return fetch(c);
    };
    let note = direct.err().map(|e| plain(&e)).unwrap_or_default();
    json!({"ok": note.is_empty(), "note": note, "ms": start.elapsed().as_secs_f64() * 1000.0})
}

/// When a domain runs out, as its registry says. Registries turn away who asks often, so an answer is good for a day.
fn domain(url: &str, old: &Value, now: u64) -> Value {
    let age = old["asked"].as_u64().map(|t| now.saturating_sub(t));
    if age.is_some_and(|a| a < 86_400) {
        return old.clone();
    }
    let text = match url.strip_prefix("whois://").and_then(|r| r.split_once('/')) {
        Some((server, name)) => whois(server, name).unwrap_or_default(),
        None => Command::new("curl")
            .args(["-sSL", "-m", "15"])
            .arg(url.replacen("rdap", "https", 1))
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default(),
    };
    match runs_out(&text, now) {
        Some(days) => json!({"ok": true, "note": "", "asked": now, "domain_days": days}),
        // A registry out of order for a while is not our problem.
        None if age.is_some_and(|a| a < 7 * 86_400) => old.clone(),
        None => json!({"ok": false, "note": "the registry does not say when the domain ends"}),
    }
}

fn whois(server: &str, name: &str) -> Res<String> {
    let mut s = http::connect((server, 43), TIMEOUT)?;
    s.write_all(format!("{name}\r\n").as_bytes())?;
    Ok(String::from_utf8_lossy(&http::read_all(&mut s, TIMEOUT)?).into_owned())
}

/// "Registry Expiry Date: 2028-09-30T..." in WHOIS, "eventAction":"expiration","eventDate":"2027-11-16T..." in RDAP.
fn runs_out(text: &str, now: u64) -> Option<i64> {
    let day = regex::Regex::new(r"(?i)expir[^0-9]{1,40}(\d{4}-\d\d-\d\d)")
        .ok()?
        .captures(text)?;
    Some((time::at(&day[1], now)? as i64 - now as i64) / 86_400)
}

/// curl does the DNS, TLS and certificate work.
fn fetch(c: &Value) -> Value {
    let mark = "\n@lookout@";
    let out = Command::new("curl")
        .args([
            "-sS",
            "-m",
            "15",
            "-A",
            "lookout",
            "-w",
            &format!("{mark}%{{http_code}} %{{time_total}}\n%{{certs}}"),
        ])
        .arg(c["url"].as_str().unwrap_or(""))
        .output();
    let Ok(out) = out else {
        return json!({"ok": false, "note": "curl does not start"});
    };
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let all = text(&out.stdout);
    let Some((body, rest)) = all.rsplit_once(mark) else {
        return json!({"ok": false, "note": plain(&text(&out.stderr).into())});
    };
    let mut first = rest.lines().next().unwrap_or("").split(' ');
    let (code, ms) = (
        first
            .next()
            .and_then(|c| c.parse::<u64>().ok())
            .unwrap_or(0),
        first
            .next()
            .and_then(|t| t.parse::<f64>().ok())
            .unwrap_or(0.0)
            * 1000.0,
    );
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let days = rest
        .lines()
        .find_map(|l| l.strip_prefix("Expire date:"))
        .and_then(|d| date(d, now))
        .map(|end| (end as i64 - now as i64) / 86_400);
    let want = c["status"].as_u64();
    let note = if !out.status.success() {
        plain(&text(&out.stderr).into())
    } else if want.is_some_and(|w| w != code) {
        format!("answers {code}")
    } else if c["body"].as_str().is_some_and(|b| !body.contains(b)) {
        "the page lacks the expected text".into()
    } else if days.is_none() && c["url"].as_str().is_some_and(|u| u.starts_with("https:")) {
        "curl does not say when the certificate ends".into()
    } else {
        String::new()
    };
    json!({"ok": note.is_empty(), "note": note, "code": code, "ms": ms, "cert_days": days})
}

/// "Dec 24 18:00:00 2026 GMT" or "2026-12-24 18:00:00 GMT", as curl's TLS libraries print it.
fn date(s: &str, now: u64) -> Option<u64> {
    let w: Vec<&str> = s.split_whitespace().collect();
    if w.first()?.contains('-') {
        return time::at(&format!("{}T{}", w[0], w.get(1)?), now);
    }
    let m = "JanFebMarAprMayJunJulAugSepOctNovDec".find(w[0])? / 3 + 1;
    time::at(
        &format!("{}-{m}-{}T{}", w.get(3)?, w.get(1)?, w.get(2)?),
        now,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_registry_says_when_a_domain_ends() {
        let now = 1_798_135_200;
        assert_eq!(
            runs_out(
                "Updated Date: 2026-01-01T00:00:00Z\r\nRegistry Expiry Date: 2027-01-03T23:59:59.0Z\r\n",
                now
            ),
            Some(9)
        );
        assert_eq!(
            runs_out(
                r#"{"eventAction":"registration","eventDate":"2024-11-16T01:20:35Z"},{"eventAction":"expiration","eventDate":"2027-01-03T01:20:35.475Z"}"#,
                now
            ),
            Some(9)
        );
        assert_eq!(runs_out("No match for \"X\"", now), None);
    }

    #[test]
    fn both_spellings_of_a_date() {
        let t = 1_798_135_200;
        assert_eq!(
            (
                date("Dec 24 18:00:00 2026 GMT", 0),
                date("2026-12-24 18:00:00 GMT", 0),
                date("Dec  4 18:00:00 2026 GMT", 0)
            ),
            (Some(t), Some(t), Some(t - 20 * 86_400))
        );
    }
}
