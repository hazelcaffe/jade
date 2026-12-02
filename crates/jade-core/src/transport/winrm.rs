//! WinRM (WS-Management remote shell) with Basic auth.
//!
//! Implements the minimal WinRS flow: Create shell → Command → Send stdin →
//! Receive until done → Signal terminate → Delete shell.

use std::time::Duration;

use base64::Engine as _;
use sha2::{Digest, Sha256};

use super::{ExecOutput, RawExec};
use crate::error::{Error, Result};

pub struct WinrmExec {
    agent: ureq::Agent,
    url: String,
    auth: String,
    label: String,
}

const SHELL_URI: &str = "http://schemas.microsoft.com/wbem/wsman/1/windows/shell/cmd";
const NS: &str = r#"xmlns:s="http://www.w3.org/2003/05/soap-envelope" xmlns:wsa="http://schemas.xmlsoap.org/ws/2004/08/addressing" xmlns:wsman="http://schemas.dmtf.org/wbem/wsman/1/wsman.xsd" xmlns:rsp="http://schemas.microsoft.com/wbem/wsman/1/windows/shell" xmlns:p="http://schemas.microsoft.com/wbem/wsman/1/wsman.xsd""#;

impl WinrmExec {
    pub fn connect(host: &str, port: u16, https: bool, user: &str, password: &str, verify_tls: bool) -> Result<Self> {
        let scheme = if https { "https" } else { "http" };
        let url = format!("{scheme}://{host}:{port}/wsman");
        let tls = ureq::tls::TlsConfig::builder()
            .provider(ureq::tls::TlsProvider::NativeTls)
            .disable_verification(!verify_tls)
            .build();
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .tls_config(tls)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(15)))
            .build()
            .into();
        let auth = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}")));
        let me = WinrmExec { agent, url, auth, label: format!("winrm {user}@{host}:{port}") };
        // Prove the credentials work now, not halfway through a run.
        let shell = me.create_shell()?;
        me.delete_shell(&shell);
        Ok(me)
    }

    fn post(&self, action: &str, selector: Option<&str>, body: &str, options: &str) -> Result<String> {
        let id = message_id();
        let selector = selector
            .map(|s| {
                format!(r#"<wsman:SelectorSet><wsman:Selector Name="ShellId">{s}</wsman:Selector></wsman:SelectorSet>"#)
            })
            .unwrap_or_default();
        let envelope = format!(
            r#"<?xml version="1.0" encoding="utf-8"?><s:Envelope {NS}><s:Header><wsa:To>{url}</wsa:To><wsman:ResourceURI s:mustUnderstand="true">{SHELL_URI}</wsman:ResourceURI><wsa:ReplyTo><wsa:Address s:mustUnderstand="true">http://schemas.xmlsoap.org/ws/2004/08/addressing/role/anonymous</wsa:Address></wsa:ReplyTo><wsa:Action s:mustUnderstand="true">{action}</wsa:Action><wsman:MaxEnvelopeSize s:mustUnderstand="true">512000</wsman:MaxEnvelopeSize><wsa:MessageID>uuid:{id}</wsa:MessageID><wsman:Locale xml:lang="en-US" s:mustUnderstand="false"/><wsman:OperationTimeout>PT60S</wsman:OperationTimeout>{selector}{options}</s:Header><s:Body>{body}</s:Body></s:Envelope>"#,
            url = self.url
        );
        let resp = self
            .agent
            .post(&self.url)
            .header("Authorization", &self.auth)
            .header("Content-Type", "application/soap+xml;charset=UTF-8")
            .send(envelope.as_bytes())
            .map_err(|e| Error::Connect(format!("{}: {e}", self.label)))?;
        let status = resp.status().as_u16();
        let text = resp.into_body().read_to_string().unwrap_or_default();
        match status {
            200 => Ok(text),
            401 => Err(Error::Connect(format!(
                "{}: 401 unauthorized. Check the credentials, and that Basic auth is enabled (`winrm set winrm/config/service/auth @{{Basic=\"true\"}}`)",
                self.label
            ))),
            _ => {
                // An OperationTimeout fault on Receive just means "no output yet".
                if text.contains("2150858793") {
                    return Ok(String::new());
                }
                let reason = between(&text, "<s:Text", "</s:Text>")
                    .and_then(|t| t.split_once('>').map(|(_, r)| r.to_string()))
                    .unwrap_or(text);
                Err(Error::Connect(format!("{}: HTTP {status}: {reason}", self.label)))
            }
        }
    }

    fn create_shell(&self) -> Result<String> {
        let opts = r#"<wsman:OptionSet><wsman:Option Name="WINRS_NOPROFILE">TRUE</wsman:Option><wsman:Option Name="WINRS_CODEPAGE">65001</wsman:Option></wsman:OptionSet>"#;
        let body = "<rsp:Shell><rsp:InputStreams>stdin</rsp:InputStreams><rsp:OutputStreams>stdout stderr</rsp:OutputStreams></rsp:Shell>";
        let resp = self.post("http://schemas.xmlsoap.org/ws/2004/09/transfer/Create", None, body, opts)?;
        find_selector(&resp, "ShellId")
            .or_else(|| between(&resp, "<rsp:ShellId>", "</rsp:ShellId>"))
            .ok_or_else(|| Error::Connect(format!("{}: no ShellId in response", self.label)))
    }

    fn delete_shell(&self, shell: &str) {
        let _ = self.post("http://schemas.xmlsoap.org/ws/2004/09/transfer/Delete", Some(shell), "", "");
    }
}

