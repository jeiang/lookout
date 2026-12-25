//! What goes to Discord, and the history of problems, deploys and reboots.

use crate::{Res, time};
use serde_json::{Value, json};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

const LINES: usize = 20;

pub fn record(dir: &Path, events: &[Value]) -> Res<()> {
    if events.is_empty() {
        return Ok(());
    }
    let mut all = Vec::new();
    for e in events {
        serde_json::to_writer(&mut all, e)?;
        all.push(b'\n');
    }
    Ok(OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("history.jsonl"))?
        .write_all(&all)?)
}

/// The history that touches a stretch of time, oldest first.
pub fn history(dir: &Path, from: u64, to: u64) -> Vec<Value> {
    let text = std::fs::read_to_string(dir.join("history.jsonl")).unwrap_or_default();
    text.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|e| {
            e["from"].as_u64() <= Some(to) && e["to"].as_u64().or(e["from"].as_u64()) >= Some(from)
        })
        .collect()
}

/// The address is a secret, so curl gets it on its standard input: a command line can be read by every user.
fn curl(url: &str, args: &[&str]) -> Res<()> {
    let mut child = Command::new("curl")
        .args(["-sS", "-m", "15", "--fail", "-o", "/dev/null", "-K", "-"])
        .args(args)
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    writeln!(
        child.stdin.take().ok_or("no stdin")?,
        "url = \"{}\"",
        url.trim()
    )?;
    let out = child.wait_with_output()?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr)
            .trim()
            .replace(url.trim(), "…")
            .into())
    }
}

pub fn secret(cfg: &Value, key: &str) -> Option<String> {
    let address = std::fs::read_to_string(cfg["alerts"][key].as_str()?).unwrap_or_default();
    if address.trim().is_empty() {
        eprintln!("{key}: no address in it");
        return None;
    }
    Some(address)
}

/// Tells healthchecks.io that a collection went well; it raises the alarm when this stops.
pub fn ping(cfg: &Value) {
    if let Some(url) = secret(cfg, "ping_file")
        && let Err(e) = curl(&url, &[])
    {
        eprintln!("ping: {e}");
    }
}

fn embed(
    title: String,
    color: u32,
    link: &str,
    rows: &[&Value],
    end: impl Fn(&Value) -> String,
) -> Value {
    let mut text: Vec<String> = rows
        .iter()
        .take(LINES)
        .map(|p| {
            format!(
                "**{}** {} · {}",
                p["host"].as_str().unwrap_or("lookout"),
                p["what"]
                    .as_str()
                    .unwrap_or("")
                    .replace(['*', '_', '`'], " "),
                end(p)
            )
        })
        .collect();
    if rows.len() > LINES {
        text.push(format!("and {} more", rows.len() - LINES));
    }
    let mut e = json!({"title": title, "color": color, "description": text.join("\n").chars().take(4000).collect::<String>()});
    if !link.is_empty() {
        e["url"] = json!(link);
    }
    e
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// One message for everything that is due. True once Discord has taken it.
pub fn discord(cfg: &Value, tmp: &Path, new: &[&Value], ended: &[&Value]) -> bool {
    let Some(url) = secret(cfg, "webhook_file") else {
        return false;
    };
    let link = cfg["alerts"]["link"].as_str().unwrap_or("");
    let mut embeds = Vec::new();
    if !new.is_empty() {
        embeds.push(embed(
            count(new.len(), "problem", "problems"),
            0xE8_24_24,
            link,
            new,
            |p| format!("since <t:{0}:t>, <t:{0}:R>", p["since"]),
        ));
    }
    if !ended.is_empty() {
        embeds.push(embed(
            count(ended.len(), "problem is over", "problems are over"),
            0x98_BB_6C,
            link,
            ended,
            |p| {
                format!(
                    "lasted {}",
                    time::words(
                        p["to"]
                            .as_u64()
                            .unwrap_or(0)
                            .saturating_sub(p["since"].as_u64().unwrap_or(0))
                    )
                )
            },
        ));
    }
    // Text from logs and units must never ping anybody.
    let body = json!({"username": "lookout", "allowed_mentions": {"parse": []}, "embeds": embeds});
    let file = tmp.join("discord.json");
    let sent = std::fs::write(&file, body.to_string())
        .map_err(Into::into)
        .and_then(|_| {
            curl(
                &url,
                &[
                    "-H",
                    "Content-Type: application/json",
                    "--data-binary",
                    &format!("@{}", file.display()),
                ],
            )
        });
    let _ = std::fs::remove_file(&file);
    if let Err(e) = &sent {
        eprintln!("Discord: {e}");
    }
    sent.is_ok()
}
