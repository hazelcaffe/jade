//! OS provisioning: turns the `os` section into an ordered list of idempotent
//! steps (POSIX sh for Linux, PowerShell for Windows).
//!
//! Every step script supports a check mode (`JADE_CHECK=1` / `$JadeCheck`),
//! where it only reports what it would change. Scripts talk back with marker
//! lines on stdout:
//!
//! - `::jade::changed <what>`: something changed (or would change)
//! - `::jade::file-changed <path>`: a managed file changed (for `restart_on`)
//! - `::jade::reboot`: a reboot is needed to finish

pub mod linux;
pub mod windows;

use std::collections::BTreeSet;
use std::path::Path;

use crate::error::Result;
use crate::spec::Os;
use crate::transport::{ExecOutput, Runner};

pub const RESTART_PLACEHOLDER: &str = "__JADE_RESTART__";

/// One unit of OS configuration.
#[derive(Debug, Clone)]
pub struct Step {
    /// Resource ID, e.g. `os/users/hazel`.
    pub resource: String,
    /// Script body (without the prelude).
    pub body: String,
    /// Paths that trigger a restart in this step (services).
    pub restart_on: Vec<String>,
    /// Keep the command's own output in the report (exec steps).
    pub keep_output: bool,
}

/// What a step reported.
#[derive(Debug, Clone, Default)]
pub struct StepResult {
    pub changes: Vec<String>,
    pub files_changed: Vec<String>,
    pub reboot: bool,
    /// Other stdout/stderr, for exec steps and failures.
    pub output: String,
}

/// Build the steps for an OS section. `base_dir` resolves `files[].source`.
pub fn steps(os: &Os, base_dir: &Path) -> Result<Vec<Step>> {
    match os {
        Os::Linux(l) => linux::steps(l, base_dir),
        Os::Windows(w) => windows::steps(w, base_dir),
    }
}

/// Run one step. `check`: report only. `changed_files`: files changed earlier in this run.
pub fn run_step(
    runner: &mut dyn Runner,
    os: &Os,
    step: &Step,
    check: bool,
    changed_files: &BTreeSet<String>,
) -> Result<(ExecOutput, StepResult)> {
    let restart = step.restart_on.iter().any(|p| changed_files.contains(p));
    let body = step.body.replace(RESTART_PLACEHOLDER, if restart { "1" } else { "0" });
    let script = match os {
        Os::Linux(_) => format!("{}{}\nexit 0\n", linux::prelude(check), body),
        Os::Windows(_) => format!("{}{}\nexit 0\n", windows::prelude(check), body),
    };
    let out = runner.run_script(&script)?;
    let res = parse_output(&out);
    Ok((out, res))
}

pub fn parse_output(out: &ExecOutput) -> StepResult {
    let mut r = StepResult::default();
    let mut other = Vec::new();
    for line in out.stdout_str().lines() {
        let line = line.trim_end_matches('\r');
        if let Some(m) = line.strip_prefix("::jade::changed ") {
            r.changes.push(m.to_string());
        } else if let Some(p) = line.strip_prefix("::jade::file-changed ") {
            r.files_changed.push(p.to_string());
        } else if line == "::jade::reboot" {
            r.reboot = true;
        } else {
            other.push(line.to_string());
        }
    }
    let err = out.stderr_str();
    let mut output = other.join("\n");
    if !err.trim().is_empty() {
        if !output.is_empty() {
            output.push('\n');
        }
        output.push_str(err.trim_end());
    }
    r.output = output.trim().to_string();
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_markers() {
        let out = ExecOutput {
            code: 0,
            stdout: b"::jade::changed create user hazel\nhello\n::jade::file-changed /etc/x\r\n::jade::reboot\n"
                .to_vec(),
            stderr: b"warn\n".to_vec(),
        };
        let r = parse_output(&out);
        assert_eq!(r.changes, vec!["create user hazel"]);
        assert_eq!(r.files_changed, vec!["/etc/x"]);
        assert!(r.reboot);
        assert_eq!(r.output, "hello\nwarn");
    }
}
