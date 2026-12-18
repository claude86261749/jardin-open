//! Declarations and arguments: what the runner sends AI Studio, and what the model sends back.

use serde_json::{Map, Value};

use crate::toolset::FunctionSpec;

/// The server's declarations plus those typed into the chat's settings ("More declarations":
/// a JSON list, `{"functionDeclarations": [...]}`, or one declaration). On a name clash the
/// server's declaration wins. An error is the reason the typed text isn't usable.
pub fn merge_declarations(own: Vec<Value>, text: Option<&str>) -> Result<Vec<Value>, String> {
    let mut extra: Vec<Value> = Vec::new();
    if let Some(text) = text.filter(|t| !t.trim().is_empty()) {
        let parsed: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        extra = match parsed {
            Value::Object(ref o) if o.get("functionDeclarations").is_some_and(Value::is_array) => o
                ["functionDeclarations"]
                .as_array()
                .cloned()
                .unwrap_or_default(),
            Value::Object(_) => vec![parsed],
            Value::Array(a) => a,
            _ => return Err("expected a list of function declarations".into()),
        };
    }
    let names: Vec<Value> = own.iter().filter_map(|d| d.get("name").cloned()).collect();
    let mut out = own;
    out.extend(
        extra
            .into_iter()
            .filter(|d| d.is_object() && !names.contains(d.get("name").unwrap_or(&Value::Null))),
    );
    Ok(out)
}

/// Models send whole numbers as `3.0`: integer parameters (and arrays of integers) get an
/// integer.
pub fn coerce(spec: &FunctionSpec, args: Map<String, Value>) -> Map<String, Value> {
    let whole = |v: &Value| -> Option<Value> {
        let f = v.as_f64().filter(|_| v.is_f64())?;
        (f.fract() == 0.0 && f.abs() < 9.0e15).then(|| Value::from(f as i64))
    };
    args.into_iter()
        .map(|(k, v)| {
            let kind = spec.param_type(&k);
            let items = spec
                .properties()
                .and_then(|p| p.get(&k))
                .and_then(|p| p.get("items"))
                .and_then(|i| i.get("type"));
            let v = match (kind, v) {
                (Some("integer"), v) => whole(&v).unwrap_or(v),
                (Some("array"), Value::Array(a))
                    if items.and_then(Value::as_str) == Some("integer") =>
                {
                    Value::Array(a.into_iter().map(|x| whole(&x).unwrap_or(x)).collect())
                }
                (_, v) => v,
            };
            (k, v)
        })
        .collect()
}

/// Checks the arguments against the declaration as Python's `Signature.bind` did for the
/// built-in functions: every required parameter given, no unknown one. The text is bind's.
pub fn check_bind(spec: &FunctionSpec, args: &Map<String, Value>) -> Result<(), String> {
    let props = spec.properties();
    for req in spec.required() {
        if !args.contains_key(req) {
            return Err(format!(
                "missing a required argument: {}",
                crate::pyfmt::repr_str(req)
            ));
        }
    }
    let known = |k: &str| k == "_ctx" || props.is_some_and(|p| p.contains_key(k));
    if let Some(k) = args.keys().find(|k| !known(k)) {
        return Err(format!(
            "got an unexpected keyword argument {}",
            crate::pyfmt::repr_str(k)
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn spec() -> FunctionSpec {
        FunctionSpec {
            name: "f".into(),
            description: "F".into(),
            parameters: json!({"type": "object", "properties": {
                "a": {"type": "integer"}, "b": {"type": "number"},
                "c": {"type": "array", "items": {"type": "integer"}}}, "required": ["a"]}),
        }
    }

    #[test]
    fn merging() {
        let own = vec![json!({"name": "multiply"})];
        let typed = r#"[{"name": "multiply", "x": 1}, {"name": "mystery"}, 3]"#;
        let out = merge_declarations(own.clone(), Some(typed)).unwrap();
        assert_eq!(
            out,
            vec![json!({"name": "multiply"}), json!({"name": "mystery"})]
        );
        let wrapped = r#"{"functionDeclarations": [{"name": "w"}]}"#;
        assert_eq!(
            merge_declarations(vec![], Some(wrapped)).unwrap(),
            vec![json!({"name": "w"})]
        );
        assert_eq!(
            merge_declarations(vec![], Some(r#"{"name": "one"}"#)).unwrap(),
            vec![json!({"name": "one"})]
        );
        assert_eq!(merge_declarations(own.clone(), Some("  ")).unwrap(), own);
        assert!(merge_declarations(vec![], Some("3")).is_err());
        assert!(merge_declarations(vec![], Some("{")).is_err());
    }

    #[test]
    fn coercing() {
        let args = json!({"a": 2.0, "b": 3.0, "c": [1.0, 2.5], "d": 4.0})
            .as_object()
            .unwrap()
            .clone();
        let out = Value::Object(coerce(&spec(), args));
        assert_eq!(out, json!({"a": 2, "b": 3.0, "c": [1, 2.5], "d": 4.0}));
        assert!(out["a"].is_i64() && out["b"].is_f64());
    }

    #[test]
    fn binding() {
        let ok = json!({"a": 1, "_ctx": null}).as_object().unwrap().clone();
        assert!(check_bind(&spec(), &ok).is_ok());
        let missing = json!({"b": 1}).as_object().unwrap().clone();
        assert_eq!(
            check_bind(&spec(), &missing),
            Err("missing a required argument: 'a'".into())
        );
        let extra = json!({"a": 1, "zz": 1}).as_object().unwrap().clone();
        assert_eq!(
            check_bind(&spec(), &extra),
            Err("got an unexpected keyword argument 'zz'".into())
        );
    }
}
