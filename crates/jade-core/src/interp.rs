//! String interpolation in configs.
//!
//! - `${file:PATH}` inlines a local file (relative to the config file; `~`
//!   expands). One trailing newline is removed, so password and key files work
//!   as-is.
//! - `${env:NAME}` inlines an environment variable; `${env:NAME:-fallback}`
//!   uses `fallback` if it is unset or empty.
//! - `$${` is a literal `${`.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::diag::Diagnostic;

/// Something that can look up environment variables (swappable in tests and FFI).
pub trait Env {
    fn var(&self, name: &str) -> Option<String>;
}

pub struct ProcessEnv;

impl Env for ProcessEnv {
    fn var(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }
}

pub fn expand_tilde(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
        if let Some(home) = home_dir() {
            return home.join(rest);
        }
    } else if path == "~"
        && let Some(home) = home_dir()
    {
        return home;
    }
    PathBuf::from(path)
}

pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from)
}

/// Resolve a local path from the config against `base_dir`.
pub fn resolve_path(base_dir: &Path, path: &str) -> PathBuf {
    let p = expand_tilde(path);
    if p.is_absolute() { p } else { base_dir.join(p) }
}

/// Expand references in every string of `value`, in place.
pub fn interpolate(value: &mut Value, base_dir: &Path, env: &dyn Env) -> Vec<Diagnostic> {
    let mut diags = Vec::new();
    walk(value, &mut String::new(), base_dir, env, &mut diags);
    diags
}

fn walk(v: &mut Value, path: &mut String, base: &Path, env: &dyn Env, diags: &mut Vec<Diagnostic>) {
    match v {
        Value::String(s) => {
            if s.contains("${") {
                match expand(s, base, env) {
                    Ok(new) => *s = new,
                    Err(msg) => diags.push(Diagnostic::error(path.clone(), msg)),
                }
            }
        }
        Value::Array(items) => {
            for (i, item) in items.iter_mut().enumerate() {
                let len = path.len();
                path.push_str(&format!("/{i}"));
                walk(item, path, base, env, diags);
                path.truncate(len);
            }
        }
        Value::Object(map) => {
            for (k, item) in map.iter_mut() {
                let len = path.len();
                path.push('/');
                path.push_str(&k.replace('~', "~0").replace('/', "~1"));
                walk(item, path, base, env, diags);
                path.truncate(len);
            }
        }
        _ => {}
    }
}

/// Expand one string.
pub fn expand(s: &str, base: &Path, env: &dyn Env) -> Result<String, String> {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find("${") {
        // `$${` escapes.
        if pos > 0 && rest.as_bytes()[pos - 1] == b'$' {
            out.push_str(&rest[..pos - 1]);
            out.push_str("${");
            rest = &rest[pos + 2..];
            continue;
        }
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 2..];
        let end = after.find('}').ok_or_else(|| format!("unclosed `${{` in \"{s}\""))?;
        let expr = &after[..end];
        out.push_str(&eval(expr, base, env)?);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

fn eval(expr: &str, base: &Path, env: &dyn Env) -> Result<String, String> {
    let (scheme, arg) = expr
        .split_once(':')
        .ok_or_else(|| format!("bad reference `${{{expr}}}`: use ${{file:PATH}} or ${{env:NAME}}"))?;
    match scheme.trim() {
        "file" => {
            let path = resolve_path(base, arg.trim());
            let mut text =
                std::fs::read_to_string(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            if text.ends_with('\n') {
                text.pop();
                if text.ends_with('\r') {
                    text.pop();
                }
            }
            Ok(text)
        }
        "env" => {
            let (name, fallback) = match arg.split_once(":-") {
                Some((n, f)) => (n.trim(), Some(f)),
                None => (arg.trim(), None),
            };
            match (env.var(name).filter(|v| !v.is_empty()), fallback) {
                (Some(v), _) => Ok(v),
                (None, Some(f)) => Ok(f.to_string()),
                (None, None) => Err(format!("environment variable `{name}` is not set")),
            }
        }
        other => Err(format!("unknown reference type `{other}` in `${{{expr}}}`: use ${{file:PATH}} or ${{env:NAME}}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct MapEnv(HashMap<&'static str, &'static str>);
    impl Env for MapEnv {
        fn var(&self, name: &str) -> Option<String> {
            self.0.get(name).map(|s| s.to_string())
        }
    }

    #[test]
    fn expands_env_and_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("pw.txt"), "hunter2\n").unwrap();
        let env = MapEnv(HashMap::from([("USER_X", "hazel")]));
        let base = dir.path();
        assert_eq!(expand("${file:./pw.txt}", base, &env).unwrap(), "hunter2");
        assert_eq!(expand("hi ${env:USER_X}!", base, &env).unwrap(), "hi hazel!");
        assert_eq!(expand("${env:NOPE:-dflt}", base, &env).unwrap(), "dflt");
        assert_eq!(expand("$${env:USER_X}", base, &env).unwrap(), "${env:USER_X}");
        assert!(expand("${env:NOPE}", base, &env).is_err());
        assert!(expand("${file:missing}", base, &env).is_err());
        assert!(expand("${bogus:x}", base, &env).is_err());
        assert!(expand("${env:X", base, &env).is_err());
    }

    #[test]
    fn reports_json_pointer() {
        let env = MapEnv(HashMap::new());
        let mut v = serde_json::json!({ "os": { "users": { "a/b": { "password": "${env:MISSING}" } } } });
        let d = interpolate(&mut v, Path::new("."), &env);
        assert_eq!(d[0].path, "/os/users/a~1b/password");
    }
}
