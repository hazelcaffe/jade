//! The engine: plan, apply and destroy a loaded config.
//!
//! Jade keeps no state file. Every run reads the live state (PVE config, the
//! machine itself) and converges it to the spec, so a plan is always against
//! reality.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::docker::{self, Docker};
use crate::error::{Error, Result};
use crate::load::Loaded;
use crate::provision::{self, Step};
use crate::pve::lxc::LxcOps;
use crate::pve::vm::VmOps;
use crate::pve::{Change, Pve, first_static_ip};
use crate::spec::*;
use crate::transport::local::{LocalExec, is_root};
use crate::transport::pct::PctExec;
use crate::transport::qga::QgaRunner;
use crate::transport::ssh::SshExec;
use crate::transport::winrm::WinrmExec;
use crate::transport::{ExecOutput, Family, Privilege, Runner, ShellRunner, tail};

const GUEST_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Plan,
    Apply,
    Destroy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Would change (plan).
    Planned,
    /// Changed (apply).
    Done,
    Unchanged,
    Failed,
}

/// One resource touched by a run.
#[derive(Debug, Clone, Serialize)]
pub struct ActionRecord {
    /// e.g. `pve-vm/120`, `os/users/hazel`.
    pub resource: String,
    /// `create`, `update`, `start`, `configure`, `run`, `delete`, ...
    pub op: String,
    pub status: Status,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<Change>,
    /// Human-readable descriptions of what changed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
}

impl ActionRecord {
    fn new(resource: impl Into<String>, op: &str, status: Status) -> Self {
        ActionRecord {
            resource: resource.into(),
            op: op.into(),
            status,
            changes: Vec::new(),
            notes: Vec::new(),
            output: None,
        }
    }
}

/// Progress events, for live output.
#[derive(Debug)]
pub enum Event<'a> {
    Begin { resource: &'a str, op: &'a str },
    Action(&'a ActionRecord),
    Warning(&'a str),
    Info(&'a str),
}

/// The result of a run.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub target: String,
    pub mode: Mode,
    pub actions: Vec<ActionRecord>,
    pub warnings: Vec<String>,
    /// Something changed (apply) or would change (plan).
    pub changed: bool,
    pub reboot_required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorInfo>,
    pub duration_ms: u128,
}

#[derive(Debug, Clone, Serialize)]
pub struct ErrorInfo {
    pub code: String,
    pub message: String,
}

impl Report {
    pub fn ok(&self) -> bool {
        self.error.is_none()
    }
}

struct Run<'o> {
    mode: Mode,
    report: Report,
    observer: &'o mut dyn FnMut(Event),
}

impl Run<'_> {
    fn begin(&mut self, resource: &str, op: &str) {
        (self.observer)(Event::Begin { resource, op });
    }
    fn record(&mut self, a: ActionRecord) {
        (self.observer)(Event::Action(&a));
        if matches!(a.status, Status::Planned | Status::Done) {
            self.report.changed = true;
        }
        self.report.actions.push(a);
    }
    fn warn(&mut self, msg: impl Into<String>) {
        let m = msg.into();
        (self.observer)(Event::Warning(&m));
        self.report.warnings.push(m);
    }
    fn info(&mut self, msg: impl Into<String>) {
        let m = msg.into();
        (self.observer)(Event::Info(&m));
    }
    fn planning(&self) -> bool {
        self.mode == Mode::Plan
    }
    fn did(&self) -> Status {
        if self.planning() { Status::Planned } else { Status::Done }
    }
}

/// Plan: read live state and report what `apply` would change. Changes nothing.
pub fn plan(loaded: &Loaded, observer: &mut dyn FnMut(Event)) -> Report {
    execute(loaded, Mode::Plan, observer)
}

/// Apply: converge the target to the spec.
pub fn apply(loaded: &Loaded, observer: &mut dyn FnMut(Event)) -> Report {
    execute(loaded, Mode::Apply, observer)
}

/// Destroy the PVE guest. With `confirm` false, only reports what would be deleted.
pub fn destroy(loaded: &Loaded, confirm: bool, observer: &mut dyn FnMut(Event)) -> Report {
    let start = Instant::now();
    let mut run = Run {
        mode: if confirm { Mode::Destroy } else { Mode::Plan },
        report: empty_report(loaded, Mode::Destroy),
        observer,
    };
    let res = destroy_inner(&mut run, &loaded.config);
    finish(run, res, start)
}

fn empty_report(loaded: &Loaded, mode: Mode) -> Report {
    Report {
        target: loaded.config.label(),
        mode,
        actions: Vec::new(),
        warnings: loaded.warnings.iter().map(|w| w.located()).collect(),
        changed: false,
        reboot_required: false,
        error: None,
        duration_ms: 0,
    }
}

fn finish(mut run: Run, res: Result<()>, start: Instant) -> Report {
    if let Err(e) = res {
        run.report.error = Some(ErrorInfo { code: e.code().into(), message: e.to_string() });
    }
    run.report.duration_ms = start.elapsed().as_millis();
    run.report
}

