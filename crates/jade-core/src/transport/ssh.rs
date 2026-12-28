//! SSH transport (libssh2).

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use base64::Engine as _;
use sha2::{Digest, Sha256};
use ssh2::{CheckResult, KeyboardInteractivePrompt, KnownHostFileKind, Prompt, Session};

use super::{ExecOutput, RawExec};
use crate::error::{Error, Result};
use crate::interp::{expand_tilde, home_dir};
use crate::spec::{HostKeyCheck, SshOptions};

pub struct SshExec {
    session: Session,
    label: String,
}

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

impl SshExec {
    /// Connect and authenticate.
    pub fn connect(host: &str, opts: &SshOptions) -> Result<Self> {
        let label = format!("ssh {}@{}:{}", opts.user, host, opts.port);
        let err = |m: String| Error::Connect(format!("{label}: {m}"));

        let addr = (host, opts.port)
            .to_socket_addrs()
            .map_err(|e| err(format!("cannot resolve: {e}")))?
            .next()
            .ok_or_else(|| err("cannot resolve".into()))?;
        let tcp = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).map_err(|e| err(e.to_string()))?;
        tcp.set_nodelay(true).ok();

        let mut session = Session::new().map_err(|e| err(e.to_string()))?;
        session.set_tcp_stream(tcp);
        session.set_timeout(CONNECT_TIMEOUT.as_millis() as u32);
        session.handshake().map_err(|e| err(format!("handshake: {e}")))?;

        verify_host_key(&session, host, opts).map_err(err)?;
        authenticate(&session, opts).map_err(err)?;
        session.set_keepalive(true, 30);
        // Long-running commands (package upgrades) must not time out.
        session.set_timeout(0);
        Ok(SshExec { session, label })
    }
}

fn fingerprint(key: &[u8]) -> String {
    let digest = Sha256::digest(key);
    format!("SHA256:{}", base64::engine::general_purpose::STANDARD_NO_PAD.encode(digest))
}

fn verify_host_key(session: &Session, host: &str, opts: &SshOptions) -> std::result::Result<(), String> {
    let (key, key_type) = session.host_key().ok_or("server sent no host key")?;
    let fp = fingerprint(key);
    if let Some(pin) = &opts.host_key {
        return if pin.trim_end_matches('=') == fp {
            Ok(())
        } else {
            Err(format!("host key {fp} does not match pinned `host_key` {pin}"))
        };
    }
    if opts.host_key_check == HostKeyCheck::Off {
        return Ok(());
    }
    let path = home_dir().map(|h| h.join(".ssh/known_hosts")).unwrap_or_else(|| PathBuf::from("known_hosts"));
    let mut known = session.known_hosts().map_err(|e| e.to_string())?;
    if path.exists() {
        known.read_file(&path, KnownHostFileKind::OpenSSH).map_err(|e| format!("reading {}: {e}", path.display()))?;
    }
    let check = known.check_port(host, opts.port, key);
    match check {
        CheckResult::Match => Ok(()),
        CheckResult::Mismatch => Err(format!(
            "HOST KEY CHANGED for {host} (now {fp}). If the machine was rebuilt, remove the old key with `ssh-keygen -R {host}`"
        )),
        CheckResult::NotFound | CheckResult::Failure if opts.host_key_check == HostKeyCheck::Strict => Err(format!(
            "{host} is not in {} (fingerprint {fp}); connect once with ssh, or set `host_key_check: \"accept-new\"`",
            path.display()
        )),
        CheckResult::NotFound | CheckResult::Failure => {
            let name = if opts.port == 22 { host.to_string() } else { format!("[{host}]:{}", opts.port) };
            known.add(&name, key, "added by jade", key_type.into()).map_err(|e| e.to_string())?;
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).ok();
            }
            known
                .write_file(&path, KnownHostFileKind::OpenSSH)
                .map_err(|e| format!("writing {}: {e}", path.display()))?;
            Ok(())
        }
    }
}

/// Log in with a password. Some servers (UniFi OS, for one) turn plain `password`
/// authentication off and only take passwords through `keyboard-interactive`.
fn authenticate_password(session: &Session, user: &str, password: &str) -> std::result::Result<(), String> {
    // If the methods can't be listed, try plain `password` and report what that says.
    let methods = session.auth_methods(user).unwrap_or_default().to_string();
    if session.authenticated() {
        return Ok(());
    }
    if !use_keyboard_interactive(&methods) {
        return session.userauth_password(user, password).map_err(|e| {
            if methods.is_empty() || offers(&methods, "password") {
                format!("password rejected for {user}: {e}")
            } else {
                format!("the server does not take passwords for {user} (it offers {methods}): {e}")
            }
        });
    }
    let mut prompter = PasswordPrompter::new(password);
    session.userauth_keyboard_interactive(user, &mut prompter).map_err(|e| {
        if prompter.unanswered.is_empty() {
            format!("password rejected for {user} (keyboard-interactive): {e}")
        } else {
            format!("the server asked {user} for more than a password ({}): {e}", prompter.unanswered.join(", "))
        }
    })
}

/// Whether `methods`, a comma-separated list from the server, includes `method`.
fn offers(methods: &str, method: &str) -> bool {
    methods.split(',').any(|m| m == method)
}

