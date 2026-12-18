//! The runner against two scripted sites ([`crate::testing::FakeSites`]), on a fake clock.

use std::sync::Arc;

use jardin_core::events::UiHub;
use serde_json::{Map, Value, json};

use super::*;
use crate::store::{Role, Status};
use crate::testing::{FakeClock, FakeFunctions, FakeSites};
use crate::util::FixedRandom;

struct Env {
    runner: Arc<Runner>,
    sites: Arc<FakeSites>,
    clock: Arc<FakeClock>,
    store: ChatStore,
    _dir: tempfile::TempDir,
}

fn env(runner_settings: Value) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::at(1_000_000.0));
    let store = ChatStore::new(
        jardin_store::Db::memory().unwrap(),
        dir.path(),
        clock.clone(),
    )
    .unwrap();
    store.kv_set("runner", &runner_settings).unwrap();
    let providers = Providers::new();
    let live = Arc::new(Live::default());
    let ui = Ui::new(UiHub::new(), store.clone(), live.clone(), providers.clone());
    let sites = FakeSites::new();
    let runner = Runner::new(Deps {
        store: store.clone(),
        extension: sites.clone(),
        ui,
        live,
        functions: Arc::new(FakeFunctions::default()),
        providers,
        clock: clock.clone(),
        random: Arc::new(FixedRandom(0.5)),
        tasks: Tasks::default(),
        debug_dir: dir.path().join("debug"),
    });
    Env {
        runner,
        sites,
        clock,
        store,
        _dir: dir,
    }
}

impl Env {
    /// A chat on `provider` with one message of yours and its answer queued.
    fn ask(&self, provider: &str, text: &str) -> String {
        let mut settings = Map::new();
        settings.insert("provider".into(), json!(provider));
        let c = self
            .store
            .chat_create("c", &settings, None, None, 0)
            .unwrap();
        self.store
            .message_add(&c.id, Role::User, text, &[], Status::Sent, &Map::new())
            .unwrap();
        let a = self
            .store
            .message_add(&c.id, Role::Model, "", &[], Status::Queued, &Map::new())
            .unwrap();
        self.clock.advance(1.0);
        a.id
    }

    fn message(&self, id: &str) -> crate::store::Message {
        self.store.message(id).unwrap().unwrap()
    }
}

fn quiet() -> Value {
    json!({"output_files": false, "plain_answers": false, "stable_ms": 100, "reload_after_failures": 1, "gemini_max_tabs": 1})
}

#[tokio::test]
async fn an_answer_goes_through() {
    let e = env(quiet());
    let id = e.ask("aistudio", "hello");
    e.runner.tick().await.unwrap();
    let m = e.message(&id);
    assert_eq!(m.status, Status::Done, "{:?}", m.error);
    assert_eq!(m.text, "Echo: hello");
    assert_eq!(m.tries, 1);
    assert_eq!(m.meta["provider"], "aistudio");
    assert_eq!(m.meta["replayed"], false);
    assert_eq!(m.meta["model"], "fake-model");
    // The tab now holds the chat, hot.
    assert_eq!(e.runner.hot_chats().len(), 1);
    assert_eq!(e.runner.status()["tabs"][0]["provider"], "aistudio");
}