fn execute(loaded: &Loaded, mode: Mode, observer: &mut dyn FnMut(Event)) -> Report {
    let start = Instant::now();
    let mut run = Run { mode, report: empty_report(loaded, mode), observer };
    for w in &loaded.warnings {
        (run.observer)(Event::Warning(&w.located()));
    }
    let res = match &loaded.config {
        Config::Host(c) => host(&mut run, c, loaded),
        Config::PveVm(c) => pve_vm(&mut run, c, loaded),
        Config::PveLxc(c) => pve_lxc(&mut run, c, loaded),
        Config::Docker(c) => docker_project(&mut run, c, loaded),
    };
    finish(run, res, start)
}

fn family_of(os: &Os) -> Family {
    if os.is_windows() { Family::Windows } else { Family::Linux }
}

fn ssh_privilege(opts: &SshOptions, family: Family) -> Privilege {
    if family == Family::Windows {
        return Privilege::None;
    }
    if opts.sudo.unwrap_or(opts.user != "root") {
        Privilege::Sudo(opts.sudo_password.clone().or(opts.password.clone()))
    } else {
        Privilege::None
    }
}

/// Run one command on a host and return everything it printed. Unlike `exec`
/// steps, it runs as the login user: `sudo` must be asked for, here or in the
/// connection. A non-zero exit is not an error.
pub fn run_command(c: &HostConfig, command: &str, sudo: Option<bool>) -> Result<ExecOutput> {
    let mut connection = c.connection.clone();
    match &mut connection {
        HostConnection::Ssh(s) => s.sudo = Some(sudo.or(s.sudo).unwrap_or(false)),
        HostConnection::Local(l) => l.sudo = Some(sudo.or(l.sudo).unwrap_or(false)),
        HostConnection::Winrm(_) | HostConnection::Docker(_) => {}
    }
    let family = family_of(&c.os);
    let mut runner = connect_host(&connection, family)?;
    match family {
        Family::Linux => runner.run_script(command),
        // PowerShell exits 0 even when the last program failed.
        Family::Windows => runner
            .run_script(&format!("$global:LASTEXITCODE = 0\n{command}\nif ($LASTEXITCODE) {{ exit $LASTEXITCODE }}")),
    }
}

fn connect_host(connection: &HostConnection, family: Family) -> Result<Box<dyn Runner>> {
    Ok(match connection {
        HostConnection::Ssh(s) => {
            let opts = s.options();
            let raw = SshExec::connect(&s.host, &opts)?;
            Box::new(ShellRunner::new(raw, family, ssh_privilege(&opts, family)))
        }
        HostConnection::Winrm(w) => {
            let raw = WinrmExec::connect(&w.host, w.port, w.https, &w.user, &w.password, w.verify_tls)?;
            Box::new(ShellRunner::new(raw, Family::Windows, Privilege::None))
        }
        HostConnection::Local(l) => {
            let sudo = family == Family::Linux && l.sudo.unwrap_or_else(|| !is_root());
            Box::new(ShellRunner::new(LocalExec, family, if sudo { Privilege::Sudo(None) } else { Privilege::None }))
        }
        HostConnection::Docker(dc) => {
            let d = Docker::connect(&dc.docker)?;
            match d.inspect(&dc.container)? {
                None => return Err(Error::Connect(format!("no container `{}` ({})", dc.container, d.describe()))),
                Some(ex) if !docker::is_running(&ex) => {
                    return Err(Error::Connect(format!("container `{}` is not running", dc.container)));
                }
                Some(_) => {}
            }
            Box::new(ShellRunner::new(d.exec_in(&dc.container), Family::Linux, Privilege::None))
        }
    })
}

fn host(run: &mut Run, c: &HostConfig, loaded: &Loaded) -> Result<()> {
    let mut runner = connect_host(&c.connection, family_of(&c.os))?;
    run.info(format!("connected: {}", runner.describe()));
    apply_os(run, runner.as_mut(), &c.os, loaded)?;
    if let Os::Windows(w) = &c.os
        && w.reboot
        && run.report.reboot_required
        && !run.planning()
    {
        runner.run_script("shutdown.exe /r /t 10 /c 'Jade: finishing configuration'; exit 0")?;
        let mut a = ActionRecord::new("os/reboot", "reboot", Status::Done);
        a.notes.push("rebooting in 10 seconds".into());
        run.record(a);
    }
    Ok(())
}

/// Run the OS steps (check mode when planning).
fn apply_os(run: &mut Run, runner: &mut dyn Runner, os: &Os, loaded: &Loaded) -> Result<()> {
    apply_os_in(run, runner, os, loaded, "")
}

