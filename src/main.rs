//! lookout: one private page about a handful of machines, with nothing resident.
//!
//!   lookout agent UNITSTAT UNIT...  one connection on stdin/stdout: GET /metrics, GET /journal?after=CURSOR
//!   lookout collect CONFIG          run by a timer: asks every machine, adds one row and the new log lines, tells Discord
//!   lookout serve CONFIG            one connection on stdin/stdout: the page, and the API it and everybody else asks

mod alert;
mod api;
mod check;
mod collect;
mod host;
mod http;
mod logs;
mod metrics;
mod ring;
mod time;

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The last line of a machine's numbers. Without it something went wrong on the way.
pub const COMPLETE: &str = "agent_complete";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).map(String::as_str).unwrap_or("");
    let done = match arg(0) {
        "agent" => agent(&args[1..]),
        "collect" => collect::run(arg(1)),
        "serve" => api::run(arg(1)),
        _ => Err("usage: lookout agent UNITSTAT UNIT... | collect CONFIG | serve CONFIG".into()),
    };
    if let Err(e) = done {
        use std::io::ErrorKind::{BrokenPipe, ConnectionReset};
        // A browser that moves on leaves in the middle of an answer.
        if let Some(BrokenPipe | ConnectionReset) =
            e.downcast_ref::<std::io::Error>().map(std::io::Error::kind)
        {
            return;
        }
        eprintln!("lookout: {e}");
        std::process::exit(1);
    }
}

pub type Error = Box<dyn std::error::Error + Send + Sync>;
pub type Res<T> = Result<T, Error>;

/// An error for people: no number of the system or of curl, and a wait that took too long by its name.
pub fn plain(e: &Error) -> String {
    use std::io::ErrorKind::{TimedOut, WouldBlock};
    if let Some(TimedOut | WouldBlock) =
        e.downcast_ref::<std::io::Error>().map(std::io::Error::kind)
    {
        return "no answer".into();
    }
    let all = e.to_string();
    let said = all
        .strip_prefix("curl: (")
        .and_then(|r| r.split_once(") "))
        .map_or(all.as_str(), |(_, s)| s);
    said.split(" (os error")
        .next()
        .unwrap_or("")
        .trim()
        .to_string()
}

fn agent(args: &[String]) -> Res<()> {
    let req = http::read_request()?;
    match req.path.as_str() {
        // unitstat writes the whole HTTP answer itself; what needs root, such as SMART, comes from files a timer leaves.
        "/metrics" => {
            if !Command::new(&args[0])
                .args(&args[1..])
                .stdin(Stdio::null())
                .status()?
                .success()
            {
                return Err("unitstat failed".into());
            }
            for f in std::fs::read_dir("/run/lookout")
                .into_iter()
                .flatten()
                .flatten()
            {
                if f.path().extension().is_some_and(|e| e == "prom") {
                    std::io::stdout().write_all(&std::fs::read(f.path())?)?;
                }
            }
            Ok(writeln!(std::io::stdout(), "{COMPLETE} 1")?)
        }
        "/journal" => journal(req.get("after")),
        _ => http::reply(404, "text/plain", b"no such path\n"),
    }
}

/// New journal entries as "microseconds TAB unit TAB priority TAB message", then the cursor to ask from next time.
fn journal(after: &str) -> Res<()> {
    if !after
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '=' || c == ';')
    {
        return http::reply(400, "text/plain", b"bad cursor\n");
    }
    let mut cmd = Command::new("journalctl");
    cmd.args([
        "--no-pager",
        "--quiet",
        "--all",
        "-o",
        "json",
        "--output-fields=MESSAGE,PRIORITY,_SYSTEMD_UNIT,SYSLOG_IDENTIFIER,UNIT",
    ]);
    if after.is_empty() {
        cmd.args(["-n", "1000"]);
    } else {
        cmd.args(["-n", "+20000"])
            .arg(format!("--after-cursor={after}"));
    }
    let mut child = cmd.stdout(Stdio::piped()).spawn()?;
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    out.write_all(b"HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\n\r\n")?;
    let (mut cursor, start) = (after.to_string(), Instant::now());
    let mut late = false;
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line?) else {
            continue;
        };
        let s = |k: &str| v[k].as_str().unwrap_or("");
        // journald gives a message that is not UTF-8 as an array of bytes.
        let msg = match &v["MESSAGE"] {
            serde_json::Value::Array(b) => String::from_utf8_lossy(
                &b.iter()
                    .filter_map(|x| x.as_u64().map(|x| x as u8))
                    .collect::<Vec<_>>(),
            )
            .into_owned(),
            m => m.as_str().unwrap_or("").to_string(),
        };
        // What systemd says about a unit carries that unit in UNIT and itself as the sender.
        let unit = ["UNIT", "_SYSTEMD_UNIT", "SYSLOG_IDENTIFIER"]
            .iter()
            .map(|k| s(k))
            .find(|u| !u.is_empty())
            .unwrap_or("");
        let prio = if s("PRIORITY").is_empty() {
            "6"
        } else {
            s("PRIORITY")
        };
        writeln!(
            out,
            "{}\t{}\t{}\t{}",
            s("__REALTIME_TIMESTAMP"),
            logs::clean(unit),
            logs::clean(prio),
            logs::clean(&msg)
        )?;
        cursor = s("__CURSOR").to_string();
        // What is left comes with the next request, well before the collector stops waiting.
        late = start.elapsed() > Duration::from_secs(10);
        if late {
            child.kill()?;
            break;
        }
    }
    if !child.wait()?.success() && !late {
        return Err("journalctl failed".into());
    }
    writeln!(out, "#cursor {cursor}")?;
    Ok(out.flush()?)
}
