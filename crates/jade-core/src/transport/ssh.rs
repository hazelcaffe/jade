//! SSH transport (libssh2).

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use base64::Engine as _;
use sha2::{Digest, Sha256};
use ssh2::{CheckResult, KnownHostFileKind, Session};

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

fn authenticate(session: &Session, opts: &SshOptions) -> std::result::Result<(), String> {
    let user = &opts.user;
    if let Some(key) = &opts.private_key {
        let path = expand_tilde(key);
        session
            .userauth_pubkey_file(user, None, &path, opts.passphrase.as_deref())
            .map_err(|e| format!("key {} rejected: {e}", path.display()))?;
    } else if let Some(pw) = &opts.password {
        session.userauth_password(user, pw).map_err(|e| format!("password rejected for {user}: {e}"))?;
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
}