#[tokio::test]
async fn a_failing_site_cools_down_only_itself() {
    let e = env(quiet());
    e.sites.fail("gemini.google.com", true);
    let g1 = e.ask("gemini", "first gemini");
    let a1 = e.ask("aistudio", "ai studio");
    let g2 = e.ask("gemini", "second gemini");

    // The oldest runs first and fails: it waits for its retry, and the Gemini app cools down.
    e.runner.tick().await.unwrap();
    let m = e.message(&g1);
    assert_eq!(
        (m.status, m.error_kind.as_deref(), m.tries),
        (Status::Retrying, Some("unavailable"), 1)
    );
    let health = e.runner.health();
    assert!(health["gemini"].not_before > e.clock.now() - 1.0);
    assert_eq!(health["gemini"].failures_in_row, 1);
    assert!(!health.contains_key("aistudio"));
    let gemini_tab = e.sites.tab_of("gemini.google.com").unwrap();
    assert!(
        lk_tab(&e, gemini_tab).reload_pending,
        "the tab it failed in reloads before its next run"
    );

    // AI Studio's message runs at once, not after the Gemini app's cooldown, in a tab of its own
    // that isn't reloaded for the other site's failure.
    e.runner.tick().await.unwrap();
    assert_eq!(e.message(&a1).status, Status::Done);
    let ai_tab = e.sites.tab_of("aistudio.google.com").unwrap();
    assert!(!e.sites.sent_to(ai_tab).contains(&"load".to_string()));
    assert!(!lk_tab(&e, ai_tab).reload_pending);

    // The other Gemini chat waits for its site's cooldown.
    e.runner.tick().await.unwrap();
    assert_eq!(e.message(&g2).status, Status::Queued);
    assert_eq!(e.runner.status()["state"], "cooldown");
    assert!(e.runner.status()["cooldowns"].get("gemini").is_some());

    // Once the site works again and the wait is over, the failed tab is reloaded first.
    e.sites.fail("gemini.google.com", false);
    e.clock.advance(30.0);
    e.runner.tick().await.unwrap();
    let m = e.message(&g1);
    assert_eq!((m.status, m.tries), (Status::Done, 2), "{:?}", m.error);
    assert!(e.sites.sent_to(gemini_tab).contains(&"load".to_string()));
    assert!(!lk_tab(&e, gemini_tab).reload_pending);
    assert_eq!(m.meta["attempts"].as_array().unwrap().len(), 1);
    assert_eq!(
        e.runner.health()["gemini"],
        Health::default(),
        "a success ends the cooldown"
    );
    e.runner.tick().await.unwrap();
    assert_eq!(e.message(&g2).status, Status::Done);
}

fn lk_tab(e: &Env, tab: i64) -> Slot {
    pool::lk(&e.runner.pool.get(tab).unwrap()).clone()
}

#[tokio::test]
async fn tries_run_out_and_config_errors_fail_at_once() {
    let e = env(
        json!({"output_files": false, "stable_ms": 100, "max_tries": 2, "reload_after_failures": 9}),
    );
    e.sites.fail("aistudio.google.com", true);
    let id = e.ask("aistudio", "x");
    e.runner.tick().await.unwrap();
    assert_eq!(e.message(&id).status, Status::Retrying);
    // Retry now: it runs again at once, the site's cooldown cleared.
    e.runner.retry_now(&id).await.unwrap();
    assert!(e.runner.cooldowns().is_empty());
    e.runner.tick().await.unwrap();
    let m = e.message(&id);
    assert_eq!((m.status, m.tries), (Status::Failed, 2));

    // Bad declarations are a setting the site would refuse: one try.
    let mut s = Map::new();
    s.insert("functions".into(), json!(["multiply"]));
    s.insert("controls".into(), json!({"switch:Function calling": true}));
    s.insert("texts".into(), json!({"Function calling": "{nope"}));
    let c = e.store.chat_create("c", &s, None, None, 0).unwrap();
    e.store
        .message_add(&c.id, Role::User, "x", &[], Status::Sent, &Map::new())
        .unwrap();
    let a = e
        .store
        .message_add(&c.id, Role::Model, "", &[], Status::Queued, &Map::new())
        .unwrap();
    e.sites.fail("aistudio.google.com", false);
    e.runner.tick().await.unwrap();
    let m = e.message(&a.id);
    assert_eq!(
        (m.status, m.error_kind.as_deref(), m.tries),
        (Status::Failed, Some("config"), 1)
    );
}

#[tokio::test]
async fn a_cold_chat_is_replayed() {
    let e = env(json!({"output_files": false, "stable_ms": 100, "max_tabs": 1}));
    let first = e.ask("aistudio", "one");
    e.runner.tick().await.unwrap();
    let chat = e.message(&first).chat_id;
    // Another chat takes the only tab.
    e.ask("aistudio", "other");
    e.runner.tick().await.unwrap();
    e.store
        .message_add(&chat, Role::User, "two", &[], Status::Sent, &Map::new())
        .unwrap();
    let again = e
        .store
        .message_add(&chat, Role::Model, "", &[], Status::Queued, &Map::new())
        .unwrap();
    e.runner.tick().await.unwrap();
    let m = e.message(&again.id);
    assert_eq!(m.status, Status::Done);
    assert_eq!(m.meta["replayed"], true);
    let sent = e
        .sites
        .state
        .lock()
        .unwrap()
        .log
        .iter()
        .rev()
        .find(|(a, _, _)| a == "startRun")
        .unwrap()
        .2
        .clone();
    let text = sent["text"].as_str().unwrap();
    assert!(
        text.starts_with(super::compose::REPLAY_HEADER)
            && text.contains("<turn role=\"model\">\nEcho: one\n</turn>"),
        "{text}"
    );
}

