//! Graph data: three files of fixed size, one row per time step, one column per series.
//! A row is written whole, so a minute costs three writes of 8 KiB however many series there are.

use crate::Res;
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::os::unix::fs::FileExt;
use std::path::Path;

pub const COLUMNS: usize = 1024;

pub struct Level {
    pub name: &'static str,
    pub step: u64,
    pub rows: u64,
    /// Rows of the finer level that make one row here; 0 for the finest.
    pub from: u64,
}

/// A minute for 3 days, ten minutes for 92 days, two hours for 3 years.
pub const LEVELS: [Level; 3] = [
    Level {
        name: "1m",
        step: 60,
        rows: 3 * 24 * 60,
        from: 0,
    },
    Level {
        name: "10m",
        step: 600,
        rows: 92 * 24 * 6,
        from: 10,
    },
    Level {
        name: "2h",
        step: 7200,
        rows: 3 * 366 * 12,
        from: 12,
    },
];

/// Average and maximum per column; the finest level holds the same value twice.
const ROW: usize = 8 + COLUMNS * 8;

pub struct Row {
    pub avg: Vec<f32>,
    pub max: Vec<f32>,
}

pub fn open(dir: &Path, level: &Level) -> Res<File> {
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(format!("{}.ring", level.name)))?;
    let size = level.rows * ROW as u64;
    if f.metadata()?.len() != size {
        f.set_len(size)?;
    }
    Ok(f)
}

pub fn write(f: &File, level: &Level, slot: u64, row: &Row) -> Res<()> {
    let mut b = Vec::with_capacity(ROW);
    b.extend_from_slice(&slot.to_le_bytes());
    for i in 0..COLUMNS {
        b.extend_from_slice(&row.avg[i].to_le_bytes());
        b.extend_from_slice(&row.max[i].to_le_bytes());
    }
    Ok(f.write_all_at(&b, (slot % level.rows) * ROW as u64)?)
}

/// The row of that time step, unless the machine was off then or the ring has moved on.
pub fn read(f: &File, level: &Level, slot: u64, cols: &[usize]) -> Option<Vec<(f32, f32)>> {
    let at = (slot % level.rows) * ROW as u64;
    let mut head = [0u8; 8];
    f.read_exact_at(&mut head, at).ok()?;
    if u64::from_le_bytes(head) != slot {
        return None;
    }
    let mut b = vec![0u8; ROW - 8];
    f.read_exact_at(&mut b, at + 8).ok()?;
    let v = |i: usize| f32::from_le_bytes(b[i..i + 4].try_into().unwrap());
    Some(cols.iter().map(|c| (v(c * 8), v(c * 8 + 4))).collect())
}

/// When the first step begins, how long a step is, and the average and maximum in each step for each column.
type Steps = (u64, u64, Vec<Vec<(f64, f64)>>);

/// Each column between two times, in at most `points` steps, from the finest level that reaches back that far.
pub fn range(dir: &Path, from: u64, to: u64, now: u64, points: u64, cols: &[usize]) -> Res<Steps> {
    let level = LEVELS
        .iter()
        .find(|l| from + l.step * l.rows > now)
        .unwrap_or(&LEVELS[2]);
    let file = open(dir, level)?;
    let group = ((to - from) / level.step).div_ceil(points).max(1);
    // Steps begin at whole multiples, so that a graph does not change its shape while time goes on.
    let (first, last) = (from / level.step / group, to / level.step / group);
    let mut out = vec![Vec::with_capacity((last - first + 1) as usize); cols.len()];
    for g in first..=last {
        let mut acc = vec![(0f64, 0u32, f64::NAN); cols.len()];
        for slot in g * group..(g + 1) * group {
            for (a, (avg, max)) in acc
                .iter_mut()
                .zip(read(&file, level, slot, cols).unwrap_or_default())
            {
                if !avg.is_nan() {
                    *a = (a.0 + avg as f64, a.1 + 1, a.2.max(max as f64));
                }
            }
        }
        for (o, (sum, n, max)) in out.iter_mut().zip(acc) {
            o.push(if n == 0 {
                (f64::NAN, f64::NAN)
            } else {
                (sum / n as f64, max)
            });
        }
    }
    Ok((first * group * level.step, group * level.step, out))
}

