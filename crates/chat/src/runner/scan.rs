//! Reading a site's run settings into its stored capabilities (the controls the UI shows, per
//! model), the probe for Diagnostics, and showing a chat's tab.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value, json};

use super::Runner;
use super::pool::{SlotRef, lk};
use crate::extension::{Kind, RunError, RunResult};

impl Runner {
    /// A ready tab of the site for reading settings, preferring one that holds no chat.
    async fn any_slot(&self, provider: &str) -> RunResult<SlotRef> {
        let cfg = self.config();
        let p = self.provider(provider);
        self.refresh_pool().await?;
        let ready: Vec<SlotRef> = self
            .pool
            .of(p.id())
            .into_iter()
            .filter(|s| lk(s).ready)
            .collect();
        let oldest = |list: Vec<&SlotRef>| {
            list.into_iter()
                .min_by(|a, b| lk(a).last_used.total_cmp(&lk(b).last_used))
                .cloned()
        };
        let s = oldest(ready.iter().filter(|s| lk(s).chat_id.is_none()).collect())
            .or_else(|| oldest(ready.iter().collect()));
        let s = match s {
            Some(s) => s,
            None => self.acquire("", &cfg, &*p).await?,
        };
        self.ensure_ready(&s, &cfg).await?;
        Ok(s)
    }

    /// Reads a site's run settings (for `model`, if given; the list of models with `models`).
    pub async fn scan(
        self: &Arc<Self>,
        model: Option<&str>,
        models: bool,
        provider: &str,
    ) -> RunResult<Value> {
        let p = self.provider(provider);
        let _busy = self.busy.lock().await;
        self.set_state("scanning", &format!("Reading {}'s run settings", p.label()));
        let read = async {
            let s = self.any_slot(p.id()).await?;
            let tid = lk(&s).tab_id;
            let mut caps = self
                .store
                .kv(&p.caps_key())
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({"models": [], "by_model": {}}));
            if models {
                caps["models"] = self.cmd("models", Value::Null, 30.0, Some(tid)).await?;
            }
            if let Some(m) = model {
                self.cmd(
                    "apply",
                    json!({"model": m, "controls": {}, "texts": {}}),
                    60.0,
                    Some(tid),
                )
                .await?;
            }
            lk(&s).settings_hash = None;
            let r = self
                .cmd("scan", json!({"deep": true}), 120.0, Some(tid))
                .await?;
            Ok::<_, RunError>((caps, r))
        }
        .await;
        self.set_state("idle", "");
        let (mut caps, r) = read?;
        let mid = r
            .get("model")
            .and_then(|m| m.get("id"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| model.filter(|m| !m.is_empty()).map(str::to_string))
            .unwrap_or_else(|| "unknown".into());
        let controls = r.get("controls").cloned().unwrap_or(json!([]));
        if !caps.get("by_model").is_some_and(Value::is_object) {
            caps["by_model"] = json!({});
        }
        caps["by_model"][&mid] = json!({"controls": controls, "scanned_at": self.now()});
        caps["last_model"] = json!(mid);
        caps["system"] = r.get("system").cloned().unwrap_or(Value::Null);
        caps["temporary"] = r.get("temporary").cloned().unwrap_or(Value::Null);
        caps["warnings"] = r
            .get("warnings")
            .filter(|w| !w.is_null())
            .cloned()
            .unwrap_or(json!([]));
        if !caps.get("models").is_some_and(Value::is_array) {
            caps["models"] = json!([]);
        }
        let known = caps["models"].as_array().is_some_and(|a| {
            a.iter()
                .any(|m| m.get("id").and_then(Value::as_str) == Some(&mid))
        });
        if !known && mid != "unknown" {
            let name = r
                .get("model")
                .and_then(|m| m.get("name"))
                .filter(|n| jardin_core::json::truthy(Some(n)))
                .cloned()
                .unwrap_or(json!(mid));
            if let Some(a) = caps["models"].as_array_mut() {
                a.push(json!({"id": mid, "name": name}));
            }
        }
        self.store
            .kv_set(&p.caps_key(), &caps)
            .map_err(|e| RunError::new(Kind::Page, format!("Internal error: {e:#}")))?;
        if self
            .store
            .kv(&p.defaults_key())
            .is_none_or(|d| !jardin_core::json::truthy(Some(&d)))
        {
            let defaults_controls: Map<String, Value> = controls
                .as_array()
                .into_iter()
                .flatten()
                .filter(|c| {
                    !jardin_core::json::truthy(c.get("disabled"))
                        && !c
                            .get("kind")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .starts_with("safety")
                })
                .filter_map(|c| {
                    Some((
                        c.get("key")?.as_str()?.to_string(),
                        c.get("value").cloned().unwrap_or(Value::Null),
                    ))
                })
                .collect();
            let defaults = json!({
                "provider": p.id(),
                "model": if mid != "unknown" { json!(mid) } else { Value::Null },
                "system": r.get("system").filter(|s| jardin_core::json::truthy(Some(s))).cloned().unwrap_or(json!("")),
                "controls": defaults_controls,
                "texts": {},
            });
            let _ = self.store.kv_set(&p.defaults_key(), &defaults);
        }
        self.ui.caps();
        Ok(caps)
    }

    /// The extension's report of what it sees on a site's page (Diagnostics).
    pub async fn probe(&self, provider: &str) -> RunResult<Value> {
        let Ok(_busy) = tokio::time::timeout(Duration::from_secs(15), self.busy.lock()).await
        else {
            return Err(RunError::new(
                Kind::Busy,
                "The runner has been busy for 15 s (see the server state above)",
            ));
        };
        let s = self.any_slot(provider).await?;
        let tid = lk(&s).tab_id;
        self.cmd("probe", Value::Null, 20.0, Some(tid)).await
    }

    /// Shows the tab holding a chat (or any tab) in Firefox.
    pub async fn focus(&self, chat_id: Option<&str>) -> RunResult<()> {
        let all = self.pool.all();
        let s = all
            .iter()
            .find(|s| chat_id.is_some_and(|c| lk(s).chat_id.as_deref() == Some(c)))
            .or_else(|| all.first())
            .cloned()
            .ok_or_else(|| RunError::new(Kind::Tab, "No tab is open yet"))?;
        let tid = lk(&s).tab_id;
        self.cmd("focus", Value::Null, 5.0, Some(tid)).await?;
        Ok(())
    }
}
