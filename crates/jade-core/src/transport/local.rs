//! Run commands on this machine.

use std::io::Write;
use std::process::{Command, Stdio};

use super::{ExecOutput, RawExec};
use crate::error::Result;

#[derive(Debug, Default)]
pub struct LocalExec;

impl RawExec for LocalExec {
    fn exec(&mut self, command: &str, stdin: Option<&[u8]>) -> Result<ExecOutput> {
        let mut cmd = if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.arg("/C").arg(command);
            c
        } else {
            let mut c = Command::new("sh");
            c.arg("-c").arg(command);
            c
        };
        cmd.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn()?;
        let writer = stdin.map(|data| {
            let mut pipe = child.stdin.take().expect("piped stdin");
            let data = data.to_vec();
            std::thread::spawn(move || {
                let _ = pipe.write_all(&data);
            })
        });
        let out = child.wait_with_output()?;
        if let Some(w) = writer {
            let _ = w.join();
        }
        Ok(ExecOutput { code: out.status.code().unwrap_or(-1), stdout: out.stdout, stderr: out.stderr })
    }

    fn describe(&self) -> String {
        "local".into()
    }
}

/// Whether this process runs as root (Unix). Always false elsewhere.
pub fn is_root() -> bool {
    #[cfg(unix)]
    {
        Command::new("id").arg("-u").output().map(|o| String::from_utf8_lossy(&o.stdout).trim() == "0").unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        false
    }
}
