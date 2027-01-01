//! The guard's decisions against agy's own recorded traffic (tests/fixtures/agy-traffic-1.5.21.json),
//! ported from AI Studio Local's tests/test_guard.py (one test per check there).

use jardin_guard::{GuardState, Verdict, method_of};
use serde_json::Value;

const CC: &str = "daily-cloudcode-pa.googleapis.com";
const FIXTURE: &str = include_str!("fixtures/agy-traffic-1.5.21.json");

fn events(run: &str) -> Vec<Value> {
    let v: Value = serde_json::from_str(FIXTURE).unwrap();
    v["runs"][run]["events"].as_array().unwrap().clone()
}

/// Replays recorded events: (path, verdict, kind) for every request.
fn replay(events: &[Value], gs: &mut GuardState) -> Vec<(String, Verdict, String)> {
    let mut seen = Vec::new();
    for e in events {
        if let Some(r) = e.get("req") {
            let (m, h, p) = (
                r[0].as_str().unwrap(),
                r[1].as_str().unwrap(),
                r[2].as_str().unwrap(),
            );
            let body = e
                .get("body")
                .and_then(Value::as_str)
                .filter(|b| !b.is_empty());
            let d = gs.decide(m, h, p, body.map(str::as_bytes));
            seen.push((p.to_string(), d.verdict, d.kind.as_str().to_string()));
        } else {
            let r = &e["resp"];
            let (h, p, st, body) = (
                r[0].as_str().unwrap(),
                r[1].as_str().unwrap(),
                r[2].as_u64().unwrap(),
                r[3].as_str().unwrap(),
            );
            gs.saw_response(h, p, st as u16, Some(body.as_bytes()), 0.0);
        }
    }
    seen
}

fn requests_only(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .filter(|e| e.get("req").is_some())
        .cloned()
        .collect()
}

#[test]
fn method_names() {
    assert_eq!(
        method_of("/v1internal:streamGenerateContent?alt=sse"),
        Some("streamGenerateContent")
    );
    assert_eq!(method_of("/v1internal/cascadeNuxes"), Some("cascadeNuxes"));
}

// Stage 1: start, nothing answered. Every upload refused; nothing with content.

#[test]
fn uploads_to_play_googleapis_com_log_are_refused() {
    let seen = replay(&events("requests"), &mut GuardState::default());
    assert!(seen.iter().any(|(p, ..)| p == "/log"));
    assert!(
        seen.iter()
            .filter(|(p, ..)| p == "/log")
            .all(|(_, v, _)| *v == Verdict::Block)
    );
}

#[test]
fn start_up_calls_go_through() {
    let seen = replay(&events("requests"), &mut GuardState::default());
    let startup: Vec<_> = seen
        .iter()
        .filter(|(p, ..)| p.contains("loadCodeAssist") || p.contains("userinfo"))
        .collect();
    assert!(!startup.is_empty());
    assert!(
        startup.iter().all(|(_, v, _)| *v == Verdict::Forward),
        "{startup:?}"
    );
}

// Stage 4b: 'hello' typed. Before agy's own fetchUserInfo answer: held; after: forwarded.

#[test]
fn the_recording_has_model_requests() {
    let seen = replay(&events("s4b"), &mut GuardState::default());
    assert!(seen.iter().any(|(.., k)| k == "content"), "{seen:?}");
}

#[test]
fn model_requests_forwarded_once_telemetry_is_known_off() {
    let seen = replay(&events("s4b"), &mut GuardState::default());
    let content: Vec<_> = seen.iter().filter(|(.., k)| k == "content").collect();
    assert!(
        content.iter().all(|(_, v, _)| *v == Verdict::Forward),
        "{content:?}"
    );
}

#[test]
fn and_held_before_agys_check() {
    let d = GuardState::default().decide(
        "POST",
        CC,
        "/v1internal:streamGenerateContent?alt=sse",
        Some(b"{}"),
    );
    assert_eq!(d.verdict, Verdict::Hold, "{d:?}");
}

#[test]
fn write_trajectory_acls_refused() {
    let seen = replay(&events("s4b"), &mut GuardState::default());
    let acls: Vec<_> = seen
        .iter()
        .filter(|(p, ..)| p.contains("writeTrajectoryAcls"))
        .collect();
    assert!(
        acls.iter().all(|(_, v, _)| *v == Verdict::Block),
        "{acls:?}"
    );
}

