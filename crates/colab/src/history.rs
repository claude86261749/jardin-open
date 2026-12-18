//! What is kept of Colab (SQLite), 90 days of it:
//!
//! - `colab_samples`: a sample per check (balance, rate, how many runtimes);
//! - `colab_runtimes`: every runtime seen, when it was first and last seen, when it ended, and
//!   the compute units it used: each drop of the balance between two checks, split evenly
//!   between the runtimes running at both (an estimate when there are several: Colab says
//!   nothing per runtime). A rise (units bought) isn't usage.
//! - `colab_meta`: the account's number among those signed in (`authuser`), for the account it
//!   was found for.
//!
//! The tables are the Python server's, so its history stays.

use chrono::{Local, LocalResult, NaiveTime, TimeZone, Timelike};
use jardin_store::{Db, Step, params, rusqlite};
use serde::{Deserialize, Serialize};

use crate::model::{DayUse, Info, Runtime, RuntimeRow, round3};

pub const KEEP_DAYS: f64 = 90.0;
const DAY: f64 = 86400.0;

const TABLES: &str = "
create table if not exists colab_samples(
  t real not null, balance real, rate real, runtimes integer);
create index if not exists colab_samples_t on colab_samples(t);
create table if not exists colab_meta(key text primary key, value text);
create table if not exists colab_runtimes(
  endpoint text primary key, variant text, accelerator text, shape text,
  first_seen real not null, last_seen real not null, ended real, units real not null default 0);
";

/// 1. The tables as the Python server made them.
const STEPS: &[Step] = &[Step::Sql(TABLES)];

pub fn migrate(db: &Db) -> anyhow::Result<()> {
    db.migrate("colab", STEPS)
}

/// The account's number, for the account it was found for (`{}` when not found).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Found {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authuser: Option<i64>,
}

