//! SECURITY.md, Logs: nothing sensitive reaches a log. The app has no logging framework; the
//! only output is `eprintln!` of fixed labels (`mail.delivery_failed`) and the one-time CLI
//! lines. This test reads every non-test source file and fails if a new output call prints
//! anything but a fixed label, so a person's data, a secret or a query can never be added to a
//! log without changing this list on purpose, in review.

use std::path::{Path, PathBuf};

/// Output calls that print something other than a literal label, with why each is safe.
/// Each entry is (file suffix, exact trimmed line).
const ALLOWED: [(&str, &str); 7] = [
    // The start-up error is an `io::Error` built from a fixed code such as `auth.config`.
    ("crates/app/src/main.rs", r#"eprintln!("{error}");"#),
    // The worker passes `&'static str` codes only.
    (
        "crates/worker/src/events.rs",
        r#"let mut sink = |code: &'static str| eprintln!("{code}");"#,
    ),
    // The installer prints its fixed progress labels, and the one-time enrolment secret that
    // the person running the install must copy once (decision 0007 / SECURITY.md credential custody).
    ("crates/cli/src/lib.rs", r#"println!("{label}");"#),
    ("crates/cli/src/lib.rs", r#"println!("{text}");"#),
    (
        "crates/cli/src/lib.rs",
        r#"println!("{}", label("install-seed"));"#,
    ),
    (
        "crates/cli/src/lib.rs",
        r#"println!("{}", setup.secret().as_str());"#,
    ),
    (
        "crates/cli/src/lib.rs",
        r#"println!("{}", label("install-success"));"#,
    ),
];

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if name != "tests" && name != "target" {
                sources(&path, out);
            }
        } else if path.extension().is_some_and(|e| e == "rs") {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if name != "tests.rs"
                && name != "testing.rs"
                && name != "build.rs"
                && !name.ends_with("_tests.rs")
            {
                out.push(path);
            }
        }
    }
}

/// Whether `name` appears in `line` as its own word, not as the end of a longer one
/// (`time_log::Log` is not `log::`).
fn uses_name(line: &str, name: &str) -> bool {
    line.match_indices(name).any(|(at, _)| {
        !line[..at]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || c == '_')
    })
}

/// A label is lowercase words joined by dots or underscores, such as `files.expire_failed`.
fn is_label(text: &str) -> bool {
    !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_lowercase() || c == '.' || c == '_' || c.is_ascii_digit())
}

#[test]
fn logs_carry_only_fixed_labels() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    sources(&root, &mut files);
    assert!(files.len() > 100, "found only {} source files", files.len());
    let mut checked = 0;
    let mut seen_allowed = vec![false; ALLOWED.len()];
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        let shown = std::fs::canonicalize(&file)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        // An inline `#[cfg(test)] mod tests {` sits at the end of a file; its output is not shipped.
        let lines: Vec<&str> = text.lines().map(str::trim).collect();
        let end = (0..lines.len())
            .find(|&i| {
                lines[i] == "#[cfg(test)]"
                    && lines
                        .get(i + 1)
                        .is_some_and(|n| n.starts_with("mod ") && n.ends_with('{'))
            })
            .unwrap_or(lines.len());
        for line in &lines[..end] {
            if line.starts_with("//") {
                continue;
            }
            for banned in ["dbg!(", "tracing::", "log::", "env_logger"] {
                assert!(!uses_name(line, banned), "{shown}: `{line}` uses {banned}");
            }
            if !["eprintln!(", "println!(", "eprint!(", "print!("]
                .iter()
                .any(|m| line.contains(m))
            {
                continue;
            }
            checked += 1;
            if let Some(i) = ALLOWED
                .iter()
                .position(|(suffix, exact)| shown.ends_with(suffix) && line.ends_with(exact))
            {
                seen_allowed[i] = true;
                continue;
            }
            // Otherwise it must be `eprintln!("some.label")` and nothing more.
            let inner = line
                .split_once("println!(\"")
                .and_then(|(_, rest)| rest.split_once("\")"))
                .map(|(label, _)| label);
            assert!(
                inner.is_some_and(is_label),
                "{shown}: `{line}` prints more than a fixed label; use a label or add it to ALLOWED with a reason"
            );
        }
    }
    assert!(
        checked >= 12,
        "expected to see the known output calls, saw {checked}"
    );
    for (i, (suffix, exact)) in ALLOWED.iter().enumerate() {
        assert!(
            seen_allowed[i],
            "ALLOWED entry no longer matches any line: {suffix} {exact}"
        );
    }
}
