//! Just enough HTTP/1: one request per connection, read from stdin, answered on stdout, and a GET for the collector.

use crate::Res;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::process::Command;
use std::time::{Duration, Instant};

pub struct Request {
    pub path: String,
    query: HashMap<String, String>,
}

impl Request {
    pub fn get(&self, key: &str) -> &str {
        self.query.get(key).map(String::as_str).unwrap_or("")
    }
}

const HEAD_MAX: usize = 16 * 1024;

pub fn read_request() -> Res<Request> {
    let mut head = Vec::new();
    let mut input = std::io::stdin().lock();
    let mut byte = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = input.read(&mut byte)?;
        if n == 0 || head.len() > HEAD_MAX {
            return Err("no complete request".into());
        }
        head.extend_from_slice(&byte[..n]);
    }
    let text = String::from_utf8_lossy(&head);
    let mut words = text.lines().next().unwrap_or("").split(' ');
    let (method, target) = (words.next().unwrap_or(""), words.next().unwrap_or("/"));
    if method != "GET" {
        reply(405, "text/plain", b"only GET\n")?;
        return Err("not a GET".into());
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let query = query
        .split('&')
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (k.to_string(), unescape(v)))
        .collect();
    Ok(Request {
        path: path.to_string(),
        query,
    })
}

fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' => match s
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
            {
                Some(c) => {
                    out.push(c);
                    i += 2;
                }
                None => out.push(b'%'),
            },
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn reply(status: u16, kind: &str, body: &[u8]) -> Res<()> {
    let mut out = std::io::stdout().lock();
    let word = if status == 200 { "OK" } else { "Error" };
    write!(
        out,
        "HTTP/1.1 {status} {word}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'self'; style-src 'self' 'unsafe-inline'\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    out.write_all(body)?;
    Ok(out.flush()?)
}

/// A service's numbers: "host:port/path", or an https address whose certificate need not fit the private address.
pub fn metrics(url: &str, timeout: Duration) -> Res<Vec<u8>> {
    if url.starts_with("https://") {
        let out = Command::new("curl")
            .args(["-sSk", "--fail", "-m", "8", url])
            .output()?;
        return if out.status.success() {
            Ok(out.stdout)
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().into())
        };
    }
    let (addr, path) = url.split_once('/').ok_or("the url is not host:port/path")?;
    get(addr, &format!("/{path}"), timeout)
}

/// Tries every address a name has, as a browser does.
pub fn connect(to: impl ToSocketAddrs, timeout: Duration) -> Res<TcpStream> {
    let mut last: Res<TcpStream> = Err("no address".into());
    for addr in to.to_socket_addrs()? {
        last = TcpStream::connect_timeout(&addr, timeout).map_err(Into::into);
        if last.is_ok() {
            break;
        }
    }
    let s = last?;
    s.set_read_timeout(Some(timeout))?;
    s.set_write_timeout(Some(timeout))?;
    Ok(s)
}

/// All that comes until the other side closes. The time is for the whole answer, however slowly it drips.
pub fn read_all(s: &mut TcpStream, timeout: Duration) -> Res<Vec<u8>> {
    let end = Instant::now() + timeout;
    let (mut all, mut part) = (Vec::new(), vec![0; 1 << 16]);
    loop {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::Error::from(std::io::ErrorKind::TimedOut).into());
        }
        s.set_read_timeout(Some(left))?;
        match s.read(&mut part)? {
            0 => return Ok(all),
            n => all.extend_from_slice(&part[..n]),
        }
    }
}

/// GET over plain HTTP/1.0, so the body ends where the connection does.
pub fn get(host: &str, path: &str, timeout: Duration) -> Res<Vec<u8>> {
    let mut s = connect(host, timeout)?;
    write!(
        s,
        "GET {path} HTTP/1.0\r\nHost: {host}\r\nUser-Agent: lookout\r\n\r\n"
    )?;
    let mut all = read_all(&mut s, timeout)?;
    let end = all
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("no HTTP answer")?;
    let status = all.split(|b| *b == b' ').nth(1).unwrap_or(b"").to_vec();
    if status != b"200" {
        return Err(format!("HTTP {}", String::from_utf8_lossy(&status)).into());
    }
    Ok(all.split_off(end + 4))
}