/// [`apply_os`], with resources named `<prefix>/os/...`.
fn apply_os_in(run: &mut Run, runner: &mut dyn Runner, os: &Os, loaded: &Loaded, prefix: &str) -> Result<()> {
    let mut steps: Vec<Step> = provision::steps(os, &loaded.base_dir)?;
    if !prefix.is_empty() {
        for s in &mut steps {
            s.resource = format!("{prefix}/{}", s.resource);
        }
    }
    let mut changed_files = BTreeSet::new();
    let check = run.planning();
    for step in &steps {
        let op = if step.keep_output { "run" } else { "configure" };
        run.begin(&step.resource, op);
        let (out, res) = provision::run_step(runner, os, step, check, &changed_files)?;
        if !out.success() {
            let mut a = ActionRecord::new(&step.resource, op, Status::Failed);
            a.notes = res.changes;
            a.output = Some(tail(&res.output, 40));
            run.record(a);
            return Err(Error::Command { what: step.resource.clone(), code: out.code, output: tail(&res.output, 40) });
        }
        changed_files.extend(res.files_changed.iter().cloned());
        if res.reboot {
            run.report.reboot_required = true;
        }
        let status = if res.changes.is_empty() { Status::Unchanged } else { run.did() };
        let mut a = ActionRecord::new(&step.resource, op, status);
        a.notes = res.changes;
        if !res.output.is_empty() && (step.keep_output || res.output.lines().any(|l| l.starts_with("note:"))) {
            a.output = Some(tail(&res.output, 200));
        }
        run.record(a);
    }
    Ok(())
}

fn redacted(key: &str, v: &str) -> String {
    if ["password", "cipassword"].contains(&key) { "(secret)".into() } else { v.to_string() }
}

fn create_changes(params: &[(String, String)]) -> Vec<Change> {
    params.iter().map(|(k, v)| Change { key: k.clone(), from: None, to: Some(redacted(k, v)) }).collect()
}

fn connect_pve(run: &mut Run, access: &PveAccess) -> Result<(Pve, String)> {
    let pve = Pve::connect(access)?;
    let node = match access.node() {
        Some(n) => n.to_string(),
        None => pve.local_node()?,
    };
    run.info(format!("connected: {} (node {node})", pve.describe()));
    Ok((pve, node))
}

/// Retry `f` until it succeeds or `timeout` passes.
fn retry<T>(timeout: Duration, mut f: impl FnMut() -> Result<T>) -> Result<T> {
    let start = Instant::now();
    loop {
        match f() {
            Ok(v) => return Ok(v),
            Err(e) if start.elapsed() >= timeout => return Err(e),
            Err(_) => std::thread::sleep(Duration::from_secs(5)),
        }
    }
}

