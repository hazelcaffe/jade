//! PVE over SSH: `pvesh` for API calls, plus raw root commands (`pct exec`).

use std::sync::Mutex;

use serde_json::Value;

use super::Method;
use crate::error::{Error, Result};
use crate::spec::SshConnection;
use crate::transport::ssh::SshExec;
use crate::transport::{ExecOutput, RawExec, sh_quote};

pub struct HostShell {
    pub raw: Mutex<Box<dyn RawExec>>,
    /// Prefix for root commands (`sudo -n ` when not root).
    sudo: Option<Option<String>>,
}

impl HostShell {
    pub fn connect(c: &SshConnection) -> Result<Self> {
        let opts = c.options();
        let raw = SshExec::connect(&c.host, &opts)?;
        let use_sudo = opts.sudo.unwrap_or(opts.user != "root");
        let sudo = use_sudo.then(|| opts.sudo_password.clone().or(opts.password.clone()));
        let me = HostShell { raw: Mutex::new(Box::new(raw)), sudo };
        let probe = me.exec_root("command -v pvesh", None)?;
        if !probe.success() {
            return Err(Error::Connect(format!("{} is not a Proxmox VE host (no pvesh)", me.describe())));
        }
        Ok(me)
    }

    /// For tests: wrap any executor.
    pub fn from_raw(raw: Box<dyn RawExec>, sudo: Option<Option<String>>) -> Self {
        HostShell { raw: Mutex::new(raw), sudo }
    }

    pub fn describe(&self) -> String {
        self.raw.lock().unwrap().describe()
    }

    /// Run a command as root on the PVE host.
    pub fn exec_root(&self, command: &str, stdin: Option<&[u8]>) -> Result<ExecOutput> {
        let mut raw = self.raw.lock().unwrap();
        match &self.sudo {
            None => raw.exec(command, stdin),
            Some(None) => raw.exec(&format!("sudo -n sh -c {}", sh_quote(command)), stdin),
            Some(Some(pw)) => {
                let mut input = pw.clone().into_bytes();
                input.push(b'\n');
                if let Some(s) = stdin {
                    input.extend_from_slice(s);
                }
                raw.exec(&format!("sudo -S -p '' sh -c {}", sh_quote(command)), Some(&input))
            }
        }
    }

    /// One API call through `pvesh`.
    pub fn pvesh(&self, method: Method, path: &str, params: &[(String, String)]) -> Result<Value> {
        let verb = match method {
            Method::Get => "get",
            Method::Post => "create",
            Method::Put => "set",
            Method::Delete => "delete",
        };
        let cmd = pvesh_command(verb, path, params);
        let out = self.exec_root(&cmd, None)?;
        let stdout = out.stdout_str();
        if !out.success() {
            let err = out.stderr_str();
            let msg = if err.trim().is_empty() { stdout.trim().to_string() } else { err.trim().to_string() };
            return Err(Error::Pve(format!("{verb} {path}: {msg}")));
        }
        let trimmed = stdout.trim();
        if trimmed.is_empty() {
            return Ok(Value::Null);
        }
        Ok(serde_json::from_str(trimmed).unwrap_or_else(|_| Value::String(trimmed.to_string())))
    }
}

pub fn pvesh_command(verb: &str, path: &str, params: &[(String, String)]) -> String {
    let mut cmd = format!("pvesh {verb} {} --output-format json", sh_quote(path));
    for (k, v) in params {
        cmd.push(' ');
        cmd.push_str(&sh_quote(&format!("--{k}={v}")));
    }
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_commands() {
        let c = pvesh_command(
            "create",
            "/nodes/pve/qemu",
            &[("vmid".into(), "100".into()), ("name".into(), "a b".into()), ("command".into(), "sh".into())],
        );
        assert_eq!(c, "pvesh create /nodes/pve/qemu --output-format json --vmid=100 '--name=a b' --command=sh");
    }
}
