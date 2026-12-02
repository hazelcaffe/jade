//! Transports: how Jade runs commands on a machine.
//!
//! Two layers:
//! - [`RawExec`] runs one command line on the remote's own shell, with stdin.
//!   SSH, local processes, WinRM and `pct exec` implement it.
//! - [`Runner`] runs a whole script (POSIX sh on Linux, PowerShell on Windows)
//!   as root/Administrator. [`ShellRunner`] builds one on top of any
//!   [`RawExec`]; the QEMU guest agent implements it directly.

pub mod local;
pub mod pct;
pub mod qga;
pub mod ssh;
pub mod winrm;

use base64::Engine as _;

use crate::error::{Error, Result};

/// Output of a finished command.
#[derive(Debug, Clone, Default)]
pub struct ExecOutput {
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl ExecOutput {
    pub fn stdout_str(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
    pub fn stderr_str(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
    pub fn success(&self) -> bool {
        self.code == 0
    }
    /// Turn a non-zero exit into an error mentioning `what`.
    pub fn check(self, what: &str) -> Result<Self> {
        if self.success() {
            Ok(self)
        } else {
            let err = self.stderr_str();
            let out = self.stdout_str();
            let detail = if err.trim().is_empty() { out } else { err };
            Err(Error::Command { what: what.to_string(), code: self.code, output: tail(&detail, 40) })
        }
    }
}

/// The last `lines` lines of `s`.
pub fn tail(s: &str, lines: usize) -> String {
    let all: Vec<&str> = s.trim_end().lines().collect();
    let start = all.len().saturating_sub(lines);
    all[start..].join("\n")
}

/// Run one command line on the remote's default shell.
pub trait RawExec: Send {
    fn exec(&mut self, command: &str, stdin: Option<&[u8]>) -> Result<ExecOutput>;
    /// A short description for logs, e.g. `ssh root@10.0.0.5:22`.
    fn describe(&self) -> String;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Linux,
    Windows,
}

/// Runs scripts as root (Linux) or Administrator (Windows).
pub trait Runner: Send {
    fn family(&self) -> Family;
    fn run_script(&mut self, script: &str) -> Result<ExecOutput>;
    fn describe(&self) -> String;
}

/// How to become root on Linux.
#[derive(Debug, Clone, PartialEq)]
pub enum Privilege {
    /// Already root (or Windows).
    None,
    /// `sudo`, with an optional password.
    Sudo(Option<String>),
}

/// A [`Runner`] on top of a [`RawExec`].
pub struct ShellRunner<T: RawExec> {
    pub raw: T,
    pub family: Family,
    pub privilege: Privilege,
    sudo_needs_password: Option<bool>,
}

impl<T: RawExec> ShellRunner<T> {
    pub fn new(raw: T, family: Family, privilege: Privilege) -> Self {
        ShellRunner { raw, family, privilege, sudo_needs_password: None }
    }
}

/// Writes stdin to a private temp file, then runs it, so commands inside the
/// script can't swallow the rest of the script from stdin.
pub const SH_WRAPPER: &str = r#"f=$(mktemp) || exit 125; cat >"$f"; sh "$f" </dev/null; r=$?; rm -f "$f"; exit $r"#;

/// PowerShell bootstrap: read the script from stdin as UTF-8 and run it.
pub const PS_BOOTSTRAP: &str = "$ErrorActionPreference='Stop';$ProgressPreference='SilentlyContinue';\
[Console]::InputEncoding=[Text.Encoding]::UTF8;[Console]::OutputEncoding=[Text.Encoding]::UTF8;\
$s=[Console]::In.ReadToEnd();& ([ScriptBlock]::Create($s));exit 0";

/// `powershell.exe` arguments that run [`PS_BOOTSTRAP`].
pub fn powershell_args() -> Vec<String> {
    vec![
        "-NoLogo".into(),
        "-NoProfile".into(),
        "-NonInteractive".into(),
        "-ExecutionPolicy".into(),
        "Bypass".into(),
        "-EncodedCommand".into(),
        encode_powershell(PS_BOOTSTRAP),
    ]
}

/// Base64 of UTF-16LE, as `powershell -EncodedCommand` expects.
pub fn encode_powershell(script: &str) -> String {
    let utf16: Vec<u8> = script.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    base64::engine::general_purpose::STANDARD.encode(utf16)
}

/// Quote a string for POSIX sh.
pub fn sh_quote(s: &str) -> String {
    if !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_./=:@,+%".contains(&b)) {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', r"'\''"))
}

impl<T: RawExec> Runner for ShellRunner<T> {
    fn family(&self) -> Family {
        self.family
    }

    fn run_script(&mut self, script: &str) -> Result<ExecOutput> {
        match self.family {
            Family::Windows => {
                let cmd = format!("powershell.exe {}", powershell_args().join(" "));
                self.raw.exec(&cmd, Some(script.as_bytes()))
            }
            Family::Linux => match self.privilege.clone() {
                Privilege::None => self.raw.exec(&format!("sh -c {}", sh_quote(SH_WRAPPER)), Some(script.as_bytes())),
                Privilege::Sudo(password) => {
                    if self.sudo_needs_password.is_none() {
                        let probe = self.raw.exec("sudo -n true", None)?;
                        self.sudo_needs_password = Some(!probe.success());
                    }
                    if self.sudo_needs_password == Some(true) {
                        let pw = password.ok_or_else(|| {
                            Error::Connect(format!(
                                "{}: sudo wants a password; set `sudo_password` (or `password`)",
                                self.raw.describe()
                            ))
                        })?;
                        // sudo -S reads exactly one line (the password); the
                        // wrapper's `cat` gets the rest.
                        let mut input = pw.into_bytes();
                        input.push(b'\n');
                        input.extend_from_slice(script.as_bytes());
                        let out =
                            self.raw.exec(&format!("sudo -S -p '' sh -c {}", sh_quote(SH_WRAPPER)), Some(&input))?;
                        if out.code == 1 && out.stderr_str().contains("incorrect password") {
                            return Err(Error::Connect(format!("{}: wrong sudo password", self.raw.describe())));
                        }
                        Ok(out)
                    } else {
                        self.raw.exec(&format!("sudo -n sh -c {}", sh_quote(SH_WRAPPER)), Some(script.as_bytes()))
                    }
                }
            },
        }
    }

    fn describe(&self) -> String {
        self.raw.describe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        assert_eq!(sh_quote("abc"), "abc");
        assert_eq!(sh_quote("a b"), "'a b'");
        assert_eq!(sh_quote("it's"), r"'it'\''s'");
        assert_eq!(sh_quote(""), "''");
    }

    #[test]
    fn ps_encoding() {
        // "a" in UTF-16LE is 61 00
        assert_eq!(encode_powershell("a"), "YQA=");
    }

    #[test]
    fn wrapper_runs_locally() {
        let mut r = ShellRunner::new(local::LocalExec, Family::Linux, Privilege::None);
        if cfg!(windows) {
            return;
        }
        let out = r.run_script("read x || echo eof; echo hi; exit 3").unwrap();
        assert_eq!(out.code, 3);
        assert_eq!(out.stdout_str(), "eof\nhi\n");
    }
}
