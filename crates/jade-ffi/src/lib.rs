//! C ABI for Jade.
//!
//! The whole interface is JSON in, JSON out, so bindings stay tiny:
//!
//! ```c
//! const char *jade_version(void);                       // static, do not free
//! char *jade_call(const char *request_json);            // free with jade_string_free
//! char *jade_call_with_events(const char *request_json,
//!                             void (*on_event)(const char *event_json, void *user),
//!                             void *user);              // free with jade_string_free
//! void jade_string_free(char *s);
//! ```
//!
//! Request: `{ "method": "validate" | "plan" | "apply" | "destroy" | "schema" | "run",
//! "config": <object, or JSONC text>, "base_dir": "...", "interpolate": true,
//! "env": { "NAME": "value" }, "confirm": false }`.
//! `run` takes a `host` config plus `"command"` and `"sudo"`, and returns
//! `{ "code", "stdout", "stderr" }`.
//!
//! Response: `{ "ok": true, "result": ... }` or
//! `{ "ok": false, "error": { "code", "message", "diagnostics"? } }`.
//!
//! Calls block until done; call them off the main thread (the JS SDK uses
//! koffi's async calls). `on_event` is invoked on the calling thread, during the call.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;

use jade_core::engine::Event;
use jade_core::interp::Env;
use jade_core::{Diagnostic, LoadOptions, Loaded};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    method: String,
    #[serde(default)]
    config: Option<Value>,
    #[serde(default)]
    base_dir: Option<PathBuf>,
    #[serde(default = "yes")]
    interpolate: bool,
    #[serde(default)]
    env: HashMap<String, String>,
    #[serde(default)]
    confirm: bool,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    sudo: Option<bool>,
}

fn yes() -> bool {
    true
}

/// Environment lookups: request overrides first, then the process.
struct LayeredEnv<'a>(&'a HashMap<String, String>);

impl Env for LayeredEnv<'_> {
    fn var(&self, name: &str) -> Option<String> {
        self.0.get(name).cloned().or_else(|| std::env::var(name).ok())
    }
}

type EventFn<'a> = dyn FnMut(Value) + 'a;

fn error(code: &str, message: impl Into<String>, diagnostics: Option<&[Diagnostic]>) -> Value {
    let mut e = json!({ "code": code, "message": message.into() });
    if let Some(d) = diagnostics {
        e["diagnostics"] = serde_json::to_value(d).unwrap_or(Value::Null);
    }
    json!({ "ok": false, "error": e })
}

fn load(req: &Request) -> Result<Loaded, Value> {
    let config = req.config.clone().ok_or_else(|| error("bad_request", "`config` is required", None))?;
    let env = LayeredEnv(&req.env);
    let opts = LoadOptions {
        base_dir: req
            .base_dir
            .clone()
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))),
        env: &env,
        interpolate: req.interpolate,
    };
    let res = match config {
        Value::String(text) => jade_core::load::load_str_located(&text, &opts),
        other => jade_core::load_value(other, &opts),
    };
    res.map_err(|d| error("invalid_config", "the config is not valid", Some(&d)))
}

fn event_json(e: &Event) -> Value {
    match e {
        Event::Begin { resource, op } => json!({ "type": "begin", "resource": resource, "op": op }),
        Event::Action(a) => json!({ "type": "action", "action": a }),
        Event::Warning(m) => json!({ "type": "warning", "message": m }),
        Event::Info(m) => json!({ "type": "info", "message": m }),
    }
}

fn handle(request: &str, on_event: &mut EventFn) -> Value {
    let req: Request = match serde_json::from_str(request) {
        Ok(r) => r,
        Err(e) => return error("bad_request", format!("bad request: {e}"), None),
    };
    let mut observer = |e: Event| on_event(event_json(&e));
    let report_value = |r: jade_core::Report| {
        let ok = r.ok();
        let v = serde_json::to_value(&r).unwrap_or(Value::Null);
        if ok {
            json!({ "ok": true, "result": v })
        } else {
            let e = r.error.clone().unwrap();
            json!({ "ok": false, "error": { "code": e.code, "message": e.message, "report": v } })
        }
    };
    match req.method.as_str() {
        "version" => json!({ "ok": true, "result": jade_core::VERSION }),
        "schema" => json!({ "ok": true, "result": jade_core::schema::schema() }),
        "validate" => match load(&req) {
            Ok(l) => json!({ "ok": true, "result": {
                "kind": l.config.kind(),
                "label": l.config.label(),
                "warnings": l.warnings,
            }}),
            Err(e) => e,
        },
        "resolve" => match load(&req) {
            Ok(l) => json!({ "ok": true, "result": l.config }),
            Err(e) => e,
        },
        "plan" => match load(&req) {
            Ok(l) => report_value(jade_core::plan(&l, &mut observer)),
            Err(e) => e,
        },
        "apply" => match load(&req) {
            Ok(l) => report_value(jade_core::apply(&l, &mut observer)),
            Err(e) => e,
        },
        "destroy" => match load(&req) {
            Ok(l) => report_value(jade_core::destroy(&l, req.confirm, &mut observer)),
            Err(e) => e,
        },
        "run" => {
            let loaded = match load(&req) {
                Ok(l) => l,
                Err(e) => return e,
            };
            let jade_core::Config::Host(host) = &loaded.config else {
                return error("bad_request", "`run` needs a `host` config", None);
            };
            let Some(command) = &req.command else {
                return error("bad_request", "`command` is required", None);
            };
            match jade_core::run_command(host, command, req.sudo) {
                Ok(out) => json!({ "ok": true, "result": {
                    "code": out.code,
                    "stdout": out.stdout_str(),
                    "stderr": out.stderr_str(),
                }}),
                Err(e) => error(e.code(), e.to_string(), None),
            }
        }
        other => error("bad_request", format!("unknown method `{other}`"), None),
    }
}

