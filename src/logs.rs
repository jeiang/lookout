//! Logs: one file per machine and day, made of zstd frames, one frame per collection. A finished day is packed into one
//! strong frame. Searching reads the newest day first and stops when it has enough.

use crate::Res;
use crate::time::{DAY, iso, span};
use std::cmp::Reverse;
use std::collections::{HashMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};

/// One line per entry: no tab or line break may remain in a field.
/// Stands for a line end inside a message, because a line is one entry. Nothing else is changed, so a search meets what was logged.
pub const LINE_END: &str = "\x0b";

pub fn clean(s: &str) -> String {
    s.replace('\n', LINE_END).replace(['\t', '\r', '\0'], " ")
}

pub fn append(dir: &Path, host: &str, lines: &str) -> Res<()> {
    let base = dir.join("logs").join(host);
    fs::create_dir_all(&base)?;
    let mut start = 0;
    let mut day = None;
    let flush = |day: Option<u64>, part: &str| -> Res<()> {
        let Some(day) = day.filter(|_| !part.is_empty()) else {
            return Ok(());
        };
        let frame = zstd::encode_all(part.as_bytes(), 3)?;
        Ok(OpenOptions::new()
            .create(true)
            .append(true)
            .open(base.join(format!("{day}.zst")))?
            .write_all(&frame)?)
    };
    let mut at = 0;
    for line in lines.split_inclusive('\n') {
        let d = line
            .split('\t')
            .next()
            .and_then(|t| t.parse::<u64>().ok())
            .map(|t| t / 1_000_000 / DAY);
        if d.is_some() && d != day {
            flush(day, &lines[start..at])?;
            (start, day) = (at, d);
        }
        at += line.len();
    }
    flush(day, &lines[start..at])
}

/// Packs days that are over and drops the ones past their time.
pub fn tidy(dir: &Path, now: u64, keep_days: u64) -> Res<()> {
    let today = now / DAY;
    for host in fs::read_dir(dir.join("logs"))
        .into_iter()
        .flatten()
        .flatten()
    {
        for f in fs::read_dir(host.path())?.flatten() {
            let path = f.path();
            let name = f.file_name().into_string().unwrap_or_default();
            let Some(day) = name.split('.').next().and_then(|d| d.parse::<u64>().ok()) else {
                continue;
            };
            if day + keep_days < today {
                fs::remove_file(&path)?;
            } else if name.ends_with(".zst") && day + 1 < today {
                let tmp = path.with_extension("tmp");
                let mut enc = zstd::Encoder::new(File::create(&tmp)?, 15)?;
                std::io::copy(&mut zstd::Decoder::new(File::open(&path)?)?, &mut enc)?;
                enc.finish()?.sync_all()?;
                fs::rename(&tmp, path.with_extension("pack"))?;
                fs::remove_file(&path)?;
            }
        }
    }
    Ok(())
}

pub struct Query {
    pub text: regex::bytes::Regex,
    pub host: String,
    pub unit: String,
    pub from: u64,
    pub to: u64,
    pub prio: u8,
    pub limit: usize,
}

pub struct Hit {
    /// Microseconds since 1970.
    pub time: u64,
    pub host: String,
    pub unit: String,
    pub prio: u8,
    pub message: String,
}

/// What lines are counted by.
pub enum Key {
    Host,
    Unit,
    Prio,
    Match,
    Message,
    Span(u64),
}

impl Key {
    pub fn new(s: &str) -> Option<Key> {
        Some(match s {
            "host" => Key::Host,
            "unit" => Key::Unit,
            "prio" => Key::Prio,
            "match" => Key::Match,
            "message" => Key::Message,
            _ => Key::Span(span(s).filter(|s| *s >= 60)?),
        })
    }
}

struct Line<'a> {
    time: u64,
    unit: &'a [u8],
    prio: u8,
    message: &'a [u8],
}

type Files = Vec<(u64, String, PathBuf)>;