/// The average of a column over the last seconds, or NaN before three quarters of them are there.
pub fn mean(dir: &Path, now: u64, seconds: u64, col: usize) -> Res<f64> {
    let level = &LEVELS[1];
    let (f, want) = (open(dir, level)?, seconds / level.step);
    let v: Vec<f64> = (0..want)
        .filter_map(|k| read(&f, level, (now / level.step).saturating_sub(k), &[col]))
        .map(|r| r[0].0 as f64)
        .filter(|v| !v.is_nan())
        .collect();
    Ok(if v.len() as u64 * 4 < want * 3 {
        f64::NAN
    } else {
        v.iter().sum::<f64>() / v.len() as f64
    })
}

/// Adds the minute to the finest level and completes the coarser rows it belongs to.
pub fn push(dir: &Path, now: u64, values: &BTreeMap<usize, f32>) -> Res<()> {
    let mut row = Row {
        avg: vec![f32::NAN; COLUMNS],
        max: vec![f32::NAN; COLUMNS],
    };
    for (c, v) in values {
        row.avg[*c] = *v;
        row.max[*c] = *v;
    }
    write(
        &open(dir, &LEVELS[0])?,
        &LEVELS[0],
        now / LEVELS[0].step,
        &row,
    )?;
    let all: Vec<usize> = (0..COLUMNS).collect();
    for i in 1..LEVELS.len() {
        let (fine, level) = (&LEVELS[i - 1], &LEVELS[i]);
        let slot = now / level.step;
        let src = open(dir, fine)?;
        let (mut sum, mut n, mut max) = (
            vec![0f64; COLUMNS],
            vec![0u32; COLUMNS],
            vec![f32::NAN; COLUMNS],
        );
        for k in 0..level.from {
            let Some(r) = read(&src, fine, slot * level.from + k, &all) else {
                continue;
            };
            for (c, (a, m)) in r.iter().enumerate() {
                if !a.is_nan() {
                    sum[c] += *a as f64;
                    n[c] += 1;
                    max[c] = max[c].max(*m);
                }
            }
        }
        let avg = (0..COLUMNS)
            .map(|c| {
                if n[c] == 0 {
                    f32::NAN
                } else {
                    (sum[c] / n[c] as f64) as f32
                }
            })
            .collect();
        write(&open(dir, level)?, level, slot, &Row { avg, max })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn six_hours_at_a_minute_each() {
        let dir = std::env::temp_dir().join(format!("lookout-ring-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let start = 1_800_000_000 / 7200 * 7200;
        for m in 0..390 {
            push(
                &dir,
                start + m * 60 + 5,
                &BTreeMap::from([(0, 40.0), (1, if m % 2 == 0 { 10.0 } else { 30.0 })]),
            )
            .unwrap();
            if m == 60 {
                assert!(
                    mean(&dir, start + m * 60 + 5, 6 * 3600, 0)
                        .unwrap()
                        .is_nan()
                );
            }
        }
        let now = start + 389 * 60 + 5;
        assert_eq!(mean(&dir, now, 6 * 3600, 0).unwrap(), 40.0);
        assert!((mean(&dir, now, 6 * 3600, 1).unwrap() - 20.0).abs() < 0.5);
        // The two-hour row keeps the average and the highest minute.
        let r = read(
            &open(&dir, &LEVELS[2]).unwrap(),
            &LEVELS[2],
            start / 7200 + 1,
            &[1, 2],
        )
        .unwrap();
        assert_eq!(r[0], (20.0, 30.0));
        assert!(r[1].0.is_nan());
        // Three hours in at most 18 steps; then the same from the coarse level, when a longer time is asked for.
        let (first, step, v) = range(&dir, now - 3 * 3600, now, now, 18, &[1]).unwrap();
        assert_eq!((first % step, step, v[0].len() <= 19), (0, 600, true));
        assert!(
            v[0].iter()
                .all(|p| (p.0 - 20.0).abs() < 0.01 && p.1 == 30.0 || p.0.is_nan())
        );
        assert_eq!(
            range(&dir, now - 5 * 86_400, now, now, u64::MAX, &[1])
                .unwrap()
                .1,
            600
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