#[tokio::test]
async fn a_usage_limit_waits_without_using_tries() {
    let e = env(quiet());
    let cfg = e.runner.config();
    e.runner.set_limit(
        "aistudio",
        Some(e.clock.now() + 3600.0),
        "Daily limit reached",
        &cfg,
    );
    let id = e.ask("aistudio", "x");
    e.runner.tick().await.unwrap();
    let m = e.message(&id);
    assert_eq!(
        (m.status, m.error_kind.as_deref(), m.tries),
        (Status::Retrying, Some("limit"), 0)
    );
    assert!(m.next_try_at.unwrap() > e.clock.now() + 3000.0);
    assert!(
        m.error
            .unwrap()
            .starts_with("AI Studio's usage limit is reached; it resets in ")
    );
    // The other site is unaffected.
    let g = e.ask("gemini", "y");
    e.runner.tick().await.unwrap();
    assert_eq!(e.message(&g).status, Status::Done);
}

#[tokio::test]
async fn cancelling_a_waiting_answer() {
    let e = env(quiet());
    let id = e.ask("aistudio", "x");
    let m = e.runner.cancel(&id).await.unwrap();
    assert_eq!(
        (m.status, m.error_kind.as_deref()),
        (Status::Cancelled, Some("cancelled"))
    );
    e.runner.tick().await.unwrap();
    assert_eq!(e.runner.status()["state"], "idle");
    let _ = Value::Null;
}

fn with_functions(e: &Env, text: &str) -> String {
    let mut s = Map::new();
    s.insert("functions".into(), json!(["multiply"]));
    s.insert("controls".into(), json!({"switch:Function calling": true}));
    let c = e.store.chat_create("c", &s, None, None, 0).unwrap();
    e.store
        .message_add(&c.id, Role::User, text, &[], Status::Sent, &Map::new())
        .unwrap();
    e.store
        .message_add(&c.id, Role::Model, "", &[], Status::Queued, &Map::new())
        .unwrap()
        .id
}

#[tokio::test]
async fn function_calls_are_answered_here() {
    let e = env(json!({"output_files": false, "stable_ms": 100, "max_function_rounds": 3}));
    let id = with_functions(&e, "sum up #fn");
    e.runner.tick().await.unwrap();
    let m = e.message(&id);
    assert_eq!(m.status, Status::Done, "{:?}", m.error);
    // The result went in as Python's json.dumps wrote it, and the call is kept with the answer.
    assert_eq!(m.text, "Echo: results={\"result\": \"multiply\"}");
    assert_eq!(m.meta["calls"][0]["name"], "multiply");
    assert_eq!(m.meta["calls"][0]["args"], json!({"a": 6, "b": 7}));
    // The declarations went into AI Studio's box.
    let apply = e
        .sites
        .state
        .lock()
        .unwrap()
        .log
        .iter()
        .find(|(a, _, _)| a == "apply")
        .unwrap()
        .2
        .clone();
    assert!(
        apply["texts"]["Function calling"]
            .as_str()
            .unwrap()
            .contains("\"multiply\"")
    );

    // A call the page shows but Jardin can't read is refused, not guessed: one try.
    let bad = with_functions(&e, "broken #fnbad");
    e.runner.tick().await.unwrap();
    let m = e.message(&bad);
    assert_eq!(
        (m.status, m.error_kind.as_deref(), m.tries),
        (Status::Failed, Some("unreadable"), 1)
    );
    assert!(m.error.unwrap().contains("couldn't read its arguments"));

    // A model that keeps calling is stopped after the rounds Settings › Runner allows.
    let looping = with_functions(&e, "loop #fnloop");
    e.runner.tick().await.unwrap();
    let m = e.message(&looping);
    assert_eq!(
        (m.status, m.error_kind.as_deref()),
        (Status::Failed, Some("functions"))
    );
    assert!(m.error.unwrap().contains("still more after 3 rounds"));
}

