//! Jade: infrastructure as code (or JSON) for Linux and Windows hosts, and
//! Proxmox VE VMs and containers.
//!
//! ```no_run
//! let loaded = jade_core::load_file("examples/json/pve-vm.jsonc").expect("valid config");
//! let report = jade_core::plan(&loaded, &mut |_event| {});
//! println!("{}", serde_json::to_string_pretty(&report).unwrap());
//! ```

pub mod diag;
pub mod docker;
pub mod engine;
pub mod error;
pub mod interp;
pub mod iso;
pub mod jsonc;
pub mod load;
pub mod provision;
pub mod pve;
pub mod schema;
pub mod spec;
pub mod transport;
pub mod typescript;
pub mod unattend;
pub mod validate;

pub use diag::{Diagnostic, Severity};
pub use engine::{ActionRecord, Event, Mode, Report, Status, apply, destroy, plan, run_command};
pub use error::{Error, Result};
pub use load::{LoadOptions, Loaded, load_file, load_str, load_value};
pub use spec::Config;

/// Jade's version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