/// The files a query touches, newest day first.
fn files(dir: &Path, q: &Query) -> Res<Files> {
    let mut files: Files = Vec::new();
    for host in fs::read_dir(dir.join("logs"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = host.file_name().into_string().unwrap_or_default();
        if !q.host.is_empty() && !q.host.split(',').any(|h| h == name) {
            continue;
        }
        for f in fs::read_dir(host.path())?.flatten() {
            let file = f.file_name().into_string().unwrap_or_default();
            if let Some(day) = file.split('.').next().and_then(|d| d.parse::<u64>().ok())
                && !file.ends_with(".tmp")
                && (day + 1) * DAY > q.from
                && day * DAY <= q.to
            {
                files.push((day, name.clone(), f.path()));
            }
        }
    }
    files.sort_by_key(|f| Reverse(f.0));
    Ok(files)
}

/// One worker per machine for the files of a day.
fn each<T: Send>(
    files: &[(u64, String, PathBuf)],
    work: impl Fn(&str, &Path) -> Res<T> + Sync,
) -> Res<Vec<T>> {
    std::thread::scope(|s| {
        let jobs: Vec<_> = files.iter().map(|f| s.spawn(|| work(&f.1, &f.2))).collect();
        jobs.into_iter()
            .map(|j| j.join().unwrap_or_else(|_| Err("a scan failed".into())))
            .collect()
    })
}

/// Newest first, at most the limit. Also the bytes read.
pub fn search(dir: &Path, q: &Query) -> Res<(Vec<Hit>, u64)> {
    let files = files(dir, q)?;
    let (mut found, mut read) = (Vec::new(), 0u64);
    for day in files.chunk_by(|a, b| a.0 == b.0) {
        if found.len() >= q.limit {
            break;
        }
        // A day is read whole, because its newest lines come last.
        let parts = each(day, |host, path| {
            let mut hits: VecDeque<Hit> = VecDeque::new();
            let n = scan(path, q, |l| {
                hits.push_back(Hit {
                    time: l.time,
                    host: host.into(),
                    unit: String::from_utf8_lossy(l.unit).into_owned(),
                    prio: l.prio,
                    message: String::from_utf8_lossy(l.message).into_owned(),
                });
                if hits.len() > q.limit {
                    hits.pop_front();
                }
            })?;
            Ok((hits, n))
        })?;
        let mut hits = Vec::new();
        for (h, n) in parts {
            hits.extend(h);
            read += n;
        }
        hits.sort_by_key(|h| Reverse(h.time));
        found.extend(hits);
    }
    found.truncate(q.limit);
    Ok((found, read))
}

/// How many lines there are of each kind, most first; then the total and the bytes read.
type Counts = (Vec<(Vec<String>, u64)>, u64, u64);

pub fn count(dir: &Path, q: &Query, keys: &[Key]) -> Res<Counts> {
    let (mut all, mut read): (HashMap<Vec<u8>, u64>, u64) = (HashMap::new(), 0);
    for day in files(dir, q)?.chunk_by(|a, b| a.0 == b.0) {
        for (part, n) in each(day, |host, path| {
            let (mut part, mut key): (HashMap<Vec<u8>, u64>, Vec<u8>) =
                (HashMap::new(), Vec::new());
            let n = scan(path, q, |l| {
                key.clear();
                for (i, k) in keys.iter().enumerate() {
                    if i > 0 {
                        key.push(b'\t');
                    }
                    match k {
                        Key::Host => key.extend_from_slice(host.as_bytes()),
                        Key::Unit => key.extend_from_slice(l.unit),
                        Key::Prio => key.push(b'0' + l.prio),
                        Key::Message => key.extend_from_slice(l.message),
                        Key::Match => key.extend_from_slice(
                            q.text
                                .captures(l.message)
                                .and_then(|c| c.get(1))
                                .map(|m| m.as_bytes())
                                .unwrap_or(b""),
                        ),
                        Key::Span(s) => {
                            key.extend_from_slice(iso(l.time / 1_000_000 / s * s).as_bytes())
                        }
                    }
                }
                match part.get_mut(&key) {
                    Some(n) => *n += 1,
                    None => _ = part.insert(key.clone(), 1),
                }
            })?;
            Ok((part, n))
        })? {
            read += n;
            for (k, n) in part {
                *all.entry(k).or_default() += n;
            }
        }
    }
    let total = all.values().sum();
    let mut out: Vec<(Vec<String>, u64)> = all
        .into_iter()
        .map(|(k, n)| {
            (
                String::from_utf8_lossy(&k)
                    .split('\t')
                    .map(String::from)
                    .collect(),
                n,
            )
        })
        .collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out.truncate(q.limit);
    Ok((out, total, read))
}

fn scan(path: &Path, q: &Query, mut hit: impl FnMut(Line)) -> Res<u64> {
    let mut input = zstd::Decoder::new(BufReader::new(File::open(path)?))?;
    let mut buf = vec![0u8; 1 << 20];
    let (mut have, mut read) = (0, 0u64);
    loop {
        if have == buf.len() {
            buf.resize(buf.len() * 2, 0);
        }
        let n = match input.read(&mut buf[have..]) {
            Ok(n) => n,
            // A frame that is still being written ends early; what came before it is good.
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => 0,
            Err(e) => return Err(e.into()),
        };
        read += n as u64;
        have += n;
        let end = buf[..have]
            .iter()
            .rposition(|b| *b == b'\n')
            .map(|p| p + 1)
            .unwrap_or(0);
        let block = &buf[..end];
        let mut at = 0;
        // The expression runs over the whole block; only a line that contains a match is taken apart.
        while at < end {
            let Some(m) = q.text.find_at(block, at) else {
                break;
            };
            let from = block[..m.start()]
                .iter()
                .rposition(|b| *b == b'\n')
                .map(|p| p + 1)
                .unwrap_or(0);
            let to = block[m.start()..]
                .iter()
                .position(|b| *b == b'\n')
                .map(|p| m.start() + p)
                .unwrap_or(end);
            let mut f = block[from..to].splitn(4, |b| *b == b'\t');
            let (t, unit, prio) = (
                f.next().unwrap_or(b""),
                f.next().unwrap_or(b""),
                f.next().unwrap_or(b"6"),
            );
            let time = std::str::from_utf8(t)
                .ok()
                .and_then(|t| t.parse::<u64>().ok())
                .unwrap_or(0);
            let message = from + t.len() + unit.len() + prio.len() + 3;
            if m.start() < message && !q.text.as_str().is_empty() && message < to {
                // The match lies in the fields before the message; look again from the message on.
                at = message;
                continue;
            }
            let prio = prio
                .first()
                .map(|p| p.wrapping_sub(b'0'))
                .filter(|p| *p < 8)
                .unwrap_or(6);
            let wanted = q.unit.is_empty()
                || q.unit.split(',').any(|u| {
                    unit == u.as_bytes() || unit.strip_suffix(b".service") == Some(u.as_bytes())
                });
            if wanted && prio <= q.prio && (q.from..=q.to).contains(&(time / 1_000_000)) {
                hit(Line {
                    time,
                    unit,
                    prio,
                    message: &block[message.min(to)..to],
                });
            }
            at = to + 1;
        }
        buf.copy_within(end..have, 0);
        have -= end;
        if n == 0 {
            return Ok(read);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_and_counts() {
        let dir = std::env::temp_dir().join(format!("lookout-logs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let t = 1_798_156_800_000_000u64;
        append(&dir, "vida", &format!("{}\tsshd.service\t6\tInvalid user root\n{}\tcaddy.service\t6\t{{\"status\":502}}\n", t - 3_600_000_000, t)).unwrap();
        append(
            &dir,
            "alda",
            &format!("{}\tcaddy.service\t3\t{{\"status\":200}} user\n", t + 1),
        )
        .unwrap();
        let q = |text: &str, unit: &str, prio: u8| Query {
            text: regex::bytes::Regex::new(text).unwrap(),
            host: String::new(),
            unit: unit.into(),
            from: 0,
            to: u64::MAX / 2_000_000,
            prio,
            limit: 10,
        };
        let hits = search(&dir, &q("user", "", 7)).unwrap().0;
        assert_eq!(
            hits.iter()
                .map(|h| (h.host.as_str(), h.unit.as_str(), h.message.as_str()))
                .collect::<Vec<_>>(),
            [
                ("alda", "caddy.service", "{\"status\":200} user"),
                ("vida", "sshd.service", "Invalid user root")
            ]
        );
        // The unit's own name is no match for the words.
        assert!(search(&dir, &q("caddy", "", 7)).unwrap().0.is_empty());
        assert_eq!(search(&dir, &q("", "caddy,sshd", 3)).unwrap().0.len(), 1);
        let (rows, total, _) =
            count(&dir, &q("status\":(\\d)", "", 7), &[Key::Match, Key::Host]).unwrap();
        assert_eq!(
            (rows, total),
            (
                vec![
                    (vec!["2".into(), "alda".into()], 1),
                    (vec!["5".into(), "vida".into()], 1)
                ],
                2
            )
        );
        let (rows, _, _) = count(&dir, &q("", "", 7), &[Key::Span(3600)]).unwrap();
        assert_eq!(
            rows,
            [
                (vec!["2026-12-25T00:00:00Z".to_string()], 2),
                (vec!["2026-12-24T23:00:00Z".to_string()], 1)
            ]
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
