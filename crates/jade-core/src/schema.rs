//! JSON Schema generation.
//!
//! The schema is generated from the spec types with `schemars`, then tidied:
//! tagged unions (`kind`, `type`, `via`, `family`) are rewritten from `oneOf`
//! into `if`/`then` chains keyed on the tag. That gives editors precise
//! completions and errors ("unknown property `iso` in VmSource clone") instead
//! of "matches none of the alternatives", and lets Jade reuse the same schema
//! for its own validation.

use serde_json::{Map, Value, json};

use crate::spec::Config;

pub const SCHEMA_ID: &str = "https://raw.githubusercontent.com/hazelcaffe/jade/main/schema/jade.schema.json";

/// The schema as schemars generates it (tagged unions as `oneOf`), minus the
/// `null` alternatives. Used to generate the TypeScript types.
pub fn raw() -> Value {
    let schema = schemars::schema_for!(Config);
    let mut v = serde_json::to_value(schema).expect("schema serializes");
    strip_null(&mut v);
    v
}

/// The Jade JSON Schema (draft 2020-12), for editors and validation.
pub fn schema() -> Value {
    let mut v = raw();
    allow_references(&mut v);
    if let Value::Object(root) = &mut v {
        root.insert("$id".into(), json!(SCHEMA_ID));
        let defs = root.get("$defs").cloned().unwrap_or(Value::Null);
        let defs = defs.as_object().cloned().unwrap_or_default();
        rewrite(&mut v, &defs);
    }
    v
}

/// Pretty-printed schema text, ending in a newline.
pub fn schema_string() -> String {
    let mut s = serde_json::to_string_pretty(&schema()).expect("schema serializes");
    s.push('\n');
    s
}

fn rewrite(v: &mut Value, defs: &Map<String, Value>) {
    match v {
        Value::Object(map) => {
            if let Some(Value::Array(branches)) = map.get("oneOf")
                && let Some(tag) = common_tag(branches, defs)
            {
                let branches = branches.clone();
                map.remove("oneOf");
                let mut values = Vec::new();
                let mut chain = Vec::new();
                for b in &branches {
                    let val = tag_value(b, &tag, defs).expect("checked by common_tag");
                    values.push(val.clone());
                    let mut then = b.clone();
                    if let Value::Object(t) = &mut then {
                        // The tag is checked by the `enum` below.
                        t.remove("description");
                    }
                    chain.push(json!({
                        "if": { "properties": { &tag: { "const": val } }, "required": [&tag] },
                        "then": then
                    }));
                }
                map.insert("type".into(), json!("object"));
                map.insert("required".into(), json!([tag.clone()]));
                let mut props = Map::new();
                let descs: Vec<String> = branches
                    .iter()
                    .zip(&values)
                    .filter_map(|(b, val)| {
                        b.get("description")
                            .and_then(Value::as_str)
                            .map(|d| format!("`{}`: {d}", val.as_str().unwrap_or_default()))
                    })
                    .collect();
                let mut tag_schema = json!({ "enum": values });
                if !descs.is_empty() {
                    tag_schema["description"] = json!(descs.join("\n"));
                }
                props.insert(tag.clone(), tag_schema);
                map.insert("properties".into(), Value::Object(props));
                map.insert("allOf".into(), Value::Array(chain));
            }
            for (_, child) in map.iter_mut() {
                rewrite(child, defs);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|i| rewrite(i, defs)),
        _ => {}
    }
}

/// Optional fields are simply left out in Jade configs; `null` is never
/// meaningful. Remove the `null` alternatives schemars adds for `Option`, so
/// editors and generated TypeScript types show `field?: T`, not `T | null`.
fn strip_null(v: &mut Value) {
    match v {
        Value::Object(map) => {
            if let Some(Value::Array(types)) = map.get_mut("type") {
                types.retain(|t| t != "null");
                if types.len() == 1 {
                    let t = types[0].clone();
                    map.insert("type".into(), t);
                }
            }
            if let Some(Value::Array(any)) = map.get_mut("anyOf") {
                any.retain(|b| b.get("type").and_then(Value::as_str) != Some("null"));
                if any.len() == 1
                    && let Value::Object(only) = any.remove(0)
                {
                    map.remove("anyOf");
                    for (k, val) in only {
                        map.entry(k).or_insert(val);
                    }
                }
            }
            for (_, child) in map.iter_mut() {
                strip_null(child);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(strip_null),
        _ => {}
    }
}

/// A value may be a whole `${file:...}` / `${env:...}` reference, expanded
/// before validation. Let every string pattern accept one, so editors don't
/// flag them.
pub const REFERENCE_PATTERN: &str = r"^\$\{(?:file|env):[^}]+\}$";

fn allow_references(v: &mut Value) {
    match v {
        Value::Object(map) => {
            if let Some(Value::String(p)) = map.get_mut("pattern") {
                *p = format!("{REFERENCE_PATTERN}|{p}");
            }
            for (_, child) in map.iter_mut() {
                allow_references(child);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(allow_references),
        _ => {}
    }
}

fn resolve<'a>(v: &'a Value, defs: &'a Map<String, Value>) -> &'a Value {
    if let Some(r) = v.get("$ref").and_then(Value::as_str)
        && let Some(name) = r.strip_prefix("#/$defs/")
        && let Some(d) = defs.get(name)
    {
        return d;
    }
    v
}

fn tag_value(branch: &Value, tag: &str, defs: &Map<String, Value>) -> Option<Value> {
    let b = resolve(branch, defs);
    b.get("properties")?.get(tag)?.get("const").cloned()
}

/// The property that tells the branches apart: a string `const` in every
/// branch, with a different value in each.
fn common_tag(branches: &[Value], defs: &Map<String, Value>) -> Option<String> {
    let first = resolve(branches.first()?, defs);
    let props = first.get("properties")?.as_object()?;
    props.iter().filter(|(_, p)| p.get("const").is_some_and(Value::is_string)).map(|(k, _)| k.clone()).find(|k| {
        let vals: Vec<Value> = branches.iter().filter_map(|b| tag_value(b, k, defs)).collect();
        let distinct: std::collections::BTreeSet<String> = vals.iter().map(|v| v.to_string()).collect();
        vals.len() == branches.len() && distinct.len() == vals.len()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_is_tagged_on_kind() {
        let s = schema();
        assert_eq!(s["properties"]["kind"]["enum"], json!(["host", "pve-vm", "pve-lxc", "docker"]));
        assert!(s.get("oneOf").is_none());
    }

    #[test]
    fn no_oneof_left_for_tagged_unions() {
        let text = schema_string();
        let v: Value = serde_json::from_str(&text).unwrap();
        fn find(v: &Value, out: &mut Vec<String>, path: String) {
            match v {
                Value::Object(m) => {
                    if m.contains_key("oneOf") {
                        out.push(path.clone());
                    }
                    for (k, c) in m {
                        find(c, out, format!("{path}/{k}"));
                    }
                }
                Value::Array(a) => a.iter().enumerate().for_each(|(i, c)| find(c, out, format!("{path}/{i}"))),
                _ => {}
            }
        }
        let mut left = Vec::new();
        find(&v, &mut left, String::new());
        // Left: plain enums with documented values, and the untagged
        // string-or-object `exec` unions.
        for p in &left {
            let node = v.pointer(p).unwrap();
            let all_const =
                node["oneOf"].as_array().unwrap().iter().all(|b| b.get("const").is_some() || b.get("enum").is_some());
            assert!(all_const || p.contains("Exec"), "unexpected oneOf at {p}");
        }
    }
}
