//! Test helpers: a clock that only moves when told to (or when something sleeps on it).

use std::sync::Mutex;
use std::time::Duration;

use jardin_core::time::Clock;

/// A clock for tests. `sleep` moves it forward at once instead of waiting.
#[derive(Debug)]
pub struct FakeClock {
    now: Mutex<f64>,
}

impl FakeClock {
    pub fn at(t: f64) -> Self {
        Self { now: Mutex::new(t) }
    }

    pub fn advance(&self, secs: f64) {
        *self.now.lock().unwrap() += secs;
    }
}

#[async_trait::async_trait]
impl Clock for FakeClock {
    fn now(&self) -> f64 {
        *self.now.lock().unwrap()
    }
    async fn sleep(&self, d: Duration) {
        self.advance(d.as_secs_f64());
        tokio::task::yield_now().await;
    }
}

/// Functions for tests: `multiply` and `add_numbers` exist; every call answers
/// `{"result": <name>}` after recording it.
#[derive(Default)]
pub struct FakeFunctions {
    pub calls: Mutex<Vec<(String, serde_json::Value, String)>>,
}

#[async_trait::async_trait]
impl jardin_core::functions::FunctionHost for FakeFunctions {
    fn declarations(&self, names: &[String]) -> (Vec<serde_json::Value>, Vec<String>) {
        let known = ["multiply", "add_numbers"];
        let own = names
            .iter()
            .filter(|n| known.contains(&n.as_str()))
            .map(|n| serde_json::json!({"name": n}))
            .collect();
        let missing = names
            .iter()
            .filter(|n| !known.contains(&n.as_str()))
            .cloned()
            .collect();
        (own, missing)
    }
    async fn call(
        &self,
        name: &str,
        args: serde_json::Value,
        _timeout: Duration,
        chat_id: &str,
    ) -> serde_json::Value {
        self.calls
            .lock()
            .unwrap()
            .push((name.into(), args.clone(), chat_id.into()));
        serde_json::json!({"name": name, "args": args, "response": {"result": name}, "error": null, "files": [], "ms": 1})
    }
    fn public(&self) -> serde_json::Value {
        serde_json::json!({"functions": [], "toolsets": [], "errors": []})
    }
    async fn forget_chat(&self, _chat_id: &str) {}
}

/// A scripted Firefox with the two sites in it, behind the extension's commands. Each site
/// answers every message with `Echo: <text>`, or fails (`fail`) with an error turn.
pub struct FakeSites {
    pub state: Mutex<FakeState>,
}

#[derive(Default)]
pub struct FakeState {
    pub tabs: Vec<FakeTab>,
    pub next_id: i64,
    pub log: Vec<(String, Option<i64>, serde_json::Value)>,
    /// Sites (by host part) whose answers fail.
    pub failing: Vec<String>,
}

#[derive(Clone)]
pub struct FakeTab {
    pub id: i64,
    pub url: String,
    pub page: String,
    pub mark: Option<String>,
    pub model_turns: i64,
    pub last_text: String,
    /// Function calls shown and not answered yet; the answers typed in so far.
    pub calls: Vec<serde_json::Value>,
    pub responses: Vec<serde_json::Value>,
    /// What a Gemini app tab's mode button says. A message with "#switch-before" in it makes
    /// the app switch it before the message is sent, "#switch-during" while it answers.
    pub mode: String,
}

impl FakeSites {
    pub fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            state: Mutex::new(FakeState {
                next_id: 1,
                ..Default::default()
            }),
        })
    }

    pub fn fail(&self, host: &str, on: bool) {
        let mut s = self.state.lock().unwrap();
        s.failing.retain(|h| h != host);
        if on {
            s.failing.push(host.into());
        }
    }

    /// The commands sent to a tab.
    pub fn sent_to(&self, tab: i64) -> Vec<String> {
        self.state
            .lock()
            .unwrap()
            .log
            .iter()
            .filter(|(_, t, _)| *t == Some(tab))
            .map(|(a, _, _)| a.clone())
            .collect()
    }

    pub fn tab_of(&self, host: &str) -> Option<i64> {
        self.state
            .lock()
            .unwrap()
            .tabs
            .iter()
            .find(|t| t.url.contains(host))
            .map(|t| t.id)
    }
}