pub fn load_found(db: &Db) -> Found {
    let text: Option<String> = db
        .with(|c| {
            c.query_row(
                "select value from colab_meta where key='authuser'",
                [],
                |r| r.get(0),
            )
            .map(Some)
            .or_else(|e| {
                if e == rusqlite::Error::QueryReturnedNoRows {
                    Ok(None)
                } else {
                    Err(e)
                }
            })
        })
        .ok()
        .flatten();
    text.and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn save_found(db: &Db, found: &Found) -> anyhow::Result<()> {
    db.exec(
        "insert into colab_meta(key, value) values('authuser', ?) on conflict(key) do update set value=excluded.value",
        [serde_json::to_string(found)?],
    )?;
    Ok(())
}

/// The last check's balance and rate.
pub fn last_sample(db: &Db) -> anyhow::Result<Option<(Option<f64>, Option<f64>)>> {
    db.with(|c| {
        match c.query_row(
            "select balance, rate from colab_samples order by t desc limit 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        ) {
            Ok(row) => Ok(Some(row)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e),
        }
    })
}

/// Keeps a check: its sample, the runtimes seen (and those no longer seen as ended), and the
/// units used since the last check; forgets what is older than 90 days.
pub fn record(db: &Db, info: &Info, runtimes: &[Runtime], now: f64) -> anyhow::Result<()> {
    db.tx(|tx| {
        let prev: Option<Option<f64>> =
            match tx.query_row("select balance from colab_samples order by t desc limit 1", [], |r| r.get(0)) {
                Ok(b) => Some(b),
                Err(rusqlite::Error::QueryReturnedNoRows) => None,
                Err(e) => return Err(e.into()),
            };
        let live_before: Vec<String> = tx
            .prepare("select endpoint from colab_runtimes where ended is null")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let mut both: Vec<&str> =
            live_before.iter().map(String::as_str).filter(|ep| runtimes.iter().any(|r| r.endpoint == *ep)).collect();
        both.sort();
        if let (Some(Some(before)), Some(after)) = (prev, info.balance) {
            let used = before - after;
            if used > 0.0 && !both.is_empty() {
                let share = used / both.len() as f64;
                for ep in &both {
                    tx.execute("update colab_runtimes set units = units + ? where endpoint=?", params![share, ep])?;
                }
            }
        }
        for r in runtimes {
            tx.execute(
                "insert into colab_runtimes(endpoint, variant, accelerator, shape, first_seen, last_seen)
                 values(?,?,?,?,?,?) on conflict(endpoint) do update set last_seen=excluded.last_seen,
                 variant=excluded.variant, accelerator=excluded.accelerator, shape=excluded.shape, ended=null",
                params![r.endpoint, r.variant, r.accelerator, r.shape, now, now],
            )?;
        }
        for ep in live_before.iter().filter(|ep| !runtimes.iter().any(|r| &r.endpoint == *ep)) {
            tx.execute("update colab_runtimes set ended=? where endpoint=?", params![now, ep])?;
        }
        tx.execute(
            "insert into colab_samples(t, balance, rate, runtimes) values(?,?,?,?)",
            params![now, info.balance, info.rate, runtimes.len() as i64],
        )?;
        let cutoff = now - KEEP_DAYS * DAY;
        tx.execute("delete from colab_samples where t < ?", [cutoff])?;
        tx.execute("delete from colab_runtimes where ended is not null and ended < ?", [cutoff])?;
        Ok(())
    })
}

/// The runtimes kept, the most recent first (at most 100), units rounded.
pub fn runtimes(db: &Db) -> anyhow::Result<Vec<RuntimeRow>> {
    db.with(|c| {
        c.prepare(
            "select endpoint, variant, accelerator, shape, first_seen, last_seen, ended, units
             from colab_runtimes order by coalesce(ended, last_seen) desc limit 100",
        )?
        .query_map([], |r| {
            Ok(RuntimeRow {
                endpoint: r.get(0)?,
                variant: r.get(1)?,
                accelerator: r.get(2)?,
                shape: r.get(3)?,
                first_seen: r.get(4)?,
                last_seen: r.get(5)?,
                ended: r.get(6)?,
                units: round3(r.get::<_, Option<f64>>(7)?.unwrap_or(0.0)),
            })
        })?
        .collect()
    })
}

/// (time, units used) for each drop of the balance after `since`.
pub fn deltas(db: &Db, since: f64) -> anyhow::Result<Vec<(f64, f64)>> {
    // From a day before, so the drop up to the first sample after `since` counts.
    let rows: Vec<(f64, f64)> = db.with(|c| {
        c.prepare(
            "select t, balance from colab_samples where t >= ? and balance is not null order by t",
        )?
        .query_map([since - DAY], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect()
    })?;
    Ok(rows
        .windows(2)
        .filter(|w| w[1].0 >= since && w[0].1 - w[1].1 > 0.0)
        .map(|w| (w[1].0, w[0].1 - w[1].1))
        .collect())
}

pub fn used_since(db: &Db, since: f64) -> anyhow::Result<f64> {
    Ok(round3(deltas(db, since)?.iter().map(|(_, u)| u).sum()))
}

/// Units used per local day, the last `days` of them, the oldest first.
pub fn by_day(db: &Db, now: f64, days: u32) -> anyhow::Result<Vec<DayUse>> {
    let start = local_midnight(now) - f64::from(days.saturating_sub(1)) * DAY;
    let mut buckets: Vec<(String, f64)> = Vec::new();
    for (t, u) in deltas(db, start)? {
        let key = local_date(t);
        match buckets.iter_mut().find(|(k, _)| *k == key) {
            Some((_, sum)) => *sum += u,
            None => buckets.push((key, u)),
        }
    }
    Ok((0..days)
        .map(|i| {
            // Noon of each day: never on the wrong side of a change to or from summer time.
            let date = local_date(start + f64::from(i) * DAY + 12.0 * 3600.0);
            let units = buckets
                .iter()
                .find(|(k, _)| *k == date)
                .map_or(0.0, |(_, u)| *u);
            DayUse {
                date,
                units: round3(units),
            }
        })
        .collect())
}

fn local(t: f64) -> chrono::DateTime<Local> {
    match Local.timestamp_opt(t.floor() as i64, 0) {
        LocalResult::Single(d) | LocalResult::Ambiguous(d, _) => d,
        LocalResult::None => Local::now(),
    }
}

pub fn local_date(t: f64) -> String {
    local(t).format("%Y-%m-%d").to_string()
}

/// The start of `t`'s local day.
pub fn local_midnight(t: f64) -> f64 {
    let day = local(t).date_naive().and_time(NaiveTime::MIN);
    match Local.from_local_datetime(&day) {
        LocalResult::Single(d) | LocalResult::Ambiguous(d, _) => d.timestamp() as f64,
        // No midnight that day (summer time starting at 0:00): the day starts when it can.
        LocalResult::None => t - f64::from(local(t).time().num_seconds_from_midnight()),
    }
}
