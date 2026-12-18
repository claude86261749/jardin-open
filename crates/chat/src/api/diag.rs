//! Diagnostics and usage: what the server believes, our own use of the sites, the sites' limits,
//! the probe, and showing a chat's tab.

use std::collections::BTreeMap;

use axum::Json;
use chrono::{Duration, Local, NaiveDate, TimeZone};
use jardin_core::ApiResult;
use serde_json::{Map, Value, json};

use super::{App, QueryMap, internal, query_bool, query_int, unavailable};
use crate::runner::pool::lk;
use crate::store::Status;
use crate::util::py;

/// Where the server is and what it believes, without waiting for the runner: its state, what
/// it thinks each tab holds next to what the tab says now, the commands waiting on the
/// extension, and the background work. For finding hangs and lost sync.
pub(super) async fn debug(app: App) -> ApiResult<Json<Value>> {
    let now = app.store.now();
    let mut tabs = Vec::new();
    for s in app.runner.pool.all() {
        let s = lk(&s).clone();
        let believed = json!({"chat": s.chat_id, "last_msg": s.last_msg, "model_turns": s.model_turns, "dirty": s.dirty,
                              "page_id": s.page_id, "ready": s.ready, "url": s.url, "last_used": s.last_used});
        let live = match app
            .bridge
            .command("status", Value::Null, Some(s.tab_id), 3.0)
            .await
        {
            Ok(v) => {
                let keys = [
                    "pageId",
                    "url",
                    "running",
                    "turns",
                    "modelTurns",
                    "ready",
                    "errors",
                    "temporary",
                ];
                Value::Object(
                    keys.iter()
                        .map(|k| (k.to_string(), v.get(*k).cloned().unwrap_or(Value::Null)))
                        .collect(),
                )
            }
            Err(e) => json!({"error": e.message}),
        };
        let in_sync = live.get("error").is_none()
            && live.get("pageId").and_then(Value::as_str) == s.page_id.as_deref()
            && live.get("modelTurns").and_then(py::py_int) == Some(s.model_turns);
        tabs.push(json!({"tab": s.tab_id, "believed": believed, "live": live, "in_sync": in_sync}));
    }
    let current = match app.runner.current() {
        Some(id) => app.store.message(&id).map_err(internal)?.map(|m| {
            json!({"id": m.id, "chat": m.chat_id, "status": m.status, "tries": m.tries, "running_for_s": (now - m.updated).round() as i64})
        }),
        None => None,
    };
    let health = app.runner.health();
    let per_site: Map<String, Value> = health
        .iter()
        .map(|(p, h)| (p.clone(), json!({"failures_in_row": h.failures_in_row, "not_before_in_s": (h.not_before - now).max(0.0).round() as i64})))
        .collect();
    let reload_pending: Vec<i64> = app
        .runner
        .pool
        .all()
        .iter()
        .filter(|s| lk(s).reload_pending)
        .map(|s| lk(s).tab_id)
        .collect();
    let pending: Vec<Value> = app
        .bridge
        .pending_info()
        .into_iter()
        .map(|mut i| {
            let since = i.get("since").and_then(Value::as_f64).unwrap_or(now);
            i["waiting_s"] = json!(((jardin_core::time::now() - since) * 10.0).round() / 10.0);
            i
        })
        .collect();
    Ok(Json(json!({
        "at": crate::util::local_format(now, "%Y-%m-%dT%H:%M:%S"),
        "status": app.runner.status(),
        "lock_held": app.runner.busy.try_lock().is_err(),
        "current": current,
        // Per site since the cooldown and the reloads are; the old totals stay for old readers.
        "failures_in_row": health.values().map(|h| h.failures_in_row).max().unwrap_or(0),
        "reload_pending": !reload_pending.is_empty(),
        "not_before_in_s": health.values().map(|h| (h.not_before - now).max(0.0).round() as i64).max().unwrap_or(0),
        "sites": per_site,
        "reload_pending_tabs": reload_pending,
        "bridge": {"connected": app.bridge.connected(), "pending": pending},
        "tabs": tabs,
        "tasks": app.task_list(),
    })))
}

fn blank() -> Map<String, Value> {
    [
        "answers",
        "failed",
        "cancelled",
        "tries",
        "ms",
        "queued_ms",
        "tokens_in",
        "tokens_out",
        "tokens_known",
        "chars_in",
        "chars_out",
        "batch",
    ]
    .iter()
    .map(|k| (k.to_string(), json!(0)))
    .collect()
}