// Stage 4c: /config, telemetry switched on, then off.

#[test]
fn switching_telemetry_on_is_refused_off_is_let_through() {
    let seen = replay(&requests_only(&events("s4c")), &mut GuardState::default());
    let sets: Vec<_> = seen
        .iter()
        .filter(|(p, ..)| p.contains("setUserSettings"))
        .map(|(_, v, _)| *v)
        .collect();
    assert_eq!(sets, [Verdict::Block, Verdict::Forward]);
}

// The recording is from a run without the guard, where 'on' did reach Google: agy's next
// fetchUserInfo said so. Had that happened under the guard, the session would have stopped.
#[test]
fn the_recorded_on_answer_would_stop_the_session() {
    let mut gs = GuardState::default();
    replay(&events("s4c"), &mut gs);
    assert!(
        gs.violation()
            .is_some_and(|v| v.contains("telemetry is on")),
        "{:?}",
        gs.violation()
    );
}

// An answer that says telemetry is on, or one that can't be read: the session stops.
fn stops_and_refuses_after(body: &[u8]) {
    let mut g = GuardState::default();
    g.saw_response(CC, "/v1internal:fetchUserInfo", 200, Some(body), 0.0);
    let later = g.decide("POST", CC, "/v1internal:loadCodeAssist", Some(b"{}"));
    assert!(
        g.violation().is_some() && later.verdict == Verdict::Block,
        "{:?} {later:?}",
        g.violation()
    );
}