/// Handle a request, never unwinding across the FFI boundary.
pub fn call(request: &str, on_event: &mut EventFn) -> String {
    let out = catch_unwind(AssertUnwindSafe(|| handle(request, on_event))).unwrap_or_else(|p| {
        let msg = p
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| p.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "unknown panic".into());
        error("panic", format!("internal error: {msg}"), None)
    });
    out.to_string()
}

fn to_c(s: String) -> *mut c_char {
    // JSON never contains NUL bytes (they are escaped), so this cannot fail.
    CString::new(s).unwrap_or_else(|_| CString::new("{\"ok\":false}").unwrap()).into_raw()
}

unsafe fn from_c<'a>(p: *const c_char) -> Result<&'a str, String> {
    if p.is_null() {
        return Err("null request".into());
    }
    // SAFETY: the caller passes a valid NUL-terminated string.
    unsafe { CStr::from_ptr(p) }.to_str().map_err(|e| format!("request is not UTF-8: {e}"))
}

/// Jade's version. Static: do not free.
#[unsafe(no_mangle)]
pub extern "C" fn jade_version() -> *const c_char {
    static V: &str = concat!(env!("CARGO_PKG_VERSION"), "\0");
    V.as_ptr() as *const c_char
}

/// Run a request. Free the result with [`jade_string_free`].
///
/// # Safety
/// `request` must be a valid NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jade_call(request: *const c_char) -> *mut c_char {
    match unsafe { from_c(request) } {
        Ok(r) => to_c(call(r, &mut |_| {})),
        Err(e) => to_c(error("bad_request", e, None).to_string()),
    }
}

/// Like [`jade_call`], reporting progress events (JSON) to `on_event` as they happen.
///
/// # Safety
/// `request` must be a valid NUL-terminated UTF-8 string; `on_event`, if not
/// null, must be safe to call with a NUL-terminated string and `user`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jade_call_with_events(
    request: *const c_char,
    on_event: Option<extern "C" fn(*const c_char, *mut c_void)>,
    user: *mut c_void,
) -> *mut c_char {
    let req = match unsafe { from_c(request) } {
        Ok(r) => r,
        Err(e) => return to_c(error("bad_request", e, None).to_string()),
    };
    let mut emit = |v: Value| {
        if let Some(cb) = on_event
            && let Ok(c) = CString::new(v.to_string())
        {
            cb(c.as_ptr(), user);
        }
    };
    to_c(call(req, &mut emit))
}

/// Free a string returned by Jade.
///
/// # Safety
/// `s` must come from [`jade_call`] / [`jade_call_with_events`], or be null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jade_string_free(s: *mut c_char) {
    if !s.is_null() {
        // SAFETY: `s` was created by CString::into_raw in this library.
        drop(unsafe { CString::from_raw(s) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(v: Value) -> Value {
        serde_json::from_str(&call(&v.to_string(), &mut |_| {})).unwrap()
    }

    #[test]
    fn validate_object_and_text() {
        let cfg = json!({ "jade": 1, "kind": "host", "connection": { "type": "ssh", "host": "10.0.0.5" }, "os": { "family": "linux" } });
        let r = req(json!({ "method": "validate", "config": cfg }));
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["result"]["kind"], "host");

        let text = r#"// comment
        { "jade": 1, "kind": "host", "connection": { "type": "ssh", "host": "10.0.0.5" }, "os": { "family": "linux", "bogus": 1 } }"#;
        let r = req(json!({ "method": "validate", "config": text }));
        assert_eq!(r["ok"], false);
        assert_eq!(r["error"]["code"], "invalid_config");
        assert!(r["error"]["diagnostics"].to_string().contains("bogus"));
    }

    #[test]
    fn env_overrides() {
        let cfg = json!({ "jade": 1, "kind": "host", "connection": { "type": "ssh", "host": "${env:JADE_FFI_TEST_HOST}" }, "os": { "family": "linux" } });
        let r = req(json!({ "method": "resolve", "config": cfg, "env": { "JADE_FFI_TEST_HOST": "10.9.8.7" } }));
        assert_eq!(r["result"]["connection"]["host"], "10.9.8.7", "{r}");
    }

    #[test]
    #[cfg(unix)]
    fn run_returns_all_output_and_the_exit_code() {
        let cfg = json!({ "jade": 1, "kind": "host", "connection": { "type": "local" }, "os": { "family": "linux" } });
        let run = |command: &str| req(json!({ "method": "run", "config": cfg, "command": command }));
        let r = run("seq 500; echo oops >&2; exit 3");
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["result"]["code"], 3);
        assert_eq!(r["result"]["stdout"].as_str().unwrap().lines().count(), 500);
        assert_eq!(r["result"]["stderr"], "oops\n");
        assert_eq!(req(json!({ "method": "run", "config": cfg }))["error"]["code"], "bad_request");
    }

    #[test]
    fn bad_requests() {
        assert_eq!(req(json!({ "method": "nope" }))["error"]["code"], "bad_request");
        let r: Value = serde_json::from_str(&call("not json", &mut |_| {})).unwrap();
        assert_eq!(r["error"]["code"], "bad_request");
    }

    #[test]
    fn c_abi_round_trip() {
        let input = CString::new(json!({ "method": "version" }).to_string()).unwrap();
        unsafe {
            let out = jade_call(input.as_ptr());
            let s = CStr::from_ptr(out).to_str().unwrap().to_string();
            jade_string_free(out);
            assert!(s.contains(env!("CARGO_PKG_VERSION")));
            assert_eq!(CStr::from_ptr(jade_version()).to_str().unwrap(), env!("CARGO_PKG_VERSION"));
        }
    }
}