fn add(bucket: &mut Map<String, Value>, key: &str, n: i64) {
    let v = bucket.get(key).and_then(Value::as_i64).unwrap_or(0) + n;
    bucket.insert(key.into(), json!(v));
}

fn local_date(ts: f64) -> NaiveDate {
    Local
        .timestamp_opt(ts.floor() as i64, 0)
        .single()
        .map(|t| t.date_naive())
        .unwrap_or_default()
}

/// Our own use of the sites, from what each answer recorded: answers, real running time (and
/// time in a site's queue), the site's own token counts where it showed them, and the characters
/// sent and received (the measure where a site shows no tokens: the Gemini app).
pub(super) async fn stats(app: App, q: QueryMap) -> ApiResult<Json<Value>> {
    let days = query_int(&q, "days", 7)?.clamp(1, 366);
    let today = local_date(app.store.now());
    let first = today - Duration::days(days - 1);
    let since = first
        .and_hms_opt(0, 0, 0)
        .and_then(|d| Local.from_local_datetime(&d).earliest())
        .map(|t| t.timestamp() as f64)
        .unwrap_or(0.0);
    let rows = app.store.stat_rows(since).map_err(internal)?;
    let mut by_day: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    let mut by_model: BTreeMap<(String, String), Map<String, Value>> = BTreeMap::new();
    let mut by_account: BTreeMap<(String, String), Map<String, Value>> = BTreeMap::new();
    let mut totals: Map<String, Value> = Map::new();
    for r in rows {
        let meta = &r.meta;
        let provider = match meta.get("provider") {
            Some(p) if jardin_core::json::truthy(Some(p)) => py::py_str(p),
            _ => app.providers.of_settings(&r.settings).id().to_string(),
        };
        let model = py::or(meta.get("model"), r.settings.get("model"))
            .filter(|m| jardin_core::json::truthy(Some(m)))
            .map(py::py_str)
            .unwrap_or_else(|| "?".into());
        let at = meta
            .get("at")
            .and_then(Value::as_f64)
            .filter(|t| *t != 0.0)
            .unwrap_or(r.updated);
        let day = local_date(at).format("%Y-%m-%d").to_string();
        let account = meta.get("account").and_then(Value::as_object);
        let n = account
            .and_then(|a| a.get("n"))
            .cloned()
            .unwrap_or(Value::Null);
        let akey = (
            provider.clone(),
            account.map(|_| py::py_str(&n)).unwrap_or_default(),
        );
        let day_bucket = by_day.entry(day).or_default();
        let mut buckets: Vec<&mut Map<String, Value>> = vec![
            day_bucket
                .entry(provider.clone())
                .or_insert_with(|| Value::Object(blank()))
                .as_object_mut()
                .expect("an object"),
            by_model
                .entry((provider.clone(), model.clone()))
                .or_insert_with(|| {
                    let mut m = Map::new();
                    m.insert("provider".into(), json!(provider));
                    m.insert("model".into(), json!(model));
                    m.extend(blank());
                    m
                }),
            by_account.entry(akey).or_insert_with(|| {
                let mut m = Map::new();
                m.insert("provider".into(), json!(provider));
                m.insert(
                    "n".into(),
                    if account.is_some() {
                        n.clone()
                    } else {
                        Value::Null
                    },
                );
                let label = account
                    .and_then(|a| a.get("label"))
                    .filter(|l| jardin_core::json::truthy(Some(l)))
                    .map(py::py_str);
                m.insert("label".into(), json!(label.unwrap_or_default()));
                m.extend(blank());
                m
            }),
            totals
                .entry(provider.clone())
                .or_insert_with(|| Value::Object(blank()))
                .as_object_mut()
                .expect("an object"),
        ];
        let int = |k: &str| meta.get(k).and_then(py::py_int).unwrap_or(0);
        for bucket in buckets.iter_mut() {
            add(bucket, "tries", r.tries);
            if r.batch {
                add(bucket, "batch", 1);
            }
            match r.status {
                Status::Failed => add(bucket, "failed", 1),
                Status::Cancelled => add(bucket, "cancelled", 1),
                _ => {
                    add(bucket, "answers", 1);
                    let queued = int("queued_ms");
                    add(bucket, "ms", (int("ms") - queued).max(0));
                    add(bucket, "queued_ms", queued);
                    add(bucket, "chars_in", int("sent_chars"));
                    let out = int("chars_out");
                    add(bucket, "chars_out", if out != 0 { out } else { r.text_len });
                    if let Some(tok) = meta
                        .get("tokens")
                        .filter(|t| jardin_core::json::truthy(Some(t)))
                    {
                        add(
                            bucket,
                            "tokens_in",
                            tok.get("input").and_then(py::py_int).unwrap_or(0),
                        );
                        add(
                            bucket,
                            "tokens_out",
                            tok.get("output").and_then(py::py_int).unwrap_or(0),
                        );
                        add(bucket, "tokens_known", 1);
                    }
                }
            }
        }
    }
    let days_list: Vec<Value> = (0..days)
        .map(|i| {
            let d = (first + Duration::days(i)).format("%Y-%m-%d").to_string();
            let providers = by_day.get(&d).cloned().unwrap_or_default();
            json!({"date": d, "providers": providers})
        })
        .collect();
    let num = |m: &Map<String, Value>, k: &str| m.get(k).and_then(Value::as_i64).unwrap_or(0);
    let text = |m: &Map<String, Value>, k: &str| m.get(k).map(py::py_str).unwrap_or_default();
    let mut models: Vec<Map<String, Value>> = by_model.into_values().collect();
    models.sort_by(|a, b| {
        (-num(a, "answers"), text(a, "provider"), text(a, "model")).cmp(&(
            -num(b, "answers"),
            text(b, "provider"),
            text(b, "model"),
        ))
    });
    // Per Google account (answers from before accounts, or without one chosen: n None).
    let mut accounts: Vec<Map<String, Value>> = by_account.into_values().collect();
    let akey = |m: &Map<String, Value>| {
        let n = m.get("n").and_then(Value::as_i64);
        (text(m, "provider"), n.is_none(), n.unwrap_or(0))
    };
    accounts.sort_by_key(akey);
    let cfg = app.runner.config();
    Ok(Json(json!({
        "days": days,
        "from": first.format("%Y-%m-%d").to_string(),
        "to": today.format("%Y-%m-%d").to_string(),
        "by_day": days_list,
        "models": models,
        "totals": totals,
        "accounts": accounts,
        "limits": app.runner.active_limits(&cfg, None),
        "usage": app.runner.usage_now(&cfg),
        "chat_accounts": app.runner.accounts_status(&cfg),
    })))
}

