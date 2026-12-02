//! PVE REST API client.

use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value;

use super::{Method, urlencode};
use crate::error::{Error, Result};
use crate::spec::{PveApiAccess, PveAuth};

pub struct RestClient {
    agent: ureq::Agent,
    base: String,
    auth: Auth,
}

enum Auth {
    Token(String),
    /// (cookie, csrf, issued at), renewed before the two-hour expiry.
    Ticket {
        session: Mutex<(String, String, std::time::Instant)>,
        user: String,
        password: String,
    },
}

impl RestClient {
    pub fn connect(a: &PveApiAccess) -> Result<Self> {
        let mut tls = ureq::tls::TlsConfig::builder()
            .provider(ureq::tls::TlsProvider::NativeTls)
            .disable_verification(!a.verify_tls);
        if let Some(ca) = &a.ca_file {
            let path = crate::interp::expand_tilde(ca);
            let pem = std::fs::read(&path)
                .map_err(|e| Error::Connect(format!("cannot read CA file {}: {e}", path.display())))?;
            let certs: Vec<_> = ureq::tls::parse_pem(&pem)
                .filter_map(|i| match i {
                    Ok(ureq::tls::PemItem::Certificate(c)) => Some(c),
                    _ => None,
                })
                .collect();
            tls = tls.root_certs(ureq::tls::RootCerts::new_with_certs(&certs));
        }
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .tls_config(tls.build())
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_global(Some(Duration::from_secs(300)))
            .build()
            .into();
        let base = format!("{}/api2/json", a.url.trim_end_matches('/'));
        let auth = match &a.auth {
            PveAuth::Token(t) => Auth::Token(format!("PVEAPIToken={}={}", t.id, t.secret)),
            PveAuth::Password(p) => {
                let (cookie, csrf) = login(&agent, &base, &p.user, &p.password)?;
                Auth::Ticket {
                    session: Mutex::new((cookie, csrf, std::time::Instant::now())),
                    user: p.user.clone(),
                    password: p.password.clone(),
                }
            }
        };
        let client = RestClient { agent, base, auth };
        // Fail fast on bad credentials or URL.
        client.call(Method::Get, "/version", &[])?;
        Ok(client)
    }

    pub fn describe(&self) -> String {
        format!("PVE API {}", self.base.trim_end_matches("/api2/json"))
    }

