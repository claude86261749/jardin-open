use serde_json::json;

use super::*;
use crate::testing::FakeFunctions;

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

#[test]
fn registry() {
    let p = Providers::new();
    assert_eq!(p.ids(), ["aistudio", "gemini"]);
    assert_eq!(p.get("nope").id(), "aistudio");
    assert_eq!(
        p.of_settings(&obj(json!({"provider": "gemini"}))).id(),
        "gemini"
    );
    assert_eq!(p.of_settings(&Map::new()).id(), "aistudio");
    assert_eq!(
        p.of_url(Some("https://gemini.google.com/u/1/app")).id(),
        "gemini"
    );
    assert_eq!(
        p.of_url(Some("http://localhost:9100/prompts/x")).id(),
        "aistudio"
    );
    assert_eq!(
        (p.get("aistudio").caps_key(), p.get("gemini").caps_key()),
        ("capabilities".into(), "capabilities:gemini".into())
    );
    assert_eq!(p.get("gemini").defaults_key(), "defaults:gemini");
    assert_eq!(capitalized(p.get("gemini").label()), "The Gemini app");
}

#[test]
fn addresses_follow_the_account() {
    let a = AiStudio;
    let g = Gemini;
    let mut cfg = RunnerSettings {
        aistudio_url: "http://localhost:9100/prompts/new_chat".into(),
        ..Default::default()
    };
    assert_eq!(
        a.target_url(Some("http://localhost:9100/u/1/prompts/abc"), &cfg),
        "http://localhost:9100/u/1/prompts/new_chat"
    );
    assert_eq!(
        a.target_url(None, &cfg),
        "http://localhost:9100/prompts/new_chat"
    );
    cfg.aistudio_url = "http://localhost:9100/u/2/prompts/new_chat".into();
    assert_eq!(
        a.target_url(Some("http://localhost:9100/u/1/prompts/abc"), &cfg),
        "http://localhost:9100/u/2/prompts/new_chat"
    );
    cfg.chat_accounts = vec![json!({"n": 3, "label": "Work"})];
    cfg.chat_account = 3;
    assert_eq!(
        a.target_url(None, &cfg),
        "http://localhost:9100/u/3/prompts/new_chat"
    );
    assert_eq!(
        g.target_url(None, &cfg),
        "https://gemini.google.com/u/3/app"
    );
    assert_eq!(
        g.usage_url(&cfg).unwrap(),
        "https://gemini.google.com/u/3/usage"
    );
    let cfg = RunnerSettings::default();
    assert_eq!(
        g.target_url(Some("https://gemini.google.com/u/4/app/abc"), &cfg),
        "https://gemini.google.com/u/4/app"
    );
    assert_eq!(
        g.target_url(Some("https://aistudio.google.com/u/4/prompts/x"), &cfg),
        "https://gemini.google.com/app"
    );
    assert!(g.on_chat_page(Some("https://gemini.google.com/u/1/app?hl=en")));
    assert!(!g.on_chat_page(Some("https://gemini.google.com/app/1234abcd")));
    assert!(a.on_chat_page(Some("https://aistudio.google.com/prompts/new_chat")));
    assert!(!a.on_chat_page(Some("https://aistudio.google.com/library")));
}

#[test]
fn ai_studio_run_settings() {
    let f = FakeFunctions::default();
    let cfg = RunnerSettings {
        output_files: false,
        ..Default::default()
    };
    let s = obj(json!({
        "model": "m", "system": " Be brief. ",
        "controls": {"safety:Harassment": 3, "switch:Function calling": true, "switch:Grounding with Google Search": true, "x": 1},
        "texts": {"Function calling": "[{\"name\": \"mystery\"}]"},
        "functions": ["multiply", "gone"],
        "skills": [{"id": "s", "name": "S", "text": "skill text"}],
    }));
    let r = AiStudio.run_settings(&s, &cfg, &f).unwrap();
    let p = &r.payload;
    assert_eq!(p["safetyOff"], true);
    assert!(
        p["controls"].get("safety:Harassment").is_none(),
        "safety filters are always off"
    );
    let keys: Vec<&String> = p["controls"].as_object().unwrap().keys().collect();
    assert_eq!(
        keys[..2],
        [
            "switch:Grounding with Google Search",
            "switch:Grounding with Google Maps"
        ],
        "grounding goes off first"
    );
    assert_eq!(p["controls"]["switch:Grounding with Google Search"], false);
    assert!(
        p["system"]
            .as_str()
            .unwrap()
            .starts_with("Be brief.\n\nThese skills are switched on")
    );
    let declared: Value =
        serde_json::from_str(p["texts"]["Function calling"].as_str().unwrap()).unwrap();
    assert_eq!(declared, json!([{"name": "multiply"}, {"name": "mystery"}]));
    assert_eq!(
        r.warnings,
        [
            "The server function gone doesn't exist any more",
            "Grounding with Google Search was turned off: AI Studio doesn't allow it together with function calling"
        ]
    );
    // Without the switch, nothing is declared; with files on, their instructions join the system.
    let cfg = RunnerSettings::default();
    let r = AiStudio
        .run_settings(&obj(json!({"functions": ["multiply"]})), &cfg, &f)
        .unwrap();
    assert!(r.payload["texts"].as_object().unwrap().is_empty());
    assert_eq!(r.payload["system"], crate::house::FILES);
    let bad = obj(
        json!({"functions": ["multiply"], "controls": {"switch:Function calling": true}, "texts": {"Function calling": "{nope"}}),
    );
    let e = AiStudio.run_settings(&bad, &cfg, &f).unwrap_err();
    assert_eq!(e.kind, crate::extension::Kind::Config);
    assert!(
        e.message
            .starts_with("The extra function declarations aren't valid: ")
    );
    // No system instructions and no extras: the page's are left alone.
    let r = AiStudio
        .run_settings(
            &Map::new(),
            &RunnerSettings {
                output_files: false,
                ..Default::default()
            },
            &f,
        )
        .unwrap();
    assert_eq!(r.payload["system"], Value::Null);
}

#[test]
fn gemini_run_settings_and_preamble() {
    let f = FakeFunctions::default();
    let cfg = RunnerSettings::default();
    let s = obj(
        json!({"model": "4 Neon", "system": "Mine", "controls": {"select:Thinking level": "High", "switch:Function calling": true}}),
    );
    let r = Gemini.run_settings(&s, &cfg, &f).unwrap();
    assert_eq!(
        r.payload,
        json!({"model": "4 Neon", "texts": {}, "controls": {"select:Thinking level": "High"}})
    );
    let pre = Gemini.preamble(&s, &cfg);
    assert!(pre.starts_with(crate::house::PLAIN) && pre.ends_with("\n\nMine"));
    assert_eq!(AiStudio.preamble(&s, &cfg), "");
}

#[test]
fn polls_per_site() {
    let poll = obj(json!({"running": true, "errors": [], "turns": ["<div>"]}));
    let mut out = Map::new();
    AiStudio.read_poll(
        &poll,
        &obj(json!({"calls": [{"name": "f"}], "queuedTurn": true})),
        &mut out,
    );
    assert_eq!(
        Value::Object(out),
        json!({"calls": [{"name": "f"}], "queued": true})
    );
    let mut out = Map::new();
    Gemini.read_poll(
        &obj(json!({"running": false, "turns": ["<div>"]})),
        &obj(json!({"finished": false, "turnError": null})),
        &mut out,
    );
    assert_eq!(
        Value::Object(out),
        json!({"widgets": [], "images": 0, "running": true})
    );
}