/// The sites' usage: usage pages (read again now with `refresh=1`), limits a site reported.
pub(super) async fn usage(app: App, q: QueryMap) -> ApiResult<Json<Value>> {
    let refresh = query_bool(&q, "refresh")?;
    let cfg = app.runner.config();
    let mut out = Map::new();
    for p in app
        .providers
        .all()
        .iter()
        .filter(|p| p.features().usage_page)
    {
        let v = if refresh {
            app.runner.usage(p.id(), true).await
        } else {
            app.store.kv(&app.runner.usage_key(p.id(), &cfg, None))
        };
        out.insert(p.id().into(), v.unwrap_or(Value::Null));
    }
    out.insert(
        "limits".into(),
        Value::Object(app.runner.active_limits(&cfg, None)),
    );
    out.insert(
        "accounts".into(),
        Value::Array(app.runner.accounts_status(&cfg)),
    );
    Ok(Json(Value::Object(out)))
}

/// Forgets a usage limit (e.g. after upgrading), so waiting messages run at once.
pub(super) async fn clear_limit(
    app: App,
    axum::extract::Path(provider): axum::extract::Path<String>,
) -> ApiResult<Json<Value>> {
    let cfg = app.runner.config();
    app.runner.set_limit(&provider, None, "", &cfg);
    let now = app.store.now();
    for m in app
        .store
        .messages_with_status(&[Status::Retrying])
        .map_err(internal)?
    {
        if m.error_kind.as_deref() == Some("limit") {
            app.store
                .message_update(
                    &m.id,
                    crate::store::MessagePatch::default().next_try_at(Some(now)),
                )
                .map_err(internal)?;
        }
    }
    app.runner.poke();
    app.runner.push_status();
    Ok(Json(
        json!({"limits": app.runner.active_limits(&cfg, None)}),
    ))
}

pub(super) async fn probe(app: App, q: QueryMap) -> ApiResult<Json<Value>> {
    let provider = q.get("provider").map(String::as_str).unwrap_or("aistudio");
    let p = app.providers.get(provider).id();
    Ok(Json(app.runner.probe(p).await.map_err(unavailable)?))
}

pub(super) async fn focus(app: App, q: QueryMap) -> ApiResult<Json<Value>> {
    app.runner
        .focus(q.get("chat").map(String::as_str))
        .await
        .map_err(unavailable)?;
    Ok(Json(json!({"ok": true})))
}