    /// A `multipart/form-data` POST with one file, for storage uploads.
    pub fn upload(
        &self,
        path: &str,
        fields: &[(&str, &str)],
        file_field: &str,
        file_name: &str,
        data: &[u8],
    ) -> Result<Value> {
        let boundary = format!("----jade{:016x}", data.len() as u64 ^ 0x5eed_1a7e_c0ff_ee00);
        let mut body: Vec<u8> = Vec::with_capacity(data.len() + 512);
        for (k, v) in fields {
            body.extend(
                format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n").as_bytes(),
            );
        }
        body.extend(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{file_field}\"; filename=\"{file_name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(data);
        body.extend(format!("\r\n--{boundary}--\r\n").as_bytes());
        self.send(Method::Post, path, &format!("multipart/form-data; boundary={boundary}"), &body)
    }

    pub fn call(&self, method: Method, path: &str, params: &[(String, String)]) -> Result<Value> {
        let query = encode_form(params);
        if matches!(method, Method::Get | Method::Delete) {
            let path = if query.is_empty() { path.to_string() } else { format!("{path}?{query}") };
            self.send(method, &path, "", &[])
        } else {
            self.send(method, path, "application/x-www-form-urlencoded", query.as_bytes())
        }
    }

    fn send(&self, method: Method, path: &str, content_type: &str, body: &[u8]) -> Result<Value> {
        let url = format!("{}{}", self.base, path);
        let path = path.split('?').next().unwrap_or(path);
        let (auth_header, cookie, csrf): (Option<String>, Option<String>, Option<String>) = match &self.auth {
            Auth::Token(t) => (Some(t.clone()), None, None),
            Auth::Ticket { session, user, password } => {
                let mut s = session.lock().unwrap();
                if s.2.elapsed() > Duration::from_secs(90 * 60) {
                    let (c, x) = login(&self.agent, &self.base, user, password)?;
                    *s = (c, x, std::time::Instant::now());
                }
                (None, Some(s.0.clone()), Some(s.1.clone()))
            }
        };

        macro_rules! with_auth {
            ($req:expr) => {{
                let mut r = $req;
                if let Some(h) = &auth_header {
                    r = r.header("Authorization", h);
                }
                if let Some(c) = &cookie {
                    r = r.header("Cookie", &format!("PVEAuthCookie={c}"));
                }
                if let Some(x) = &csrf {
                    if method != Method::Get {
                        r = r.header("CSRFPreventionToken", x);
                    }
                }
                r
            }};
        }

        let resp = match method {
            Method::Get => with_auth!(self.agent.get(&url)).call(),
            Method::Delete => with_auth!(self.agent.delete(&url)).call(),
            Method::Post => with_auth!(self.agent.post(&url)).header("Content-Type", content_type).send(body),
            Method::Put => with_auth!(self.agent.put(&url)).header("Content-Type", content_type).send(body),
        }
        .map_err(|e| Error::Connect(format!("{}: {e}", self.describe())))?;

        let status = resp.status();
        let body = resp.into_body().read_to_string().unwrap_or_default();
        let json: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        if status.is_success() {
            return Ok(json.get("data").cloned().unwrap_or(Value::Null));
        }
        let mut msg = format!("{method:?} {path}: HTTP {}", status.as_u16());
        if let Some(reason) = status.canonical_reason() {
            msg.push_str(&format!(" {reason}"));
        }
        if let Some(m) = json.get("message").and_then(Value::as_str) {
            msg.push_str(&format!(": {}", m.trim()));
        }
        if let Some(errs) = json.get("errors").and_then(Value::as_object) {
            for (k, v) in errs {
                msg.push_str(&format!("\n  {k}: {}", v.as_str().unwrap_or(&v.to_string()).trim()));
            }
        }
        if status.as_u16() == 401 {
            msg.push_str("\n  (check the API token or password)");
        } else if status.as_u16() == 403 {
            msg.push_str(
                "\n  (the token or user lacks a permission; tokens with privilege separation need their own ACLs)",
            );
        }
        Err(Error::Pve(msg))
    }
}

fn login(agent: &ureq::Agent, base: &str, user: &str, password: &str) -> Result<(String, String)> {
    let body = encode_form(&[("username".into(), user.into()), ("password".into(), password.into())]);
    let resp = agent
        .post(&format!("{base}/access/ticket"))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .send(body.as_bytes())
        .map_err(|e| Error::Connect(format!("PVE login: {e}")))?;
    let ok = resp.status().is_success();
    let text = resp.into_body().read_to_string().unwrap_or_default();
    if !ok {
        return Err(Error::Connect(format!(
            "PVE login as {user} failed (wrong user/password, or the account needs 2FA)"
        )));
    }
    let v: Value = serde_json::from_str(&text).map_err(|e| Error::Pve(format!("bad login response: {e}")))?;
    let d = &v["data"];
    match (d["ticket"].as_str(), d["CSRFPreventionToken"].as_str()) {
        (Some(t), Some(c)) => Ok((t.to_string(), c.to_string())),
        _ => Err(Error::Connect(format!("PVE login as {user} returned no ticket (2FA accounts are not supported)"))),
    }
}

/// `application/x-www-form-urlencoded`, keeping repeated keys.
pub fn encode_form(params: &[(String, String)]) -> String {
    params.iter().map(|(k, v)| format!("{}={}", urlencode(k), urlencode(v))).collect::<Vec<_>>().join("&")
}
