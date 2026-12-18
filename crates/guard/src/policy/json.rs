//! Reading the two bodies the guard looks into (setUserSettings requests, fetchUserInfo
//! answers) so that what it reads is what Google reads.
//!
//! - A key given twice is unreadable: parsers disagree on which one counts (Python's json took
//!   the last, others take the first), so `{"telemetryEnabled": false, "telemetryEnabled": true}`
//!   could look off here and be on at Google.
//! - Google's JSON parser also accepts a field by its proto name (`telemetry_enabled`) and is not
//!   fussy about case, so the telemetry field is looked for under any spelling that differs only
//!   in case, `_` or `-`.

use std::fmt;

use serde::Deserialize;
use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};

/// Parses JSON, refusing a key given twice in any object.
pub(crate) fn parse_strict(bytes: &[u8]) -> Result<Value, String> {
    let mut de = serde_json::Deserializer::from_slice(bytes);
    let v = Strict::deserialize(&mut de).map_err(|e| e.to_string())?;
    de.end().map_err(|e| e.to_string())?;
    Ok(v.0)
}

/// A field's name as Google's parser would also take it: lowercase, without `_` and `-`.
pub(crate) fn loose(name: &str) -> String {
    name.chars()
        .filter(|c| *c != '_' && *c != '-')
        .flat_map(char::to_lowercase)
        .collect()
}

/// Whether any object in `v`, at any depth, has a key that is `name` (loosely) with a value
/// that's true in Python's sense.
pub(crate) fn any_truthy(v: &Value, name: &str) -> bool {
    match v {
        Value::Object(m) => m
            .iter()
            .any(|(k, x)| (loose(k) == name && truthy(x)) || any_truthy(x, name)),
        Value::Array(a) => a.iter().any(|x| any_truthy(x, name)),
        _ => false,
    }
}

/// The keys of `m`, other than `exact`, that are `exact` loosely.
pub(crate) fn other_spellings<'m>(m: &'m Map<String, Value>, exact: &str) -> Vec<&'m str> {
    let want = loose(exact);
    m.keys()
        .filter(|k| k.as_str() != exact && loose(k) == want)
        .map(String::as_str)
        .collect()
}

/// Python's truthiness (the old guard's `if settings.get("telemetryEnabled")`).
pub(crate) fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

struct Strict(Value);

impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: de::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(StrictVisitor).map(Strict)
    }
}

struct StrictVisitor;

impl<'de> Visitor<'de> for StrictVisitor {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("JSON")
    }
    fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
        Ok(Value::Bool(v))
    }
    fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
        Ok(Value::Number(v.into()))
    }
    fn visit_u64<E>(self, v: u64) -> Result<Value, E> {
        Ok(Value::Number(v.into()))
    }
    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Value, E> {
        Number::from_f64(v)
            .map(Value::Number)
            .ok_or_else(|| E::custom("not a JSON number"))
    }
    fn visit_str<E>(self, v: &str) -> Result<Value, E> {
        Ok(Value::String(v.to_owned()))
    }
    fn visit_string<E>(self, v: String) -> Result<Value, E> {
        Ok(Value::String(v))
    }
    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_none<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut out = Vec::new();
        while let Some(Strict(v)) = seq.next_element()? {
            out.push(v);
        }
        Ok(Value::Array(out))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut out = Map::new();
        while let Some(k) = map.next_key::<String>()? {
            if out.contains_key(&k) {
                return Err(de::Error::custom(format!("the key {k:?} is given twice")));
            }
            let Strict(v) = map.next_value()?;
            out.insert(k, v);
        }
        Ok(Value::Object(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict() {
        assert!(parse_strict(br#"{"a":{"b":1,"c":[1,{"d":null}]},"e":"x"}"#).is_ok());
        let e =
            parse_strict(br#"{"userSettings":{"telemetryEnabled":false,"telemetryEnabled":true}}"#)
                .unwrap_err();
        assert!(e.contains("twice"), "{e}");
        assert!(parse_strict(b"{} x").is_err());
        assert!(parse_strict(b"NaN").is_err());
        assert!(parse_strict(b"").is_err());
    }

    #[test]
    fn spellings() {
        assert_eq!(loose("telemetry_enabled"), "telemetryenabled");
        assert_eq!(loose("TelemetryEnabled"), "telemetryenabled");
        let v = parse_strict(br#"{"x":[{"Telemetry-Enabled":1}]}"#).unwrap();
        assert!(any_truthy(&v, "telemetryenabled"));
        let v =
            parse_strict(br#"{"telemetry_enabled":false,"y":{"telemetryEnabled":""}}"#).unwrap();
        assert!(!any_truthy(&v, "telemetryenabled"));
        let m = parse_strict(br#"{"userSettings":{},"user_settings":{}}"#).unwrap();
        assert_eq!(
            other_spellings(m.as_object().unwrap(), "userSettings"),
            ["user_settings"]
        );
    }
}
