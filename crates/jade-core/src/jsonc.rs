//! JSONC (JSON with comments) support.
//!
//! Strips `//` and `/* */` comments and trailing commas, replacing them with
//! spaces so that line and column numbers in parse errors stay correct.

/// Convert JSONC text to plain JSON, keeping byte offsets of everything else.
pub fn strip(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = bytes.to_vec();
    let mut i = 0;
    let n = bytes.len();
    // Position of the last comma seen outside strings/comments, if only
    // whitespace or comments followed it so far.
    let mut pending_comma: Option<usize> = None;

    while i < n {
        let c = bytes[i];
        match c {
            b'"' => {
                pending_comma = None;
                i += 1;
                while i < n {
                    match bytes[i] {
                        b'\\' => i += 2,
                        b'"' => {
                            i += 1;
                            break;
                        }
                        _ => i += 1,
                    }
                }
                continue;
            }
            b'/' if i + 1 < n && bytes[i + 1] == b'/' => {
                while i < n && bytes[i] != b'\n' {
                    out[i] = b' ';
                    i += 1;
                }
                continue;
            }
            b'/' if i + 1 < n && bytes[i + 1] == b'*' => {
                out[i] = b' ';
                out[i + 1] = b' ';
                i += 2;
                while i < n && !(bytes[i] == b'*' && i + 1 < n && bytes[i + 1] == b'/') {
                    if bytes[i] != b'\n' {
                        out[i] = b' ';
                    }
                    i += 1;
                }
                if i < n {
                    out[i] = b' ';
                    if i + 1 < n {
                        out[i + 1] = b' ';
                    }
                    i += 2;
                }
                continue;
            }
            b',' => pending_comma = Some(i),
            b'}' | b']' => {
                if let Some(p) = pending_comma.take() {
                    out[p] = b' ';
                }
            }
            b' ' | b'\t' | b'\r' | b'\n' => {}
            _ => pending_comma = None,
        }
        i += 1;
    }
    // Only ASCII bytes were replaced with ASCII spaces, and multi-byte UTF-8
    // sequences only occur inside strings or comments (comment bytes other than
    // newlines are all replaced), so the result is valid UTF-8.
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// Parse JSONC into a JSON value.
pub fn parse(input: &str) -> Result<serde_json::Value, serde_json::Error> {
    let input = input.strip_prefix('\u{feff}').unwrap_or(input);
    serde_json::from_str(&strip(input))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn strips_comments_and_trailing_commas() {
        let src = r#"
        // leading
        {
            "a": "http://x", // url keeps its slashes
            /* block
               comment */
            "b": [1, 2, 3,],
            "c": { "d": "/* not a comment */", },
            "e": "quote \" // still string",
        }"#;
        assert_eq!(
            parse(src).unwrap(),
            json!({
                "a": "http://x",
                "b": [1, 2, 3],
                "c": { "d": "/* not a comment */" },
                "e": "quote \" // still string"
            })
        );
    }

    #[test]
    fn keeps_line_numbers() {
        let src = "// c\n{\n  \"a\": 1,\n  \"b\": oops\n}";
        let err = parse(src).unwrap_err();
        assert_eq!(err.line(), 4);
    }

    #[test]
    fn comma_with_comment_before_close() {
        assert_eq!(parse("[1, // x\n]").unwrap(), json!([1]));
        assert_eq!(parse("{\"a\":1, /* x */ }").unwrap(), json!({"a":1}));
    }

    #[test]
    fn unicode_in_comments() {
        assert_eq!(parse("{\"a\": \"💚\" // jäde 💚\n}").unwrap(), json!({"a":"💚"}));
    }
}