#[test]
fn telemetry_on_violation_and_everything_refused_after() {
    stops_and_refuses_after(br#"{"userSettings":{"telemetryEnabled":true},"regionCode":"ZZ"}"#);
}

#[test]
fn unreadable_violation_and_everything_refused_after() {
    stops_and_refuses_after(b"<html>");
}

#[test]
fn no_settings_object_violation_and_everything_refused_after() {
    stops_and_refuses_after(br#"{"regionCode":"ZZ"}"#);
}

#[test]
fn an_error_answer_doesnt_open_the_gate_an_off_answer_opens_it_switched_on_later_stops() {
    let mut g = GuardState::default();
    g.saw_response(CC, "/v1internal:fetchUserInfo", 503, Some(b""), 0.0);
    assert!(
        !g.telemetry_ok() && g.violation().is_none(),
        "an error answer doesn't open the gate"
    );
    g.saw_response(
        CC,
        "/v1internal:fetchUserInfo",
        200,
        Some(br#"{"userSettings":{},"regionCode":"ZZ"}"#),
        0.0,
    );
    assert!(g.telemetry_ok(), "an off answer opens it");
    g.saw_response(
        CC,
        "/v1internal:fetchUserInfo",
        200,
        Some(br#"{"userSettings":{"telemetryEnabled":true}}"#),
        0.0,
    );
    assert!(
        g.violation().is_some() && !g.telemetry_ok(),
        "switched on later: stops"
    );
}

// The sign-in terminal: telemetry on (a new account's default) is switched off there, so it
// doesn't stop agy; nothing with content leaves meanwhile, and it can't be switched on.

#[test]
fn sign_in_terminal_the_recorded_config_run_never_stops_agy_open_once_its_off() {
    let mut gs = GuardState::new(false, true);
    replay(&events("s4c"), &mut gs);
    assert!(
        gs.violation().is_none() && gs.telemetry_ok() && !gs.telemetry_on(),
        "{:?}",
        gs.summary()
    );
}

const ON: &[u8] = br#"{"userSettings":{"telemetryEnabled":true},"regionCode":"ZZ"}"#;

fn signin_with_telemetry_on() -> GuardState {
    let mut g = GuardState::new(false, true);
    assert_eq!(
        g.saw_response(CC, "/v1internal:fetchUserInfo", 200, Some(ON), 0.0),
        None
    );
    g
}

#[test]
fn sign_in_terminal_telemetry_on_is_no_violation() {
    let g = signin_with_telemetry_on();
    assert!(
        g.violation().is_none() && g.telemetry_on() && !g.telemetry_ok(),
        "{:?}",
        g.summary()
    );
}

#[test]
fn sign_in_terminal_content_stays_held() {
    let mut g = signin_with_telemetry_on();
    assert_eq!(
        g.decide(
            "POST",
            CC,
            "/v1internal:streamGenerateContent?alt=sse",
            Some(b"{}")
        )
        .verdict,
        Verdict::Hold
    );
}

#[test]
fn sign_in_terminal_uploads_never_leave() {
    let mut g = signin_with_telemetry_on();
    assert_eq!(
        g.decide("POST", "play.googleapis.com", "/log", Some(b"x"))
            .verdict,
        Verdict::Block
    );
}

#[test]
fn sign_in_terminal_switching_it_on_is_refused_off_let_through() {
    let mut g = signin_with_telemetry_on();
    let on = g.decide(
        "POST",
        CC,
        "/v1internal:setUserSettings",
        Some(br#"{"userSettings":{"telemetryEnabled":true}}"#),
    );
    let off = g.decide(
        "POST",
        CC,
        "/v1internal:setUserSettings",
        Some(br#"{"userSettings":{}}"#),
    );
    assert_eq!(
        (on.verdict, off.verdict),
        (Verdict::Block, Verdict::Forward)
    );
}

#[test]
fn sign_in_terminal_an_unreadable_answer_doesnt_stop_it_the_gate_stays_shut_switched_off_the_gate_opens()
 {
    let mut g = signin_with_telemetry_on();
    g.saw_response(CC, "/v1internal:fetchUserInfo", 200, Some(b"<html>"), 0.0);
    assert!(
        g.violation().is_none() && !g.telemetry_ok(),
        "an unreadable answer doesn't stop it"
    );
    g.saw_response(
        CC,
        "/v1internal:fetchUserInfo",
        200,
        Some(br#"{"userSettings":{},"regionCode":"ZZ"}"#),
        0.0,
    );
    assert!(
        g.telemetry_ok() && !g.telemetry_on() && g.summary().signin,
        "{:?}",
        g.summary()
    );
}

// Unknown Google endpoints, Colab, the agent's own tools.

#[test]
fn unknown_cloudcode_method_refused() {
    let d = GuardState::default().decide("POST", CC, "/v1internal:somethingNew", Some(b"{}"));
    assert_eq!(d.verdict, Verdict::Block);
}

#[test]
fn agys_configuration_fetch_get_forwarded_but_nothing_else_there() {
    let mut g = GuardState::default();
    assert_eq!(
        g.decide("GET", "aicode.googleapis.com", "/v1alpha:fetchConfig", None)
            .verdict,
        Verdict::Forward
    );
    assert_eq!(
        g.decide(
            "POST",
            "aicode.googleapis.com",
            "/v1alpha:fetchConfig",
            Some(b"x")
        )
        .verdict,
        Verdict::Block
    );
    assert_eq!(
        g.decide(
            "POST",
            "aicode.googleapis.com",
            "/v1alpha:generate",
            Some(b"x")
        )
        .verdict,
        Verdict::Block
    );
}

#[test]
fn the_plugin_lists_get_forwarded_other_gstatic_paths_refused() {
    let mut g = GuardState::default();
    assert_eq!(
        g.decide(
            "GET",
            "www.gstatic.com",
            "/antigravity/plugins/marketplace.json",
            None
        )
        .verdict,
        Verdict::Forward
    );
    assert_eq!(
        g.decide("GET", "www.gstatic.com", "/other/x.js", None)
            .verdict,
        Verdict::Block
    );
}

#[test]
fn other_google_host_refused() {
    assert_eq!(
        GuardState::default()
            .decide("GET", "www.google.com", "/search?q=x", None)
            .verdict,
        Verdict::Block
    );
}

#[test]
fn colab_off_refused_on_forwarded() {
    let tun = "/tun/m/x";
    assert_eq!(
        GuardState::default()
            .decide("POST", "colab.research.google.com", tun, None)
            .verdict,
        Verdict::Block
    );
    assert_eq!(
        GuardState::new(true, false)
            .decide("POST", "colab.research.google.com", tun, None)
            .verdict,
        Verdict::Forward
    );
}

#[test]
fn colabs_mcp_off_refused_on_forwarded() {
    let host = "colaboratory.googleapis.com";
    assert_eq!(
        GuardState::default()
            .decide("POST", host, "/mcp", Some(b"{}"))
            .verdict,
        Verdict::Block
    );
    assert_eq!(
        GuardState::new(true, false)
            .decide("POST", host, "/mcp", Some(b"{}"))
            .verdict,
        Verdict::Forward
    );
}

#[test]
fn drive_api_off_refused_on_forwarded_and_traversal_blocked() {
    let host = "www.googleapis.com";
    assert_eq!(
        GuardState::default()
            .decide("GET", host, "/drive/v3/files?pageSize=10", None)
            .verdict,
        Verdict::Block
    );
    let mut on = GuardState::new(false, false).with_drive(true);
    for p in [
        "/drive/v3/files?pageSize=10",
        "/drive/v3/files/abc_123-XYZ",
        "/drive/v3/files/abc_123-XYZ/export?mimeType=text%2Fplain",
        "/drive/v3/about?fields=user",
        "/upload/drive/v3/files?uploadType=resumable",
        "/upload/drive/v3/files/abc_123-XYZ?uploadType=resumable",
    ] {
        let d = on.decide("GET", host, p, None);
        assert_eq!(d.verdict, Verdict::Forward, "{p}: {d:?}");
        assert_eq!(d.kind.as_str(), "drive");
    }
    for bad in [
        "/drive/v3/files/../permissions",
        "/gmail/v1/users/me/messages",
        "/storage/v1/b/bucket/o",
        "/drive/v2/files",
    ] {
        let d = on.decide("GET", host, bad, None);
        assert_eq!(d.verdict, Verdict::Block, "{bad}: {d:?}");
    }
}

#[test]
fn the_agents_own_tools_forwarded() {
    assert_eq!(
        GuardState::default()
            .decide("GET", "pypi.org", "/simple/numpy/", None)
            .verdict,
        Verdict::Forward
    );
}

#[test]
fn set_user_settings_that_cant_be_read_refused() {
    let d = GuardState::default().decide("POST", CC, "/v1internal:setUserSettings", Some(b"x"));
    assert_eq!(d.verdict, Verdict::Block);
}

/// What the Python guard (guard_policy.py) decided for every request in the recording, in a
/// session and in the sign-in terminal (tests/fixtures/agy-traffic-1.5.21.decisions.json).
const PYTHON: &str = include_str!("fixtures/agy-traffic-1.5.21.decisions.json");

#[test]
fn every_recorded_request_is_decided_as_the_python_guard_did() {
    let python: Value = serde_json::from_str(PYTHON).unwrap();
    let runs = python["runs"].as_object().unwrap();
    assert_eq!(runs.len(), 8);
    for (name, want) in runs {
        let (signin, run) = match name.strip_prefix("signin:") {
            Some(run) => (true, run),
            None => (false, name.as_str()),
        };
        let mut gs = GuardState::new(false, signin);
        let mut got = Vec::new();
        for e in events(run) {
            if let Some(r) = e.get("req") {
                let body = e
                    .get("body")
                    .and_then(Value::as_str)
                    .filter(|b| !b.is_empty());
                let d = gs.decide(
                    r[0].as_str().unwrap(),
                    r[1].as_str().unwrap(),
                    r[2].as_str().unwrap(),
                    body.map(str::as_bytes),
                );
                got.push(serde_json::json!([
                    d.verdict.as_str(),
                    d.kind.as_str(),
                    d.reason
                ]));
            } else {
                let r = &e["resp"];
                gs.saw_response(
                    r[0].as_str().unwrap(),
                    r[1].as_str().unwrap(),
                    r[2].as_u64().unwrap() as u16,
                    Some(r[3].as_str().unwrap().as_bytes()),
                    0.0,
                );
            }
        }
        assert_eq!(Value::Array(got), want["decisions"], "{name}");
        let mut summary = serde_json::to_value(gs.summary()).unwrap();
        let mut want_summary = want["summary"].clone();
        if gs.violation().is_some() {
            // The one difference: once stopped, the Python guard still let a later "off" answer
            // flip telemetry_ok and telemetry_on (while refusing everything); here a violation is
            // final, and the state stays what stopped the session: telemetry on.
            assert_eq!(
                (&summary["telemetry_ok"], &summary["telemetry_on"]),
                (&Value::Bool(false), &Value::Bool(true)),
                "{name}"
            );
            for k in ["telemetry_ok", "telemetry_on"] {
                summary[k] = Value::Null;
                want_summary[k] = Value::Null;
            }
        }
        assert_eq!(summary, want_summary, "{name}");
    }
}