fn pve_vm(run: &mut Run, c: &PveVmConfig, loaded: &Loaded) -> Result<()> {
    let (pve, mut node) = connect_pve(run, &c.pve)?;
    let id = c.vm.id;
    let resource = format!("pve-vm/{id}");
    let existing = pve.find_guest(id)?;
    if let Some(g) = &existing {
        if g.kind != "qemu" {
            return Err(Error::other(format!("ID {id} is already used by a container ({})", g.name)));
        }
        if g.template {
            return Err(Error::other(format!("VM {id} is a template; pick another `vm.id`")));
        }
        if g.node != node {
            if c.pve.node().is_some() {
                run.warn(format!(
                    "VM {id} is on node {}, not {node}; managing it there (Jade does not migrate)",
                    g.node
                ));
            }
            node = g.node.clone();
        }
        if !g.name.is_empty() && g.name != c.vm.name {
            run.info(format!("VM {id} is currently named `{}`", g.name));
        }
    }
    let ops = VmOps { pve: &pve, node: node.clone() };

    let mut first_pass = false;
    if existing.is_none() {
        let mut a = ActionRecord::new(&resource, "create", run.did());
        a.changes = match &c.vm.source {
            VmSource::Clone(src) => vec![Change {
                key: "clone".into(),
                from: None,
                to: Some(format!("template {} ({})", src.template, if src.full { "full" } else { "linked" })),
            }],
            _ => {
                let slots = crate::pve::vm::allocate_slots(c).map_err(Error::other)?;
                create_changes(&crate::pve::vm::create_params(c, &slots))
            }
        };
        if run.planning() {
            run.record(a);
            if c.vm.start {
                run.record(ActionRecord::new(&resource, "start", Status::Planned));
            }
            if let Some(w) = c.vm.install.as_ref().and_then(VmInstall::windows) {
                let mut i = ActionRecord::new(&resource, "install", Status::Planned);
                i.notes.push(install_note(w));
                run.record(i);
            }
            if c.os.is_some() {
                let mut o = ActionRecord::new("os", "configure", Status::Planned);
                o.notes.push("checked once the VM exists and runs".into());
                run.record(o);
            }
            return Ok(());
        }
        run.begin(&resource, "create");
        ops.create(c)?;
        run.record(a);
        first_pass = true;
    }

    let cfg = ops.config(id)?;
    let u = crate::pve::vm::diff(c, &cfg, first_pass).map_err(Error::other)?;
    for w in &u.warnings {
        run.warn(format!("{resource}: {w}"));
    }
    if u.is_empty() {
        if !first_pass {
            run.record(ActionRecord::new(&resource, "update", Status::Unchanged));
        }
    } else {
        let mut a = ActionRecord::new(&resource, if first_pass { "configure" } else { "update" }, run.did());
        a.changes = u.changes.clone();
        if !run.planning() {
            run.begin(&resource, "update");
            ops.update(id, &u)?;
        }
        run.record(a);
    }

    // An unattended install runs on a new VM, or resumes while its answer
    // disk is still attached (a previous run stopped waiting).
    let install = c.vm.install.as_ref().and_then(VmInstall::windows);
    let mut installing = false;
    if let Some(w) = install {
        let volume = crate::unattend::iso_volume(c, w);
        if first_pass {
            run.begin(&resource, "prepare install");
            prepare_install(&pve, &ops, c, w)?;
            installing = true;
        } else if crate::pve::vm::slot_with(&cfg, &volume).is_some() {
            if run.planning() {
                let mut i = ActionRecord::new(&resource, "install", Status::Planned);
                i.notes.push("an unattended install is still under way; apply waits for it".into());
                run.record(i);
                if c.os.is_some() {
                    let mut o = ActionRecord::new("os", "configure", Status::Planned);
                    o.notes.push("checked once Windows is installed".into());
                    run.record(o);
                }
                return Ok(());
            }
            installing = true;
        }
    }

    let mut status = ops.status(id)?;
    if !run.planning() && status == "running" && !installing {
        let pending = ops.pending(id)?;
        if !pending.is_empty() {
            run.warn(format!("{resource}: {} take effect after a reboot", pending.join(", ")));
            run.report.reboot_required = true;
        }
    }
    if c.vm.start && status != "running" {
        if !run.planning() {
            run.begin(&resource, "start");
            ops.start(id)?;
            status = "running".into();
            if installing && first_pass && crate::pve::vm::effective_bios(c) == Bios::Ovmf {
                // The Windows ISO's UEFI loader asks to "press any key to
                // boot from CD or DVD", and boots nothing if no one does.
                press_boot_key(&ops, id);
            }
        }
        run.record(ActionRecord::new(&resource, "start", run.did()));
    }
    if let (true, Some(w)) = (installing, install) {
        run.begin(&resource, "install");
        let result = wait_install(run, &pve, &ops, &node, id, w, &resource)?;
        finish_install(run, &pve, &ops, &node, c, w);
        let mut a = ActionRecord::new(&resource, "install", Status::Done);
        a.notes.push(install_note(w));
        if result != "ok" {
            for line in result.lines() {
                run.warn(format!(
                    "{resource}: first-logon step failed: {line} (log: C:\\ProgramData\\Jade\\install.log)"
                ));
            }
        }
        run.record(a);
    }

    let Some(os) = &c.os else { return Ok(()) };
    if status != "running" {
        let mut o = ActionRecord::new("os", "configure", Status::Planned);
        o.notes.push("checked once the VM runs".into());
        run.record(o);
        return Ok(());
    }
    let family = family_of(os);
    let conn = c.connection.clone().unwrap_or_default();
    let runner: Result<Box<dyn Runner + '_>> = (|| -> Result<Box<dyn Runner + '_>> {
        match &conn {
            VmGuestConnection::QemuAgent(q) => {
                let r = QgaRunner { pve: &pve, node: node.clone(), vmid: id, family };
                let wait = if run.planning() {
                    Duration::from_secs(10)
                } else {
                    Duration::from_secs(q.wait_timeout.unwrap_or(300))
                };
                r.wait_ready(wait)?;
                Ok(Box::new(r))
            }
            VmGuestConnection::Ssh(s) => {
                let host =
                    guest_host(run, s.host.clone(), c.vm.network.iter().map(|n| n.ip.as_deref()), || ops.guest_ip(id))?;
                let opts = s.options();
                let timeout = if run.planning() { Duration::from_secs(10) } else { GUEST_TIMEOUT };
                let raw = retry(timeout, || SshExec::connect(&host, &opts))?;
                Ok(Box::new(ShellRunner::new(raw, family, ssh_privilege(&opts, family))))
            }
            VmGuestConnection::Winrm(w) => {
                let host =
                    guest_host(run, w.host.clone(), c.vm.network.iter().map(|n| n.ip.as_deref()), || ops.guest_ip(id))?;
                let timeout = if run.planning() { Duration::from_secs(10) } else { GUEST_TIMEOUT };
                let raw =
                    retry(timeout, || WinrmExec::connect(&host, w.port, w.https, &w.user, &w.password, w.verify_tls))?;
                Ok(Box::new(ShellRunner::new(raw, Family::Windows, Privilege::None)))
            }
        }
    })();
    let mut runner = match runner {
        Ok(r) => r,
        Err(e) if run.planning() => {
            run.warn(format!("could not reach the guest OS, so `os` was not checked: {e}"));
            let mut o = ActionRecord::new("os", "configure", Status::Planned);
            o.notes.push("not checked: guest unreachable".into());
            run.record(o);
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    run.info(format!("guest: {}", runner.describe()));
    apply_os(run, runner.as_mut(), os, loaded)?;
    if let Os::Windows(w) = os
        && w.reboot
        && run.report.reboot_required
        && !run.planning()
    {
        run.begin(&resource, "reboot");
        ops.reboot(id)?;
        run.record(ActionRecord::new(&resource, "reboot", Status::Done));
        run.report.reboot_required = false;
    }
    Ok(())
}

fn install_note(w: &WindowsInstall) -> String {
    let image = match &w.image {
        WindowsImage::Index(i) => format!("image {i}"),
        WindowsImage::Name(n) => format!("`{n}`"),
    };
    format!("unattended Windows install of {image}, as {}", w.admin.user)
}

/// Upload the answer disk of a new VM and put it in its empty CD-ROM drive.
fn prepare_install(pve: &Pve, ops: &VmOps, c: &PveVmConfig, w: &WindowsInstall) -> Result<()> {
    let id = c.vm.id;
    let cfg = ops.config(id)?;
    let answer = crate::unattend::answer(c, w, &crate::pve::vm::macs(c, &cfg));
    let storage = crate::unattend::iso_storage(c, w);
    pve.upload_iso(&ops.node, &storage, &crate::unattend::iso_file_name(id), &answer.iso())?;
    let slots = crate::pve::vm::allocate_slots(c).map_err(Error::other)?;
    let slot = slots.cdroms.last().cloned().ok_or_else(|| Error::other("no CD-ROM slot for the answer disk"))?;
    ops.set_config(id, &[(slot, format!("{},media=cdrom", crate::unattend::iso_volume(c, w)))])?;
    // PVE adds a newly filled drive to the boot order; put it back. (It has to
    // be a second call: in the same one, PVE appends after applying `boot`.)
    let boot: Vec<_> = crate::pve::vm::create_params(c, &slots).into_iter().filter(|(k, _)| k == "boot").collect();
    ops.set_config(id, &boot)
}

/// Tap a key for long enough to catch the "boot from CD" prompt. A letter,
/// not Enter: if Setup is already up, Enter would press its Cancel button.
fn press_boot_key(ops: &VmOps, id: u32) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(40) {
        let _ = ops.sendkey(id, "a");
        std::thread::sleep(Duration::from_millis(1500));
    }
}

