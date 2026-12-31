//! The QEMU guest agent, through the PVE API (`/nodes/{node}/qemu/{vmid}/agent/exec`).

use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::Value;

use super::{ExecOutput, Family, Runner, SH_WRAPPER, powershell_args, sh_quote};
use crate::error::{Error, Result};
use crate::pve::{Method, Pve};

pub struct QgaRunner<'a> {
    pub pve: &'a Pve,
    pub node: String,
    pub vmid: u32,
    pub family: Family,
}

impl QgaRunner<'_> {
    fn path(&self, rest: &str) -> String {
        format!("/nodes/{}/qemu/{}/agent/{rest}", self.node, self.vmid)
    }

    /// Wait until the agent answers `ping`.
    pub fn wait_ready(&self, timeout: Duration) -> Result<()> {
        let start = Instant::now();
        loop {
            match self.pve.call(Method::Post, &self.path("ping"), &[]) {
                Ok(_) => return Ok(()),
                Err(e) if start.elapsed() > timeout => {
                    return Err(Error::Timeout(format!(
                        "QEMU guest agent in VM {} did not answer within {}s ({e}). Is qemu-guest-agent installed and running?",
                        self.vmid,
                        timeout.as_secs()
                    )));
                }
                Err(_) => std::thread::sleep(Duration::from_secs(3)),
            }
        }
    }

    fn exec_argv(&self, argv: &[String], stdin: &[u8]) -> Result<ExecOutput> {
        // On the PVE host, `qm guest exec` runs the whole thing in one call;
        // polling through `pvesh` would cost a Perl start-up per poll.
        if let Some(host) = self.pve.host_shell() {
            let argv: Vec<String> = argv.iter().map(|a| sh_quote(a)).collect();
            let cmd = EXEC_ON_HOST.replace("@ID@", &self.vmid.to_string()).replace("@ARGV@", &argv.join(" "));
            let out = host.exec_root(&cmd, Some(stdin))?;
            if !out.success() {
                return Err(Error::Pve(format!("qm guest exec {}: {}", self.vmid, out.stderr_str().trim())));
            }
            let st: Value = serde_json::from_str(out.stdout_str().trim())
                .map_err(|e| Error::Pve(format!("qm guest exec {}: unexpected output ({e})", self.vmid)))?;
            return Ok(exec_result(&st));
        }

        let mut params: Vec<(String, String)> = argv.iter().map(|a| ("command".to_string(), a.clone())).collect();
        params.push(("input-data".into(), String::from_utf8_lossy(stdin).into_owned()));
        let started = self.pve.call(Method::Post, &self.path("exec"), &params)?;
        let pid = started
            .get("pid")
            .and_then(Value::as_i64)
            .ok_or_else(|| Error::Pve(format!("agent/exec returned no pid: {started}")))?;
        let mut delay = Duration::from_millis(200);
        loop {
            let st = self.pve.call(Method::Get, &self.path("exec-status"), &[("pid".into(), pid.to_string())])?;
            if st.get("exited").and_then(as_bool).unwrap_or(false) {
                return Ok(exec_result(&st));
            }
            std::thread::sleep(delay);
            delay = (delay * 2).min(Duration::from_secs(3));
        }
    }
}

/// Starts the command, then asks for its result until it is there. PVE says "not
/// running" when a busy guest takes more than a few seconds to answer; the
/// command inside goes on, so that is only an error when it lasts.
const EXEC_ON_HOST: &str = r#"in=$(mktemp) && err=$(mktemp) || exit 1
trap 'rm -f "$in" "$err"' EXIT
cat > "$in"
n=0
until started=$(qm guest exec @ID@ --pass-stdin 1 --synchronous 0 -- @ARGV@ < "$in" 2>"$err"); do
  n=$((n + 1))
  if [ $n -ge 40 ] || ! grep -q 'agent is not running' "$err"; then cat "$err" >&2; exit 1; fi
  sleep 3
done
pid=$(printf '%s' "$started" | tr -dc 0-9)
[ -n "$pid" ] || { echo "no pid: $started" >&2; exit 1; }
n=0; polls=0
while :; do
  if st=$(qm guest exec-status @ID@ "$pid" 2>"$err"); then
    n=0
    case $(printf '%s' "$st" | tr -d ' \n') in *'"exited":1'*|*'"exited":true'*) printf '%s' "$st"; exit 0 ;; esac
  else
    n=$((n + 1))
    if [ $n -ge 60 ] || ! grep -qE 'agent is not running|timeout|timed out' "$err"; then cat "$err" >&2; exit 1; fi
  fi
  polls=$((polls + 1)); if [ $polls -gt 10 ]; then sleep 2; else sleep 0.2; fi
done
"#;

/// An `exec-status` result (also what `qm guest exec` prints).
fn exec_result(st: &Value) -> ExecOutput {
    let data = |k: &str| -> Vec<u8> {
        st.get(k)
            .and_then(Value::as_str)
            .map(|s| {
                // PVE already decodes out-data; older versions pass base64 through.
                base64::engine::general_purpose::STANDARD
                    .decode(s)
                    .ok()
                    .filter(|_| st.get(format!("{k}-encoded")).is_some())
                    .unwrap_or_else(|| s.as_bytes().to_vec())
            })
            .unwrap_or_default()
    };
    let code =
        st.get("exitcode").and_then(Value::as_i64).unwrap_or(if st.get("signal").is_some() { 128 } else { 0 }) as i32;
    ExecOutput { code, stdout: data("out-data"), stderr: data("err-data") }
}

fn as_bool(v: &Value) -> Option<bool> {
    v.as_bool().or_else(|| v.as_i64().map(|i| i != 0))
}

impl Runner for QgaRunner<'_> {
    fn family(&self) -> Family {
        self.family
    }

    fn run_script(&mut self, script: &str) -> Result<ExecOutput> {
        match self.family {
            Family::Linux => {
                let argv = vec!["/bin/sh".to_string(), "-c".to_string(), SH_WRAPPER.to_string()];
                self.exec_argv(&argv, script.as_bytes())
            }
            Family::Windows => {
                let mut argv = vec!["powershell.exe".to_string()];
                argv.extend(powershell_args());
                self.exec_argv(&argv, script.as_bytes())
            }
        }
    }

    fn describe(&self) -> String {
        format!("qemu-agent vm {} on {}", self.vmid, self.node)
    }
}
