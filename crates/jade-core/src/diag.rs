//! Diagnostics: errors and warnings tied to a location in the config.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

/// A problem in a config. `path` is a JSON Pointer (`/vm/disks/0/size`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub severity: Severity,
    pub path: String,
    pub message: String,
    /// 1-based line in the source file, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<usize>,
}

impl Diagnostic {
    pub fn error(path: impl Into<String>, message: impl Into<String>) -> Self {
        Diagnostic { severity: Severity::Error, path: path.into(), message: message.into(), line: None, column: None }
    }
    pub fn warning(path: impl Into<String>, message: impl Into<String>) -> Self {
        Diagnostic { severity: Severity::Warning, path: path.into(), message: message.into(), line: None, column: None }
    }
    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }
}

impl std::fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let sev = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        let path = if self.path.is_empty() { "/" } else { &self.path };
        match (self.line, self.column) {
            (Some(l), Some(c)) => write!(f, "{sev} at {l}:{c} ({path}): {}", self.message),
            _ => write!(f, "{sev} at {path}: {}", self.message),
        }
    }
}

impl Diagnostic {
    /// `/path: message`, without the severity (for lists that are all warnings).
    pub fn located(&self) -> String {
        let path = if self.path.is_empty() { "/" } else { &self.path };
        match (self.line, self.column) {
            (Some(l), Some(c)) => format!("{path} (line {l}:{c}): {}", self.message),
            _ => format!("{path}: {}", self.message),
        }
    }
}

pub fn has_errors(diags: &[Diagnostic]) -> bool {
    diags.iter().any(Diagnostic::is_error)
}

/// Convert serde_path_to_error's dotted path (`vm.disks[0].size`) to a JSON Pointer.
pub fn dotted_to_pointer(path: &str) -> String {
    if path == "." || path.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    for seg in path.split('.') {
        let mut rest = seg;
        if let Some(b) = rest.find('[') {
            let (name, idx) = rest.split_at(b);
            if !name.is_empty() {
                out.push('/');
                out.push_str(name);
            }
            rest = idx;
            while let Some(stripped) = rest.strip_prefix('[') {
                let close = stripped.find(']').unwrap_or(stripped.len());
                out.push('/');
                out.push_str(&stripped[..close]);
                rest = stripped.get(close + 1..).unwrap_or("");
            }
        } else {
            out.push('/');
            out.push_str(rest);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dotted() {
        assert_eq!(dotted_to_pointer("vm.disks[0].size"), "/vm/disks/0/size");
        assert_eq!(dotted_to_pointer("."), "");
        assert_eq!(dotted_to_pointer("os.users.hazel"), "/os/users/hazel");
    }
}