/// Wait until the first-logon script has written its marker; return it.
fn wait_install(
    run: &mut Run,
    pve: &Pve,
    ops: &VmOps,
    node: &str,
    id: u32,
    w: &WindowsInstall,
    resource: &str,
) -> Result<String> {
    let timeout = Duration::from_secs(u64::from(w.timeout) * 60);
    let start = Instant::now();
    let mut said = Instant::now();
    let mut agent = QgaRunner { pve, node: node.to_string(), vmid: id, family: Family::Windows };
    let check = format!("if (Test-Path '{m}') {{ Get-Content -Raw '{m}' }}", m = crate::unattend::MARKER);
    run.info(format!("{resource}: installing Windows; this takes a while (timeout {} min)", w.timeout));
    loop {
        if ops.status(id)? != "running" {
            return Err(Error::other(format!(
                "VM {id} stopped during the Windows install; its console shows why. Delete it (`jade destroy`) to start over"
            )));
        }
        if agent.wait_ready(Duration::ZERO).is_ok()
            && let Ok(out) = agent.run_script(&check)
        {
            let text = out.stdout_str().trim().trim_start_matches('\u{feff}').trim().to_string();
            if out.success() && !text.is_empty() {
                return Ok(text);
            }
        }
        if start.elapsed() > timeout {
            return Err(Error::Timeout(format!(
                "Windows was not installed after {} minutes. Check the VM's console; run apply again to keep waiting",
                w.timeout
            )));
        }
        if said.elapsed() > Duration::from_secs(300) {
            run.info(format!("{resource}: still installing ({} min)", start.elapsed().as_secs() / 60));
            said = Instant::now();
        }
        std::thread::sleep(Duration::from_secs(15));
    }
}

/// Eject and delete the answer disk. Failures only warn: Windows is installed.
fn finish_install(run: &mut Run, pve: &Pve, ops: &VmOps, node: &str, c: &PveVmConfig, w: &WindowsInstall) {
    let volume = crate::unattend::iso_volume(c, w);
    let eject = ops.config(c.vm.id).and_then(|cfg| {
        let Some(slot) = crate::pve::vm::slot_with(&cfg, &volume) else { return Ok(()) };
        ops.set_config(c.vm.id, &[(slot.clone(), "none,media=cdrom".into())])?;
        // PVE adds the drive to the boot order again when its media changes.
        let cfg = ops.config(c.vm.id)?;
        match cfg.get("boot").and_then(|b| b.as_str()).and_then(|b| crate::pve::vm::boot_without(b, &slot)) {
            Some(boot) => ops.set_config(c.vm.id, &[("boot".into(), boot)]),
            None => Ok(()),
        }
    });
    if let Err(e) = eject.and_then(|()| pve.delete_volume(node, &volume)) {
        run.warn(format!("could not remove the answer disk {volume} (it holds the admin password): {e}"));
    }
}

/// Work out a guest's address: explicit host, first static IP, or ask PVE.
fn guest_host<'a>(
    run: &Run,
    explicit: Option<String>,
    ips: impl Iterator<Item = Option<&'a str>>,
    mut lookup: impl FnMut() -> Result<Option<String>>,
) -> Result<String> {
    if let Some(h) = explicit {
        return Ok(h);
    }
    if let Some(ip) = first_static_ip(ips) {
        return Ok(ip);
    }
    let timeout = if run.planning() { Duration::from_secs(5) } else { GUEST_TIMEOUT };
    retry(timeout, || lookup()?.ok_or_else(|| Error::Timeout("the guest has not reported an IPv4 address yet".into())))
}