/// Prefer plain `password`. Trying both would count as two failed logins when the password is wrong.
fn use_keyboard_interactive(methods: &str) -> bool {
    !offers(methods, "password") && offers(methods, "keyboard-interactive")
}

/// Answers the first hidden prompt with the password, and anything else with an empty string.
struct PasswordPrompter<'p> {
    password: Option<&'p str>,
    /// Prompts there was no answer for, such as a one-time code.
    unanswered: Vec<String>,
}

impl<'p> PasswordPrompter<'p> {
    fn new(password: &'p str) -> Self {
        PasswordPrompter { password: Some(password), unanswered: Vec::new() }
    }
}

impl KeyboardInteractivePrompt for PasswordPrompter<'_> {
    fn prompt<'a>(&mut self, _username: &str, _instructions: &str, prompts: &[Prompt<'a>]) -> Vec<String> {
        let mut answers = Vec::with_capacity(prompts.len());
        for prompt in prompts {
            let password = if prompt.echo { None } else { self.password.take() };
            if password.is_none() {
                self.unanswered.push(format!("{:?}", prompt.text.trim()));
            }
            answers.push(password.unwrap_or_default().to_string());
        }
        answers
    }
}

fn authenticate(session: &Session, opts: &SshOptions) -> std::result::Result<(), String> {
    let user = &opts.user;
    if let Some(key) = &opts.private_key {
        let path = expand_tilde(key);
        session
            .userauth_pubkey_file(user, None, &path, opts.passphrase.as_deref())
            .map_err(|e| format!("key {} rejected: {e}", path.display()))?;
    } else if let Some(pw) = &opts.password {
        authenticate_password(session, user, pw)?;
    } else {
        let mut tried = Vec::new();
        if session.userauth_agent(user).is_ok() {
            return Ok(());
        }
        tried.push("ssh-agent".to_string());
        if let Some(home) = home_dir() {
            for name in ["id_ed25519", "id_ecdsa", "id_rsa"] {
                let p = home.join(".ssh").join(name);
                if p.exists() {
                    if session.userauth_pubkey_file(user, None, &p, None).is_ok() {
                        return Ok(());
                    }
                    tried.push(p.display().to_string());
                }
            }
        }
        return Err(format!("no accepted credentials (tried {}); set `password` or `private_key`", tried.join(", ")));
    }
    if session.authenticated() { Ok(()) } else { Err("authentication failed".into()) }
}

impl RawExec for SshExec {
    fn exec(&mut self, command: &str, stdin: Option<&[u8]>) -> Result<ExecOutput> {
        let mut ch = self.session.channel_session()?;
        ch.exec(command)?;
        if let Some(data) = stdin {
            ch.write_all(data)?;
        }
        ch.send_eof()?;

        // Read stdout and stderr together so neither can fill up and stall.
        self.session.set_blocking(false);
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut buf = [0u8; 32 * 1024];
        let mut idle_since = Instant::now();
        let result = loop {
            let mut progressed = false;
            match ch.read(&mut buf) {
                Ok(0) => {}
                Ok(n) => {
                    stdout.extend_from_slice(&buf[..n]);
                    progressed = true;
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => break Err(Error::Io(e)),
            }
            match ch.stderr().read(&mut buf) {
                Ok(0) => {}
                Ok(n) => {
                    stderr.extend_from_slice(&buf[..n]);
                    progressed = true;
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => break Err(Error::Io(e)),
            }
            if ch.eof() && !progressed {
                break Ok(());
            }
            if progressed {
                idle_since = Instant::now();
            } else {
                // Back off gently while the remote command is busy.
                let idle = idle_since.elapsed();
                std::thread::sleep(if idle < Duration::from_millis(200) {
                    Duration::from_millis(2)
                } else {
                    Duration::from_millis(25)
                });
            }
        };
        self.session.set_blocking(true);
        result?;
        ch.wait_close()?;
        let code = ch.exit_status()?;
        Ok(ExecOutput { code, stdout, stderr })
    }

    fn describe(&self) -> String {
        self.label.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fingerprint_format() {
        let fp = fingerprint(b"abc");
        assert!(fp.starts_with("SHA256:"));
        assert_eq!(fp.len(), 7 + 43);
    }

    #[test]
    fn keyboard_interactive_only_without_plain_password() {
        assert!(use_keyboard_interactive("publickey,keyboard-interactive"));
        assert!(!use_keyboard_interactive("publickey,password,keyboard-interactive"));
        assert!(!use_keyboard_interactive("publickey,password"));
        assert!(!use_keyboard_interactive("publickey"));
        assert!(!use_keyboard_interactive(""));
    }

    #[test]
    fn password_answers_only_the_first_hidden_prompt() {
        let prompt = |text: &'static str, echo| Prompt { text: text.into(), echo };
        let mut p = PasswordPrompter::new("secret");
        assert!(p.prompt("root", "", &[]).is_empty());
        assert_eq!(p.prompt("root", "", &[prompt("Name: ", true), prompt("Password: ", false)]), ["", "secret"]);
        assert_eq!(p.prompt("root", "", &[prompt("Code: ", false)]), [""]);
        assert_eq!(p.unanswered, ["\"Name:\"", "\"Code:\""]);
    }
}
