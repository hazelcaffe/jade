use std::borrow::Cow;
use std::fmt;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A human-readable size such as `"512M"`, `"4G"`, `"1.5T"` or `"2GiB"`.
///
/// Units are binary (1G = 1024M). A bare number is bytes.
#[derive(Debug, Clone, PartialEq)]
pub struct Size {
    raw: String,
    bytes: u64,
}

pub const SIZE_PATTERN: &str = r"^[0-9]+(\.[0-9]+)?\s*([KkMmGgTt](i?[Bb])?|[Bb])?$";

const KIB: u64 = 1024;
const MIB: u64 = KIB * 1024;
const GIB: u64 = MIB * 1024;
const TIB: u64 = GIB * 1024;

impl Size {
    pub fn parse(input: &str) -> Result<Self, String> {
        let s = input.trim();
        let split = s.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(s.len());
        let (num, unit) = s.split_at(split);
        let num: f64 = num.parse().map_err(|_| format!("invalid size `{input}`: expected e.g. \"512M\" or \"4G\""))?;
        let unit = unit.trim().to_ascii_uppercase();
        let mult = match unit.as_str() {
            "" | "B" => 1,
            "K" | "KB" | "KIB" => KIB,
            "M" | "MB" | "MIB" => MIB,
            "G" | "GB" | "GIB" => GIB,
            "T" | "TB" | "TIB" => TIB,
            _ => return Err(format!("invalid size unit in `{input}` (use K, M, G or T)")),
        };
        let bytes = (num * mult as f64).round();
        if !bytes.is_finite() || bytes < 0.0 {
            return Err(format!("invalid size `{input}`"));
        }
        Ok(Size { raw: s.to_string(), bytes: bytes as u64 })
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Size in whole MiB, rounded up (PVE memory/swap unit).
    pub fn mib(&self) -> u64 {
        self.bytes.div_ceil(MIB)
    }

    /// Size in GiB, as PVE expects for `storage:SIZE` volume allocation.
    /// Whole numbers print without decimals.
    pub fn gib_string(&self) -> String {
        if self.bytes.is_multiple_of(GIB) {
            (self.bytes / GIB).to_string()
        } else {
            let g = self.bytes as f64 / GIB as f64;
            let s = format!("{g:.3}");
            s.trim_end_matches('0').trim_end_matches('.').to_string()
        }
    }

    /// A PVE size string with a unit suffix (e.g. for `resize`), using the
    /// largest unit that divides evenly.
    pub fn pve_string(&self) -> String {
        for (unit, m) in [("T", TIB), ("G", GIB), ("M", MIB), ("K", KIB)] {
            if self.bytes.is_multiple_of(m) && self.bytes >= m {
                return format!("{}{unit}", self.bytes / m);
            }
        }
        format!("{}K", self.bytes.div_ceil(KIB))
    }

    pub fn from_bytes(bytes: u64) -> Self {
        let mut s = Size { raw: String::new(), bytes };
        s.raw = s.pve_string();
        s
    }
}

impl fmt::Display for Size {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.raw)
    }
}

impl Serialize for Size {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.raw)
    }
}

impl<'de> Deserialize<'de> for Size {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Size::parse(&s).map_err(serde::de::Error::custom)
    }
}

impl JsonSchema for Size {
    fn schema_name() -> Cow<'static, str> {
        "Size".into()
    }
    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "string",
            "description": "A size such as \"512M\", \"4G\" or \"1.5T\". Units are binary (1G = 1024M).",
            "pattern": SIZE_PATTERN,
            "examples": ["512M", "4G", "32G"]
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_units() {
        assert_eq!(Size::parse("4G").unwrap().mib(), 4096);
        assert_eq!(Size::parse("512M").unwrap().mib(), 512);
        assert_eq!(Size::parse("2GiB").unwrap().mib(), 2048);
        assert_eq!(Size::parse("1.5G").unwrap().mib(), 1536);
        assert_eq!(Size::parse("32G").unwrap().gib_string(), "32");
        assert_eq!(Size::parse("512M").unwrap().gib_string(), "0.5");
        assert_eq!(Size::parse("1T").unwrap().pve_string(), "1T");
        assert_eq!(Size::parse("1536M").unwrap().pve_string(), "1536M");
        assert!(Size::parse("4X").is_err());
        assert!(Size::parse("big").is_err());
    }

    #[test]
    fn pattern_matches_parser() {
        let re = regex::Regex::new(SIZE_PATTERN).unwrap();
        for ok in ["4G", "512M", "2GiB", "1.5T", "100", "8 G", "16gb"] {
            assert!(re.is_match(ok), "{ok}");
            assert!(Size::parse(ok).is_ok(), "{ok}");
        }
        for bad in ["4X", "G", "-1G", "1.G"] {
            assert!(!re.is_match(bad), "{bad}");
        }
    }
}