fn pve_lxc(run: &mut Run, c: &PveLxcConfig, loaded: &Loaded) -> Result<()> {
    let (pve, mut node) = connect_pve(run, &c.pve)?;
    let l = &c.lxc;
    let id = l.id;
    let resource = format!("pve-lxc/{id}");
    let existing = pve.find_guest(id)?;
    if let Some(g) = &existing {
        if g.kind != "lxc" {
            return Err(Error::other(format!("ID {id} is already used by a VM ({})", g.name)));
        }
        if g.template {
            return Err(Error::other(format!("container {id} is a template; pick another `lxc.id`")));
        }
        if g.node != node {
            if c.pve.node().is_some() {
                run.warn(format!("container {id} is on node {}, not {node}; managing it there", g.node));
            }
            node = g.node.clone();
        }
    }
    let ops = LxcOps { pve: &pve, node: node.clone() };

    let mut first_pass = false;
    if existing.is_none() {
        if !ops.template_present(&l.template)? {
            if !l.download_template {
                return Err(Error::Pve(format!(
                    "template `{}` is not on node {node}. Set `lxc.download_template: true`, or run `pveam download` on the node",
                    l.template
                )));
            }
            let mut a = ActionRecord::new(format!("template/{}", l.template), "download", run.did());
            if !run.planning() {
                run.begin(&a.resource.clone(), "download");
                ops.download_template(&l.template)?;
            }
            a.notes.push("from the Proxmox appliance index".into());
            run.record(a);
        }
        let mut a = ActionRecord::new(&resource, "create", run.did());
        a.changes = create_changes(&crate::pve::lxc::create_params(l, l.dns.as_ref()));
        if run.planning() {
            run.record(a);
            if l.start {
                run.record(ActionRecord::new(&resource, "start", Status::Planned));
            }
            if c.os.is_some() {
                let mut o = ActionRecord::new("os", "configure", Status::Planned);
                o.notes.push("checked once the container exists and runs".into());
                run.record(o);
            }
            return Ok(());
        }
        run.begin(&resource, "create");
        ops.create(l, l.dns.as_ref())?;
        run.record(a);
        first_pass = true;
    }

    let cfg = ops.config(id)?;
    let u = crate::pve::lxc::diff(l, l.dns.as_ref(), &cfg);
    for w in &u.warnings {
        run.warn(format!("{resource}: {w}"));
    }
    if u.is_empty() {
        if !first_pass {
            run.record(ActionRecord::new(&resource, "update", Status::Unchanged));
        }
    } else {
        let mut a = ActionRecord::new(&resource, "update", run.did());
        a.changes = u.changes.clone();
        if !run.planning() {
            run.begin(&resource, "update");
            ops.update(id, &u)?;
        }
        run.record(a);
    }

    let mut status = ops.status(id)?;
    if !run.planning() && status == "running" {
        let pending = ops.pending(id)?;
        if !pending.is_empty() {
            run.warn(format!("{resource}: {} take effect after a restart", pending.join(", ")));
            run.report.reboot_required = true;
        }
    }
    if l.start && status != "running" {
        if !run.planning() {
            run.begin(&resource, "start");
            ops.start(id)?;
            status = "running".into();
        }
        run.record(ActionRecord::new(&resource, "start", run.did()));
    }

    let Some(os) = c.os.clone().map(LinuxOnlyOs::into_os) else { return Ok(()) };
    if status != "running" {
        let mut o = ActionRecord::new("os", "configure", Status::Planned);
        o.notes.push("checked once the container runs".into());
        run.record(o);
        return Ok(());
    }
    let conn = c.connection.clone().unwrap_or(LxcGuestConnection::Pct(PctConnection {}));
    let runner: Result<Box<dyn Runner + '_>> = match &conn {
        LxcGuestConnection::Pct(_) => {
            let host = pve.host_shell().ok_or_else(|| Error::other("`pct` needs `pve.via: \"host\"`"))?;
            Ok(Box::new(ShellRunner::new(PctExec { host, vmid: id }, Family::Linux, Privilege::None)))
        }
        LxcGuestConnection::Ssh(s) => (|| -> Result<Box<dyn Runner + '_>> {
            let host = guest_host(run, s.host.clone(), l.network.iter().map(|n| n.ip.as_deref()), || ops.guest_ip(id))?;
            let opts = s.options();
            let timeout = if run.planning() { Duration::from_secs(10) } else { GUEST_TIMEOUT };
            let raw = retry(timeout, || SshExec::connect(&host, &opts))?;
            Ok(Box::new(ShellRunner::new(raw, Family::Linux, ssh_privilege(&opts, Family::Linux))))
        })(),
    };
    let mut runner = match runner {
        Ok(r) => r,
        Err(e) if run.planning() => {
            run.warn(format!("could not reach the container, so `os` was not checked: {e}"));
            let mut o = ActionRecord::new("os", "configure", Status::Planned);
            o.notes.push("not checked: container unreachable".into());
            run.record(o);
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    run.info(format!("guest: {}", runner.describe()));
    apply_os(run, runner.as_mut(), &os, loaded)
}

fn destroy_inner(run: &mut Run, config: &Config) -> Result<()> {
    let (access, id, kind) = match config {
        Config::Host(_) => return Err(Error::other("`destroy` applies to PVE guests and Docker projects, not hosts")),
        Config::Docker(c) => return docker_destroy(run, c),
        Config::PveVm(c) => (&c.pve, c.vm.id, "qemu"),
        Config::PveLxc(c) => (&c.pve, c.lxc.id, "lxc"),
    };
    let (pve, _) = connect_pve(run, access)?;
    let resource = format!("{}/{id}", config.kind());
    let Some(g) = pve.find_guest(id)? else {
        let mut a = ActionRecord::new(&resource, "delete", Status::Unchanged);
        a.notes.push("does not exist".into());
        run.record(a);
        return Ok(());
    };
    if g.kind != kind {
        return Err(Error::other(format!("ID {id} is a {}, not a {kind}; refusing to delete it", g.kind)));
    }
    let mut a = ActionRecord::new(&resource, "delete", if run.planning() { Status::Planned } else { Status::Done });
    a.notes.push(format!(
        "{} on node {} ({}), including its disks",
        if g.name.is_empty() { "unnamed" } else { &g.name },
        g.node,
        g.status
    ));
    if !run.planning() {
        run.begin(&resource, "delete");
        if kind == "qemu" {
            VmOps { pve: &pve, node: g.node.clone() }.destroy(id)?;
            if let Config::PveVm(c) = config
                && let Some(w) = c.vm.install.as_ref().and_then(VmInstall::windows)
            {
                let volume = crate::unattend::iso_volume(c, w);
                if pve.volume_exists(&g.node, &volume) {
                    pve.delete_volume(&g.node, &volume)?;
                    a.notes.push(format!("and its answer disk {volume}"));
                }
            }
        } else {
            LxcOps { pve: &pve, node: g.node.clone() }.destroy(id)?;
        }
    }
    run.record(a);
    Ok(())
}

// ---------------------------------------------------------------------------
// Docker
// ---------------------------------------------------------------------------

fn short_id(id: &str) -> String {
    id.trim_start_matches("sha256:").chars().take(12).collect()
}

fn docker_project(run: &mut Run, c: &DockerConfig, loaded: &Loaded) -> Result<()> {
    let d = Docker::connect(&c.docker)?;
    run.info(format!("connected: {}", d.describe()));
    let project = &c.project;

    for key in docker::used_networks(c) {
        let net = c.networks.get(&key).cloned().unwrap_or_default();
        let name = net.docker_name(project, &key);
        if d.network_exists(&name)? {
            continue;
        }
        if net.external {
            return Err(Error::other(format!("external network `{name}` does not exist")));
        }
        let resource = format!("network/{name}");
        if !run.planning() {
            run.begin(&resource, "create");
            d.create_network(project, &name, net.driver.as_deref(), net.internal)?;
        }
        run.record(ActionRecord::new(resource, "create", run.did()));
    }
    for (key, vol) in &c.volumes {
        let name = vol.docker_name(project, key);
        if d.volume_exists(&name)? {
            continue;
        }
        if vol.external {
            return Err(Error::other(format!("external volume `{name}` does not exist")));
        }
        let resource = format!("volume/{name}");
        if !run.planning() {
            run.begin(&resource, "create");
            d.create_volume(project, &name, vol.driver.as_deref())?;
        }
        run.record(ActionRecord::new(resource, "create", run.did()));
    }

    let order = docker::service_order(&c.services).map_err(Error::other)?;
    let mut expected = BTreeSet::new();
    // Services whose `os` can be checked now: (service, container, ready).
    let mut os_targets: Vec<(String, String, bool)> = Vec::new();
    for name in &order {
        let s = &c.services[name];
        let plan = docker::plan_service(c, name, s);
        expected.insert(plan.container.clone());
        let resource = format!("service/{name}");
        let existing = d.inspect(&plan.container)?;
        if let Some(ex) = &existing {
            match docker::label(ex, docker::LABEL_PROJECT) {
                Some(p) if p == project.as_str() => {}
                Some(p) => {
                    return Err(Error::other(format!("container `{}` belongs to Jade project `{p}`", plan.container)));
                }
                None => {
                    return Err(Error::other(format!(
                        "container `{}` exists but Jade did not create it; remove or rename it, or set `services.{name}.container_name`",
                        plan.container
                    )));
                }
            }
        }

        // The image.
        let mut image_id = d.image_id(&s.image)?;
        if image_id.is_none() && s.pull == PullPolicy::Never {
            return Err(Error::other(format!("image `{}` is not on the Docker host and `pull` is `never`", s.image)));
        }
        let pull = match s.pull {
            PullPolicy::Always => true,
            PullPolicy::Missing => image_id.is_none(),
            PullPolicy::Never => false,
        };
        if pull {
            let img_res = format!("image/{}", s.image);
            if run.planning() {
                if image_id.is_none() {
                    run.record(ActionRecord::new(img_res, "pull", Status::Planned));
                }
            } else {
                run.begin(&img_res, "pull");
                d.pull(&s.image)?;
                let new_id = d.image_id(&s.image)?;
                if new_id != image_id {
                    let mut a = ActionRecord::new(img_res, "pull", Status::Done);
                    if let Some(id) = &new_id {
                        a.notes.push(format!("image {}", short_id(id)));
                    }
                    run.record(a);
                }
                image_id = new_id;
            }
        }

        // Create, replace, or keep the container.
        let mut ready = false;
        match &existing {
            None => {
                let mut a = ActionRecord::new(&resource, "create", run.did());
                a.notes.push(format!("container {} from {}", plan.container, s.image));
                if !run.planning() {
                    run.begin(&resource, "create");
                    d.create(&plan)?;
                    if s.start {
                        d.start(&plan.container)?;
                        ready = true;
                    }
                }
                run.record(a);
            }
            Some(ex) => {
                let mut changes = match docker::stored_spec(ex) {
                    Some(stored) => docker::diff_spec(&stored, &plan.spec),
                    None => vec![Change { key: "jade.spec".into(), from: None, to: Some("(missing label)".into()) }],
                };
                let current = ex.get("Image").and_then(|v| v.as_str()).unwrap_or_default();
                if let Some(id) = &image_id
                    && !current.is_empty()
                    && current != id
                    && !changes.iter().any(|c| c.key == "image")
                {
                    changes.push(Change {
                        key: "image id".into(),
                        from: Some(short_id(current)),
                        to: Some(short_id(id)),
                    });
                }
                if changes.is_empty() {
                    let mut a = ActionRecord::new(&resource, "update", Status::Unchanged);
                    if run.planning() && s.pull == PullPolicy::Always {
                        a.notes.push("the image is pulled on apply; the container is replaced if it changed".into());
                    }
                    run.record(a);
                    let mut running = docker::is_running(ex);
                    if s.start && !running {
                        if !run.planning() {
                            run.begin(&resource, "start");
                            d.start(&plan.container)?;
                            running = true;
                        }
                        run.record(ActionRecord::new(&resource, "start", run.did()));
                    }
                    ready = running;
                } else {
                    let mut a = ActionRecord::new(&resource, "replace", run.did());
                    a.changes = changes;
                    a.notes.push(format!("container {} is recreated; named volumes are kept", plan.container));
                    if !run.planning() {
                        run.begin(&resource, "replace");
                        d.remove(&plan.container, false)?;
                        d.create(&plan)?;
                        if s.start {
                            d.start(&plan.container)?;
                            ready = true;
                        }
                    }
                    run.record(a);
                }
            }
        }
        if s.os.is_some() {
            os_targets.push((name.clone(), plan.container.clone(), ready));
        }
    }

    if c.remove_orphans {
        for (container, service) in d.project_containers(project)? {
            if expected.contains(&container) {
                continue;
            }
            let resource =
                if service.is_empty() { format!("container/{container}") } else { format!("service/{service}") };
            let mut a = ActionRecord::new(&resource, "remove", run.did());
            a.notes.push(format!("container {container} is no longer in the project"));
            if !run.planning() {
                run.begin(&resource, "remove");
                d.remove(&container, false)?;
            }
            run.record(a);
        }
    }

    for (name, container, ready) in os_targets {
        let os = c.services[&name].os.clone().expect("has os").into_os();
        let prefix = format!("service/{name}");
        if !ready {
            let mut o = ActionRecord::new(format!("{prefix}/os"), "configure", Status::Planned);
            o.notes.push(if c.services[&name].start {
                "checked once the container runs".into()
            } else {
                "the container is not started (`start: false`)".into()
            });
            run.record(o);
            continue;
        }
        let mut runner = ShellRunner::new(d.exec_in(&container), Family::Linux, Privilege::None);
        apply_os_in(run, &mut runner, &os, loaded, &prefix)?;
    }
    Ok(())
}

fn docker_destroy(run: &mut Run, c: &DockerConfig) -> Result<()> {
    let d = Docker::connect(&c.docker)?;
    run.info(format!("connected: {}", d.describe()));
    let containers = d.project_containers(&c.project)?;
    let networks = d.project_networks(&c.project)?;
    if containers.is_empty() && networks.is_empty() {
        let mut a = ActionRecord::new(format!("docker/{}", c.project), "delete", Status::Unchanged);
        a.notes.push("nothing to delete".into());
        run.record(a);
    }
    let status = if run.planning() { Status::Planned } else { Status::Done };
    for (container, service) in containers {
        let resource = if service.is_empty() { format!("container/{container}") } else { format!("service/{service}") };
        if !run.planning() {
            run.begin(&resource, "delete");
            d.remove(&container, true)?;
        }
        let mut a = ActionRecord::new(resource, "delete", status);
        a.notes.push(format!("container {container}"));
        run.record(a);
    }
    for net in networks {
        let resource = format!("network/{net}");
        if !run.planning() {
            run.begin(&resource, "delete");
            d.remove_network(&net)?;
        }
        run.record(ActionRecord::new(resource, "delete", status));
    }
    let volumes = d.project_volumes(&c.project)?;
    if !volumes.is_empty() {
        run.info(format!("kept volumes (delete with `docker volume rm`): {}", volumes.join(", ")));
    }
    Ok(())
}
