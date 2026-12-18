//! Function declarations: the server's functions plus those typed into a chat's settings.

use serde_json::Value;

/// AI Studio's run-settings switch for function calling, and its declarations box.
pub const FUNCTION_LABEL: &str = "Function calling";
pub const FUNCTION_SWITCH: &str = "switch:Function calling";

/// The server's declarations plus those typed into the chat's settings (a JSON list,
/// `{"functionDeclarations": [...]}`, or one declaration). The server's win a name both have.
pub fn merge_declarations(own: Vec<Value>, typed: Option<&Value>) -> Result<Vec<Value>, String> {
    let extra: Vec<Value> = match typed {
        None | Some(Value::Null) => vec![],
        Some(Value::String(text)) if text.trim().is_empty() => vec![],
        Some(Value::String(text)) => {
            match serde_json::from_str::<Value>(text).map_err(|e| e.to_string())? {
                Value::Object(o) => match o.get("functionDeclarations") {
                    Some(Value::Array(a)) => a.clone(),
                    _ => vec![Value::Object(o)],
                },
                Value::Array(a) => a,
                _ => return Err("expected a list of function declarations".into()),
            }
        }
        Some(_) => return Err("expected a list of function declarations".into()),
    };
    let names: Vec<Value> = own.iter().filter_map(|d| d.get("name").cloned()).collect();
    let mut out = own;
    out.extend(
        extra
            .into_iter()
            .filter(|d| d.is_object() && !names.contains(d.get("name").unwrap_or(&Value::Null))),
    );
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn merging() {
        let own = vec![json!({"name": "a", "x": 1})];
        let typed = json!(r#"[{"name": "a", "x": 2}, {"name": "b"}, 5]"#);
        assert_eq!(
            merge_declarations(own.clone(), Some(&typed)).unwrap(),
            vec![json!({"name": "a", "x": 1}), json!({"name": "b"})]
        );
        let wrapped = json!(r#"{"functionDeclarations": [{"name": "c"}]}"#);
        assert_eq!(
            merge_declarations(vec![], Some(&wrapped)).unwrap(),
            vec![json!({"name": "c"})]
        );
        assert_eq!(
            merge_declarations(vec![], Some(&json!(r#"{"name": "d"}"#))).unwrap(),
            vec![json!({"name": "d"})]
        );
        assert_eq!(
            merge_declarations(own.clone(), Some(&json!("  "))).unwrap(),
            own
        );
        assert!(merge_declarations(vec![], Some(&json!("{nope"))).is_err());
        assert!(merge_declarations(vec![], Some(&json!("5"))).is_err());
    }
}