fn message_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let seed = format!("{:?}{}{}", std::time::SystemTime::now(), std::process::id(), N.fetch_add(1, Ordering::Relaxed));
    let h = hex::encode(&Sha256::digest(seed.as_bytes())[..16]);
    format!("{}-{}-4{}-a{}-{}", &h[0..8], &h[8..12], &h[13..16], &h[17..20], &h[20..32])
}

fn between(s: &str, start: &str, end: &str) -> Option<String> {
    let a = s.find(start)? + start.len();
    let b = s[a..].find(end)? + a;
    Some(s[a..b].to_string())
}

fn find_selector(s: &str, name: &str) -> Option<String> {
    let marker = format!("Name=\"{name}\">");
    let a = s.find(&marker)? + marker.len();
    let b = s[a..].find('<')? + a;
    Some(s[a..b].to_string())
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

impl RawExec for WinrmExec {
    fn exec(&mut self, command: &str, stdin: Option<&[u8]>) -> Result<ExecOutput> {
        let shell = self.create_shell()?;
        let result = (|| {
            let opts = r#"<wsman:OptionSet><wsman:Option Name="WINRS_CONSOLEMODE_STDIN">TRUE</wsman:Option><wsman:Option Name="WINRS_SKIP_CMD_SHELL">FALSE</wsman:Option></wsman:OptionSet>"#;
            let (exe, args) = command.split_once(' ').unwrap_or((command, ""));
            let body = format!(
                "<rsp:CommandLine><rsp:Command>{}</rsp:Command><rsp:Arguments>{}</rsp:Arguments></rsp:CommandLine>",
                xml_escape(exe),
                xml_escape(args)
            );
            let resp = self.post(
                "http://schemas.microsoft.com/wbem/wsman/1/windows/shell/Command",
                Some(&shell),
                &body,
                opts,
            )?;
            let cmd_id = between(&resp, "<rsp:CommandId>", "</rsp:CommandId>")
                .ok_or_else(|| Error::Connect(format!("{}: no CommandId", self.label)))?;

            let data = stdin.unwrap_or_default();
            let chunks: Vec<&[u8]> = if data.is_empty() { vec![&[][..]] } else { data.chunks(200_000).collect() };
            let last = chunks.len() - 1;
            for (i, chunk) in chunks.iter().enumerate() {
                let end = if i == last { r#" End="true""# } else { "" };
                let body = format!(
                    r#"<rsp:Send><rsp:Stream Name="stdin" CommandId="{cmd_id}"{end}>{}</rsp:Stream></rsp:Send>"#,
                    base64::engine::general_purpose::STANDARD.encode(chunk)
                );
                self.post("http://schemas.microsoft.com/wbem/wsman/1/windows/shell/Send", Some(&shell), &body, "")?;
            }

            let mut out = ExecOutput::default();
            loop {
                let body = format!(
                    r#"<rsp:Receive><rsp:DesiredStream CommandId="{cmd_id}">stdout stderr</rsp:DesiredStream></rsp:Receive>"#
                );
                let resp = self.post(
                    "http://schemas.microsoft.com/wbem/wsman/1/windows/shell/Receive",
                    Some(&shell),
                    &body,
                    "",
                )?;
                let mut rest = resp.as_str();
                while let Some(pos) = rest.find("<rsp:Stream ") {
                    rest = &rest[pos..];
                    let Some(tag_end) = rest.find('>') else { break };
                    let tag = &rest[..tag_end];
                    if tag.ends_with('/') {
                        rest = &rest[tag_end + 1..];
                        continue;
                    }
                    let Some(close) = rest.find("</rsp:Stream>") else { break };
                    let content = &rest[tag_end + 1..close];
                    let bytes = base64::engine::general_purpose::STANDARD.decode(content.trim()).unwrap_or_default();
                    if tag.contains("Name=\"stderr\"") {
                        out.stderr.extend(bytes);
                    } else {
                        out.stdout.extend(bytes);
                    }
                    rest = &rest[close..];
                }
                if resp.contains("CommandState/Done") {
                    out.code = between(&resp, "<rsp:ExitCode>", "</rsp:ExitCode>")
                        .and_then(|c| c.trim().parse().ok())
                        .unwrap_or(0);
                    break;
                }
            }
            let sig = format!(
                r#"<rsp:Signal CommandId="{cmd_id}"><rsp:Code>http://schemas.microsoft.com/wbem/wsman/1/windows/shell/signal/terminate</rsp:Code></rsp:Signal>"#
            );
            let _ = self.post("http://schemas.microsoft.com/wbem/wsman/1/windows/shell/Signal", Some(&shell), &sig, "");
            Ok(out)
        })();
        self.delete_shell(&shell);
        result
    }

    fn describe(&self) -> String {
        self.label.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ids_and_parsing() {
        assert_eq!(message_id().len(), 36);
        let xml = r#"<x><w:Selector Name="ShellId">ABC-1</w:Selector></x>"#;
        assert_eq!(find_selector(xml, "ShellId").unwrap(), "ABC-1");
        assert_eq!(between("<a>1</a>", "<a>", "</a>").unwrap(), "1");
    }
}
