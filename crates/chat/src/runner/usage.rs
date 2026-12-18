//! A site's usage page ("Current usage 5%, resets at 7:48 PM", "Weekly limit"), read in a tab of
//! its own that is closed again, so no chat tab is touched. Kept 10 minutes, per account; read
//! after the site's runs (at most every 10 minutes) or on Refresh. A limit at 100% becomes the
//! site's usage limit until it resets.

use std::sync::Arc;

use serde_json::{Value, json};

use super::Runner;
use crate::accounts::{active_account, host_of};
use crate::extension::{Kind, RunError};
use crate::limits::parse_reset;
use crate::provider::capitalized;

impl Runner {
    /// Reads the usage page soon, in the background, unless that is already going on.
    pub(crate) fn refresh_usage_soon(self: &Arc<Self>, provider: &str) {
        let name = format!("usage {provider}");
        if self.tasks.running(&name) {
            return;
        }
        let me = self.clone();
        let provider = provider.to_string();
        self.tasks.spawn(name, async move {
            me.usage(&provider, false).await;
            Ok(())
        });
    }

    /// The site's usage (`{"at", "plan", "limits", "account"}`), read again when older than 10
    /// minutes or `force`d. The kept one when it can't be read.
    pub async fn usage(&self, provider: &str, force: bool) -> Option<Value> {
        let cfg = self.config();
        let p = self.provider(provider);
        let key = self.usage_key(p.id(), &cfg, None);
        let cached = self.store.kv(&key);
        let fresh = cached
            .as_ref()
            .and_then(|c| c.get("at"))
            .and_then(Value::as_f64)
            .is_some_and(|at| self.now() - at < 600.0);
        if (cached.is_some() && fresh && !force) || !self.ext.connected() {
            return cached;
        }
        let url = p.usage_url(&cfg)?;
        let window = self.pool.window_id();
        let mut tab: Option<i64> = None;
        let result: Result<Value, RunError> = async {
            let opened = self.cmd("open", json!({"url": url, "windowId": window}), 15.0, None).await?;
            let tid = opened.get("id").and_then(Value::as_i64).ok_or_else(|| RunError::new(Kind::Page, "no tab opened"))?;
            tab = Some(tid);
            let end = self.now() + 45.0;
            let mut r: Option<Value> = None;
            while r.is_none() && self.now() < end {
                match self.cmd("usage", Value::Null, 25.0, Some(tid)).await {
                    Ok(v) => r = Some(v),
                    Err(e) => {
                        let info = self.tab_info(tid).await?;
                        let url = info.as_ref().and_then(|i| i.get("url")).and_then(Value::as_str);
                        if host_of(url).starts_with("accounts.google.") {
                            return Err(RunError::new(Kind::Tab, format!("Sign in to Google in Firefox to read {}'s usage", p.label())));
                        }
                        if e.kind == Kind::Config {
                            return Err(e);
                        }
                        self.sleep(1.5).await;
                    }
                }
            }
            let r = r.ok_or_else(|| RunError::new(Kind::Page, format!("{}'s usage page didn't show any usage", capitalized(p.label()))))?;
            let now = self.now();
            let mut limits: Vec<Value> = r.get("limits").and_then(Value::as_array).cloned().unwrap_or_default();
            for x in limits.iter_mut() {
                if let Value::Object(o) = x {
                    let resets = o.get("resets").and_then(Value::as_str).map(|t| parse_reset(t, now)).unwrap_or(None);
                    o.insert("resets_at".into(), json!(resets));
                }
            }
            let usage = json!({"at": now, "plan": r.get("plan").cloned().unwrap_or(Value::Null), "limits": limits,
                               "account": active_account(&cfg).map(|a| a.to_json())});
            if let Err(e) = self.store.kv_set(&key, &usage) {
                tracing::error!("couldn't keep {}'s usage: {e:#}", p.label());
            }
            let full = limits
                .iter()
                .filter(|x| x.get("percent").and_then(Value::as_f64).unwrap_or(0.0) >= 100.0)
                .filter_map(|x| x.get("resets_at").and_then(Value::as_f64))
                .reduce(f64::max);
            if let Some(until) = full {
                self.set_limit(p.id(), Some(until), &format!("{}'s usage page shows 100% used", capitalized(p.label())), &cfg);
            } else if self.limit_until(p.id(), &cfg).is_some() {
                self.set_limit(p.id(), None, "", &cfg);
            }
            Ok(usage)
        }
        .await;
        if let Some(tid) = tab {
            let _ = self.cmd("close", Value::Null, 10.0, Some(tid)).await;
        }
        self.push_status();
        match result {
            Ok(u) => Some(u),
            Err(e) => {
                tracing::warn!("couldn't read {}'s usage: {}", p.label(), e.message);
                cached
            }
        }
    }
}
