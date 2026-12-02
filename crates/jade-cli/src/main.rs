//! `jade`: plan and apply Jade configs.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use jade_core::engine::{ActionRecord, Event, Report, Status};
use jade_core::{Diagnostic, LoadOptions, Loaded, Severity};

#[derive(Parser)]
#[command(name = "jade", version, about = "Infrastructure as code (or JSON) for Linux, Windows and Proxmox VE")]
struct Cli {
    #[command(subcommand)]
    command: Command,
    /// Print machine-readable JSON instead of text.
    #[arg(long, global = true)]
    json: bool,
    /// Disable colors.
    #[arg(long, global = true)]
    no_color: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Check configs against the schema and Jade's rules. Connects to nothing.
    Validate {
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// Leave `${file:}` / `${env:}` unexpanded (validate without the secrets).
        #[arg(long)]
        no_interpolate: bool,
    },
    /// Show what `apply` would change. Reads live state, changes nothing.
    Plan { file: PathBuf },
    /// Converge the target to the config.
    Apply {
        file: PathBuf,
        /// Do not ask for confirmation.
        #[arg(short, long)]
        yes: bool,
    },
    /// Delete what the config created: the PVE guest with its disks, or the
    /// Docker project's containers and networks (named volumes are kept).
    Destroy {
        file: PathBuf,
        /// Do not ask for confirmation.
        #[arg(short, long)]
        yes: bool,
    },
    /// Write the answer disk of a `pve-vm` config with `vm.install`, without
    /// touching PVE: an ISO (`-o answer.iso`), or a folder holding
    /// `autounattend.xml` and `jade-setup.ps1`. Copy the folder's files to the
    /// root of a Windows install USB stick to install real hardware the same way.
    Unattend {
        file: PathBuf,
        #[arg(short, long)]
        out: PathBuf,
    },
    /// Print the JSON Schema for Jade configs.
    Schema {
        /// Write to this file instead of stdout.
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
    /// Print the TypeScript types for Jade configs (what the npm package ships).
    #[command(hide = true)]
    Typescript {
        #[arg(short, long)]
        out: Option<PathBuf>,
    },
}

struct Style {
    color: bool,
}

impl Style {
    fn paint(&self, code: &str, s: &str) -> String {
        if self.color { format!("\x1b[{code}m{s}\x1b[0m") } else { s.to_string() }
    }
    fn green(&self, s: &str) -> String {
        self.paint("32", s)
    }
    fn yellow(&self, s: &str) -> String {
        self.paint("33", s)
    }
    fn red(&self, s: &str) -> String {
        self.paint("31", s)
    }
    fn dim(&self, s: &str) -> String {
        self.paint("2", s)
    }
    fn bold(&self, s: &str) -> String {
        self.paint("1", s)
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let style =
        Style { color: !cli.no_color && std::io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none() };
    match run(&cli, &style) {
        Ok(code) => code,
        Err(msg) => {
            eprintln!("{} {msg}", style.red("error:"));
            ExitCode::from(1)
        }
    }
}

fn run(cli: &Cli, style: &Style) -> Result<ExitCode, String> {
    match &cli.command {
        Command::Schema { out } | Command::Typescript { out } => {
            let text = if matches!(cli.command, Command::Schema { .. }) {
                jade_core::schema::schema_string()
            } else {
                jade_core::typescript::generate()
            };
            match out {
                Some(p) => std::fs::write(p, text).map_err(|e| format!("writing {}: {e}", p.display()))?,
                None => print!("{text}"),
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Unattend { file, out } => {
            let loaded = load_or_print(file, style)?;
            let jade_core::spec::Config::PveVm(c) = &loaded.config else {
                return Err("`unattend` needs a `pve-vm` config with `vm.install`".into());
            };
            let Some(w) = c.vm.install.as_ref().and_then(|i| i.windows()) else {
                return Err("this config has no `vm.install`".into());
            };
            // No VM, so no MAC addresses: static IPs are left to DHCP.
            let answer = jade_core::unattend::answer(c, w, &[]);
            let write =
                |p: &Path, data: &[u8]| std::fs::write(p, data).map_err(|e| format!("writing {}: {e}", p.display()));
            if out.extension().is_some_and(|e| e.eq_ignore_ascii_case("iso")) {
                write(out, &answer.iso())?;
            } else {
                std::fs::create_dir_all(out).map_err(|e| format!("creating {}: {e}", out.display()))?;
                write(&out.join("autounattend.xml"), answer.xml.as_bytes())?;
                write(&out.join(jade_core::unattend::SCRIPT_NAME), answer.script.as_bytes())?;
            }
            eprintln!("{} wrote {} (it contains the admin password)", style.green("✓"), out.display());
            Ok(ExitCode::SUCCESS)
        }
        Command::Validate { files, no_interpolate } => {
            let mut failed = false;
            let mut results = Vec::new();
            for f in files {
                let res = load(f, !no_interpolate);
                match &res {
                    Ok(l) => {
                        if !cli.json {
                            eprintln!(
                                "{} {} {}",
                                style.green("✓"),
                                f.display(),
                                style.dim(&format!("({})", l.config.label()))
                            );
                            print_diags(f, &l.warnings, style);
                        }
                        results.push(serde_json::json!({ "file": f, "valid": true, "kind": l.config.kind(), "diagnostics": l.warnings }));
                    }
                    Err(d) => {
                        failed = true;
                        if !cli.json {
                            eprintln!("{} {}", style.red("✗"), f.display());
                            print_diags(f, d, style);
                        }
                        results.push(serde_json::json!({ "file": f, "valid": false, "diagnostics": d }));
                    }
                }
            }
            if cli.json {
                println!("{}", serde_json::to_string_pretty(&results).unwrap());
            }
            Ok(if failed { ExitCode::from(2) } else { ExitCode::SUCCESS })
        }
        Command::Plan { file } => {
            let loaded = load_or_print(file, style)?;
            let report = jade_core::plan(&loaded, &mut observer(cli.json, style));
            finish(cli, style, &report, "plan")
        }
        Command::Apply { file, yes } => {
            let loaded = load_or_print(file, style)?;
            if !yes {
                let plan = jade_core::plan(&loaded, &mut observer(cli.json, style));
                if !plan.ok() {
                    return finish(cli, style, &plan, "plan");
                }
                if !plan.changed {
                    if cli.json {
                        println!("{}", serde_json::to_string_pretty(&plan).unwrap());
                    } else {
                        eprintln!("\n{}", style.green("Nothing to change."));
                    }
                    return Ok(ExitCode::SUCCESS);
                }
                summary(style, &plan, "plan");
                if !confirm(&format!("Apply these changes to {}?", loaded.config.label()))? {
                    eprintln!("Cancelled.");
                    return Ok(ExitCode::from(1));
                }
            }
            let report = jade_core::apply(&loaded, &mut observer(cli.json, style));
            finish(cli, style, &report, "apply")
        }
        Command::Destroy { file, yes } => {
            let loaded = load_or_print(file, style)?;
            if !yes {
                let plan = jade_core::destroy(&loaded, false, &mut observer(cli.json, style));
                if !plan.ok() || !plan.changed {
                    return finish(cli, style, &plan, "destroy");
                }
                if !confirm(&format!(
                    "{} Delete {} and all its disks?",
                    style.red("This cannot be undone."),
                    loaded.config.label()
                ))? {
                    eprintln!("Cancelled.");
                    return Ok(ExitCode::from(1));
                }
            }
            let report = jade_core::destroy(&loaded, true, &mut observer(cli.json, style));
            finish(cli, style, &report, "destroy")
        }
    }
}

fn load(file: &Path, interpolate: bool) -> Result<Loaded, Vec<Diagnostic>> {
    let text = std::fs::read_to_string(file)
        .map_err(|e| vec![Diagnostic::error("", format!("cannot read {}: {e}", file.display()))])?;
    let base_dir = file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    jade_core::load::load_str_located(&text, &LoadOptions { base_dir, interpolate, ..Default::default() })
}

fn load_or_print(file: &Path, style: &Style) -> Result<Loaded, String> {
    match load(file, true) {
        Ok(l) => Ok(l),
        Err(d) => {
            print_diags(file, &d, style);
            Err(format!("{} is not valid", file.display()))
        }
    }
}

fn print_diags(file: &Path, diags: &[Diagnostic], style: &Style) {
    for d in diags {
        let sev = match d.severity {
            Severity::Error => style.red("error"),
            Severity::Warning => style.yellow("warning"),
        };
        let loc = match (d.line, d.column) {
            (Some(l), Some(c)) => format!("{}:{l}:{c}", file.display()),
            _ => file.display().to_string(),
        };
        let path = if d.path.is_empty() { String::new() } else { format!(" {}", style.dim(&d.path)) };
        eprintln!("  {sev}: {}\n    {}{path}", d.message, style.dim(&format!("at {loc}")));
    }
}

fn observer<'a>(json: bool, style: &'a Style) -> impl FnMut(Event) + 'a {
    move |e: Event| {
        if json {
            return;
        }
        match e {
            Event::Info(m) => eprintln!("{}", style.dim(m)),
            Event::Warning(m) => eprintln!("{} {m}", style.yellow("warning:")),
            Event::Begin { resource, op } => {
                if std::io::stderr().is_terminal() {
                    eprint!("{}", style.dim(&format!("  … {op} {resource}\r")));
                    let _ = std::io::stderr().flush();
                }
            }
            Event::Action(a) => print_action(style, a),
        }
    }
}

fn print_action(style: &Style, a: &ActionRecord) {
    let clear = if std::io::stderr().is_terminal() { "\x1b[2K" } else { "" };
    let (mark, verb) = match a.status {
        Status::Planned => (style.yellow("~"), style.yellow(&format!("will {}", a.op))),
        Status::Done => (style.green("✓"), style.green(&past(&a.op))),
        Status::Unchanged => (style.dim("="), style.dim("unchanged")),
        Status::Failed => (style.red("✗"), style.red(&format!("{} failed", a.op))),
    };
    eprintln!("{clear}{mark} {} {verb}", style.bold(&a.resource));
    for c in &a.changes {
        match (&c.from, &c.to) {
            (Some(f), Some(t)) => eprintln!("    {}: {} → {}", c.key, style.red(f), style.green(t)),
            (None, Some(t)) => eprintln!("    {}: {}", c.key, style.green(t)),
            (Some(f), None) => eprintln!("    {}: {}", c.key, style.red(f)),
            (None, None) => eprintln!("    {}", c.key),
        }
    }
    for n in &a.notes {
        eprintln!("    {}", n);
    }
    if let Some(o) = &a.output {
        for l in o.lines() {
            eprintln!("    {}", style.dim(&format!("│ {l}")));
        }
    }
}

fn past(op: &str) -> String {
    match op {
        "create" => "created".into(),
        "update" => "updated".into(),
        "start" => "started".into(),
        "configure" => "configured".into(),
        "run" => "ran".into(),
        "delete" => "deleted".into(),
        "download" => "downloaded".into(),
        "reboot" => "rebooting".into(),
        other => format!("{other} done"),
    }
}

fn summary(style: &Style, r: &Report, what: &str) {
    let count = |s: Status| r.actions.iter().filter(|a| a.status == s).count();
    let changed = count(Status::Planned) + count(Status::Done);
    let unchanged = count(Status::Unchanged);
    let secs = r.duration_ms as f64 / 1000.0;
    eprintln!();
    match &r.error {
        Some(e) => eprintln!("{} {} failed after {secs:.1}s: {}", style.red("✗"), what, e.message),
        None => {
            let verb = if r.mode == jade_core::Mode::Plan { "to change" } else { "changed" };
            eprintln!("{} {changed} {verb}, {unchanged} unchanged ({secs:.1}s)", style.bold(&format!("{what}:")));
        }
    }
    if r.reboot_required {
        eprintln!("{}", style.yellow("A reboot is needed to finish some changes."));
    }
}

fn finish(cli: &Cli, style: &Style, report: &Report, what: &str) -> Result<ExitCode, String> {
    if cli.json {
        println!("{}", serde_json::to_string_pretty(report).unwrap());
    } else {
        summary(style, report, what);
    }
    Ok(if report.ok() { ExitCode::SUCCESS } else { ExitCode::from(1) })
}

fn confirm(question: &str) -> Result<bool, String> {
    if !std::io::stdin().is_terminal() {
        return Err("not a terminal: pass --yes to confirm".into());
    }
    eprint!("\n{question} [y/N] ");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).map_err(|e| e.to_string())?;
    Ok(matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes"))
}