/// A Gemini app chat with a mode picked, and its first message.
fn gemini_chat(e: &Env, mode: &str, text: &str) -> (String, String) {
    let mut s = Map::new();
    s.insert("provider".into(), json!("gemini"));
    s.insert("model".into(), json!(mode));
    let c = e.store.chat_create("c", &s, None, None, 0).unwrap();
    (c.id.clone(), add_turn(e, &c.id, text))
}

fn add_turn(e: &Env, chat: &str, text: &str) -> String {
    e.store
        .message_add(chat, Role::User, text, &[], Status::Sent, &Map::new())
        .unwrap();
    let id = e
        .store
        .message_add(chat, Role::Model, "", &[], Status::Queued, &Map::new())
        .unwrap()
        .id;
    e.clock.advance(1.0);
    id
}

fn applies(e: &Env, tab: i64) -> usize {
    e.sites
        .sent_to(tab)
        .iter()
        .filter(|a| *a == "apply")
        .count()
}

#[tokio::test]
async fn the_gemini_mode_is_applied_and_checked_every_turn() {
    let e = env(quiet());
    let (chat, first) = gemini_chat(&e, "gemini-neon", "first");
    e.runner.tick().await.unwrap();
    assert_eq!(e.message(&first).status, Status::Done);
    let tab = e.sites.tab_of("gemini.google.com").unwrap();
    assert_eq!(applies(&e, tab), 1);

    // A continued chat with the same settings: applied again all the same, and sent with the
    // mode it left on to compare with.
    let second = add_turn(&e, &chat, "second");
    e.runner.tick().await.unwrap();
    assert_eq!(e.message(&second).status, Status::Done);
    assert_eq!(applies(&e, tab), 2);
    let log = e.sites.state.lock().unwrap().log.clone();
    let start = log.iter().rev().find(|(a, _, _)| a == "startRun").unwrap();
    assert_eq!(start.2["expect"], "gemini-neon");
}

#[tokio::test]
async fn a_gemini_switch_before_sending_fails_at_once() {
    let e = env(quiet());
    let (_, id) = gemini_chat(&e, "gemini-neon", "please #switch-before");
    e.runner.tick().await.unwrap();
    let m = e.message(&id);
    assert_eq!(
        (m.status, m.error_kind.as_deref(), m.tries),
        (Status::Failed, Some("model_switched"), 1)
    );
    assert!(m.error.unwrap().contains("nothing was sent"));
}

#[tokio::test]
async fn a_gemini_switch_during_the_answer_fails_it() {
    let e = env(quiet());
    let (_, id) = gemini_chat(&e, "gemini-neon", "please #switch-during");
    e.runner.tick().await.unwrap();
    let m = e.message(&id);
    assert_eq!(
        (m.status, m.error_kind.as_deref(), m.tries),
        (Status::Failed, Some("model_switched"), 1)
    );
    assert_eq!(
        m.error.as_deref(),
        Some(
            "The Gemini app switched from gemini-neon to Helium during the answer, so the answer was discarded and the run stopped"
        )
    );
    // The half-written answer isn't kept, and the run was stopped in the tab.
    assert_eq!(m.text, "");
    let tab = e.sites.tab_of("gemini.google.com").unwrap();
    assert!(e.sites.sent_to(tab).contains(&"stop".to_string()));
}

#[tokio::test]
async fn ai_studio_settings_are_still_applied_only_when_they_change() {
    let e = env(quiet());
    let first = e.ask("aistudio", "first");
    e.runner.tick().await.unwrap();
    let chat = e.message(&first).chat_id;
    let second = add_turn(&e, &chat, "second");
    e.runner.tick().await.unwrap();
    assert_eq!(e.message(&second).status, Status::Done);
    let tab = e.sites.tab_of("aistudio.google.com").unwrap();
    assert_eq!(applies(&e, tab), 1);
}
