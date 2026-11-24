//! Parser for Makefile-style dependency files (`.d`).
//!
//! Both `clang -MD -MF` and `rustc --emit=dep-info` emit this format. Parsing it
//! allows the CAS engine to automatically track transitive header and module
//! dependencies without requiring users to list them manually.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Reads and parses a `.d` depfile, returning the deduplicated list of prerequisite paths.
pub fn parse_depfile(path: &Path) -> Result<Vec<PathBuf>, String> {
    let contents = fs::read_to_string(path)
        .map_err(|e| format!("failed to read depfile {}: {e}", path.display()))?;
    Ok(parse_depfile_str(&contents))
}

/// Parses raw `.d` depfile text into deduplicated prerequisite paths.
pub fn parse_depfile_str(contents: &str) -> Vec<PathBuf> {
    // Join backslash-escaped line continuations (`\\\n` or `\\\r\n`).
    let normalized = contents.replace("\\\r\n", " ").replace("\\\n", " ");
    let mut deps = BTreeSet::new();

    for raw_line in normalized.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // Split on the first unescaped `:` separating targets from prerequisites.
        let Some(colon_idx) = find_rule_colon(line) else {
            continue;
        };
        let prereqs = &line[colon_idx + 1..];
        for token in split_make_tokens(prereqs) {
            if !token.is_empty() {
                deps.insert(PathBuf::from(token));
            }
        }
    }

    deps.into_iter().collect()
}

fn find_rule_colon(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == b':' {
            // Avoid splitting Windows drive letters like `C:\foo`.
            let is_drive = i == 1
                && bytes[0].is_ascii_alphabetic()
                && bytes.get(2).is_some_and(|&b| b == b'\\' || b == b'/');
            if !is_drive {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn split_make_tokens(s: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut chars = s.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(&next) = chars.peek()
                && (next == ' ' || next == '\\' || next == ':' || next == '#')
            {
                current.push(chars.next().unwrap());
                continue;
            }
            current.push(c);
        } else if c.is_ascii_whitespace() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
        } else {
            current.push(c);
        }
    }

    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_clang_multiline_depfile_with_escaped_spaces() {
        let input = "\
out/foo.o: src/foo.c \\\n\
  include/bar.h \\\n\
  path/with\\ space/baz.h include/bar.h\n";
        let deps = parse_depfile_str(input);
        assert_eq!(
            deps,
            vec![
                PathBuf::from("include/bar.h"),
                PathBuf::from("path/with space/baz.h"),
                PathBuf::from("src/foo.c"),
            ]
        );
    }

    #[test]
    fn parses_rustc_dep_info() {
        let input = "target/debug/app: src/main.rs src/lib.rs\n\nsrc/main.rs:\nsrc/lib.rs:\n";
        let deps = parse_depfile_str(input);
        assert_eq!(
            deps,
            vec![PathBuf::from("src/lib.rs"), PathBuf::from("src/main.rs")]
        );
    }
}
