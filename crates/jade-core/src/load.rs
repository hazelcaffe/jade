//! Loading configs: JSONC → interpolation → schema check → typed config →
//! semantic validation.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde_json::Value;

use crate::diag::{Diagnostic, dotted_to_pointer, has_errors};
use crate::interp::{self, Env, ProcessEnv};
use crate::spec::Config;
use crate::{jsonc, schema, validate};

/// A config that passed validation, with the directory relative paths resolve against.
#[derive(Debug, Clone)]
pub struct Loaded {
    pub config: Config,
    pub base_dir: PathBuf,
    /// Warnings found during validation.
    pub warnings: Vec<Diagnostic>,
}

/// Options for loading.
pub struct LoadOptions<'a> {
    pub base_dir: PathBuf,
    pub env: &'a dyn Env,
    /// Expand `${file:}` / `${env:}`. Turn off to validate a config's shape
    /// without needing its secrets.
    pub interpolate: bool,
}

impl Default for LoadOptions<'_> {
    fn default() -> Self {
        LoadOptions { base_dir: PathBuf::from("."), env: &ProcessEnv, interpolate: true }
    }
}

/// Load and validate a config file.
pub fn load_file(path: impl AsRef<Path>) -> Result<Loaded, Vec<Diagnostic>> {
    let path = path.as_ref();
    let text = std::fs::read_to_string(path)
        .map_err(|e| vec![Diagnostic::error("", format!("cannot read {}: {e}", path.display()))])?;
    let base_dir = path
        .parent()
        .map(|p| if p.as_os_str().is_empty() { Path::new(".") } else { p })
        .unwrap_or(Path::new("."))
        .to_path_buf();
    load_str(&text, &LoadOptions { base_dir, ..Default::default() })
}

/// Load and validate config text (JSON or JSONC).
pub fn load_str(text: &str, opts: &LoadOptions) -> Result<Loaded, Vec<Diagnostic>> {
    let value = jsonc::parse(text).map_err(|e| {
        let mut d = Diagnostic::error("", format!("invalid JSON: {e}"));
        d.line = Some(e.line());
        d.column = Some(e.column());
        vec![d]
    })?;
    let mut loaded = load_value(value, opts)?;
    // Attach line numbers where we can find the key in the source.
    for w in &mut loaded.warnings {
        locate(text, w);
    }
    Ok(loaded)
}

/// Load and validate an already-parsed value (used by the SDK).
pub fn load_value(mut value: Value, opts: &LoadOptions) -> Result<Loaded, Vec<Diagnostic>> {
    let mut diags = Vec::new();
    if opts.interpolate {
        diags.extend(interp::interpolate(&mut value, &opts.base_dir, opts.env));
        if has_errors(&diags) {
            return Err(diags);
        }
    }

    // 1. Typed deserialization: best messages for wrong types, unknown and missing fields.
    let config: Config = match serde_path_to_error::deserialize(&value) {
        Ok(c) => c,
        Err(e) => {
            let path = dotted_to_pointer(&e.path().to_string());
            let msg = e.into_inner().to_string();
            diags.push(Diagnostic::error(path, msg));
            // The schema check often has a more specific explanation.
            diags.extend(schema_check(&value, !opts.interpolate).into_iter().take(5));
            dedupe(&mut diags);
            return Err(diags);
        }
    };

    // 2. The JSON Schema: patterns and ranges, so the editor, the SDK and the
    //    engine all enforce exactly the same rules.
    diags.extend(schema_check(&value, !opts.interpolate));

    // 3. Rules that need more than one field at a time.
    diags.extend(validate::validate(&config, &opts.base_dir));

    if has_errors(&diags) {
        return Err(diags);
    }
    Ok(Loaded { config, base_dir: opts.base_dir.clone(), warnings: diags })
}

fn validator() -> &'static jsonschema::Validator {
    static V: OnceLock<jsonschema::Validator> = OnceLock::new();
    V.get_or_init(|| jsonschema::validator_for(&schema::schema()).expect("generated schema is valid"))
}

/// Validate a value against the Jade JSON Schema. With `allow_refs`,
/// unexpanded `${...}` references don't fail string checks.
pub fn schema_check(value: &Value, allow_refs: bool) -> Vec<Diagnostic> {
    validator()
        .iter_errors(value)
        .filter(|e| !(allow_refs && e.instance().as_str().is_some_and(|s| s.contains("${"))))
        .map(|e| Diagnostic::error(e.instance_path().to_string(), e.to_string()))
        .collect()
}

fn dedupe(diags: &mut Vec<Diagnostic>) {
    let mut seen = std::collections::HashSet::new();
    diags.retain(|d| seen.insert((d.path.clone(), d.message.clone())));
}

/// Best-effort: find the line of the last key in a JSON Pointer.
pub fn locate(text: &str, d: &mut Diagnostic) {
    if d.line.is_some() {
        return;
    }
    let Some(last) = d.path.rsplit('/').find(|s| !s.is_empty() && s.parse::<usize>().is_err()) else {
        return;
    };
    let needle = format!("\"{}\"", last.replace("~1", "/").replace("~0", "~"));
    if let Some(off) = text.find(&needle) {
        let line = text[..off].matches('\n').count() + 1;
        let col = off - text[..off].rfind('\n').map(|p| p + 1).unwrap_or(0) + 1;
        d.line = Some(line);
        d.column = Some(col);
    }
}

/// Same as [`load_str`] but locates error lines too.
pub fn load_str_located(text: &str, opts: &LoadOptions) -> Result<Loaded, Vec<Diagnostic>> {
    load_str(text, opts).map_err(|mut ds| {
        for d in &mut ds {
            locate(text, d);
        }
        ds
    })
}
