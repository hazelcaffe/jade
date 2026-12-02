//! `pct exec` on a PVE host: runs commands inside a container.

use super::{ExecOutput, RawExec, sh_quote};
use crate::error::Result;
use crate::pve::pvesh::HostShell;

pub struct PctExec<'a> {
    pub host: &'a HostShell,
    pub vmid: u32,
}

impl RawExec for PctExec<'_> {
    fn exec(&mut self, command: &str, stdin: Option<&[u8]>) -> Result<ExecOutput> {
        let cmd = format!("pct exec {} -- sh -c {}", self.vmid, sh_quote(command));
        self.host.exec_root(&cmd, stdin)
    }

    fn describe(&self) -> String {
        format!("pct exec {} via {}", self.vmid, self.host.describe())
    }
}