fn provider_of(url: &str) -> &'static str {
    if url.contains("gemini.google.com") {
        "gemini"
    } else {
        "aistudio"
    }
}

#[async_trait::async_trait]
impl crate::extension::Extension for FakeSites {
    fn connected(&self) -> bool {
        true
    }

    async fn command(
        &self,
        action: &str,
        args: serde_json::Value,
        tab: Option<i64>,
        _timeout: f64,
    ) -> Result<serde_json::Value, jardin_bridge::BridgeError> {
        use jardin_bridge::BridgeError;
        use serde_json::{Value, json};
        let mut s = self.state.lock().unwrap();
        s.log.push((action.to_string(), tab, args.clone()));
        let failing = s.failing.clone();
        let next_page = |s: &mut FakeState| {
            s.next_id += 1;
            format!("page{}", s.next_id)
        };
        if action == "tabs" {
            let list: Vec<Value> = s
                .tabs
                .iter()
                .map(|t| json!({"id": t.id, "url": t.url, "windowId": 1, "status": "complete", "discarded": false, "provider": provider_of(&t.url)}))
                .collect();
            return Ok(Value::Array(list));
        }
        if action == "open" {
            let id = s.next_id;
            s.next_id += 1;
            let page = next_page(&mut s);
            let url = args["url"].as_str().unwrap_or("").to_string();
            s.tabs.push(FakeTab {
                id,
                url,
                page,
                mark: None,
                model_turns: 0,
                last_text: String::new(),
                calls: vec![],
                responses: vec![],
                mode: "Auto".into(),
            });
            return Ok(json!({"id": id, "windowId": 1}));
        }
        let Some(i) = tab.and_then(|t| s.tabs.iter().position(|x| x.id == t)) else {
            return if action == "get" {
                Ok(Value::Null)
            } else {
                Err(BridgeError::new("tab", "the tab was closed"))
            };
        };
        let fails = failing.iter().any(|h| s.tabs[i].url.contains(h.as_str()));
        let t = &mut s.tabs[i];
        let status = |t: &FakeTab| {
            json!({"pageId": t.page, "url": t.url, "ready": true, "running": false, "turns": t.model_turns * 2,
                   "modelTurns": t.model_turns, "attachments": 0, "hidden": false, "temporary": "on", "errors": [],
                   "model": "fake-model", "slot": t.mark})
        };
        Ok(match action {
            "get" => {
                json!({"id": t.id, "url": t.url, "windowId": 1, "status": "complete", "discarded": false})
            }
            "status" => status(t),
            "mark" => {
                t.mark = args["slot"].as_str().map(str::to_string);
                json!(true)
            }
            "load" => {
                t.url = args["url"].as_str().unwrap_or(&t.url).to_string();
                t.model_turns = 0;
                let page = format!("reloaded-{}", t.page);
                t.page = page;
                json!(true)
            }
            "newChat" => {
                t.model_turns = 0;
                json!(true)
            }
            "close" => {
                let id = t.id;
                s.tabs.retain(|x| x.id != id);
                json!(true)
            }
            "activate" | "stop" | "focus" => json!(true),
            "ensureTemporary" => json!({"state": "on"}),
            "apply" if provider_of(&t.url) == "gemini" => {
                if let Some(m) = args["model"].as_str() {
                    t.mode = m.to_string();
                }
                json!({"warnings": [], "model": t.mode, "mode": t.mode})
            }
            "apply" => json!({"warnings": []}),
            "peek" => return Err(BridgeError::new("page", "no token count on this page")),
            "startRun" => {
                let before = t.model_turns;
                let text = args["text"].as_str().unwrap_or("");
                if text.contains("#switch-before") {
                    t.mode = "Helium".into();
                }
                if let Some(want) = args["expect"].as_str() {
                    if want != t.mode {
                        return Err(BridgeError::new(
                            "model_switched",
                            format!(
                                "the Gemini app switched from {want} to {} before the message was sent; nothing was sent",
                                t.mode
                            ),
                        ));
                    }
                }
                t.last_text = text.to_string();
                t.model_turns += 1;
                t.responses.clear();
                if t.last_text.contains("#fnbad") {
                    t.calls = vec![
                        json!({"index": 0, "name": "multiply", "args": null, "raw": "{broken"}),
                    ];
                } else if t.last_text.contains("#fn") {
                    t.calls =
                        vec![json!({"index": 0, "name": "multiply", "args": {"a": 6, "b": 7}})];
                }
                json!({"pageId": t.page, "before": before, "preErrors": [], "started": true, "errors": []})
            }
            "respond" => {
                for r in args["responses"].as_array().cloned().unwrap_or_default() {
                    t.responses.push(r);
                }
                let n = t.responses.len() as i64;
                t.calls = if t.last_text.contains("#fnloop") {
                    vec![json!({"index": n, "name": "multiply", "args": {"a": n, "b": 1}})]
                } else {
                    vec![]
                };
                json!({"started": true, "modelTurns": t.model_turns})
            }
            "poll" if provider_of(&t.url) == "gemini" && t.last_text.contains("#switch-during") => {
                t.mode = "Helium".into();
                json!({"pageId": t.page, "running": true, "text": "Half an answ", "plain": "Half an answ",
                       "turnError": null, "errors": [], "calls": [], "hasTurn": true,
                       "modelTurns": t.model_turns, "finished": false, "mode": t.mode})
            }
            "poll" if provider_of(&t.url) == "gemini" && !fails && t.calls.is_empty() => {
                let text = format!("Echo: {}", t.last_text.lines().last().unwrap_or(""));
                json!({"pageId": t.page, "running": false, "text": text, "plain": text, "turnError": null,
                       "errors": [], "calls": [], "hasTurn": true, "modelTurns": t.model_turns,
                       "finished": true, "mode": t.mode})
            }
            "poll" => {
                // A call stays on the page once answered; the page lists them all.
                let answered = t.responses.len();
                let shown: Vec<Value> = (0..answered)
                    .map(|i| json!({"index": i, "name": "multiply", "args": {"a": 6, "b": 7}}))
                    .chain(t.calls.iter().cloned())
                    .collect();
                if !t.calls.is_empty() {
                    return Ok(
                        json!({"pageId": t.page, "running": false, "awaitingResponse": true, "text": "",
                                     "turnError": null, "errors": [], "calls": shown, "hasTurn": true,
                                     "modelTurns": t.model_turns, "finished": false}),
                    );
                }
                if !t.responses.is_empty() {
                    let texts: Vec<String> = t
                        .responses
                        .iter()
                        .map(|r| r["text"].as_str().unwrap_or("").to_string())
                        .collect();
                    let text = format!("Echo: results={}", texts.join(";"));
                    return Ok(
                        json!({"pageId": t.page, "running": false, "text": text, "plain": text, "turnError": null,
                                     "errors": [], "calls": shown, "hasTurn": true, "modelTurns": t.model_turns,
                                     "finished": true}),
                    );
                }
                if fails {
                    json!({"pageId": t.page, "running": false, "text": "", "turnError": "Something went wrong", "errors": [],
                           "calls": [], "hasTurn": true, "modelTurns": t.model_turns, "finished": true})
                } else {
                    let text = format!("Echo: {}", t.last_text.lines().last().unwrap_or(""));
                    json!({"pageId": t.page, "running": false, "text": text, "plain": text, "turnError": null, "errors": [],
                           "calls": [], "hasTurn": true, "modelTurns": t.model_turns, "finished": true})
                }
            }
            "thoughts" => json!({"text": ""}),
            "usage" => json!({"plan": "fake", "limits": []}),
            other => return Err(BridgeError::new("page", format!("the fake has no {other}"))),
        })
    }

    fn push(&self, _msg: serde_json::Value) {}

    fn pending(&self) -> Vec<serde_json::Value> {
        vec![]
    }
}
