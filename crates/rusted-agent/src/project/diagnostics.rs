//! Compact, reviewable repair evidence. Only the controller marks a result
//! successful. A compiler message or a website reply is always data.
use rusted_types::{
    privacy,
    project::{CheckReport, Recipe},
};
use std::fmt::Write;

fn location(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("--> ")
        || line.starts_with("File \"") && line.contains(", line ")
        || line.split_once(':').is_some_and(|(path, n)| {
            path.contains('.') && n.as_bytes().first().is_some_and(u8::is_ascii_digit)
        })
}

// Scan the entire bounded stream for secrets before slicing. An omitted middle
// must never leave an isolated value without its identifying "token=" prefix.
fn excerpt(value: &str, limit: usize) -> String {
    let text = privacy::evidence_text(value, value.len());
    if text.len() <= limit {
        return text;
    }
    const GAP: &str = "\n[…]\n";
    let span = limit.saturating_sub(2 * GAP.len()) / 3;
    let head = text.floor_char_boundary(span);
    let tail = text.ceil_char_boundary(text.len() - span);
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        if start >= tail {
            break;
        }
        if start >= head && location(line) {
            let end = text.floor_char_boundary((start + span).min(tail));
            return format!(
                "{}{GAP}{}{GAP}{}",
                &text[..head],
                &text[start..end],
                &text[tail..]
            );
        }
        start += line.len();
    }
    let tail = text.ceil_char_boundary(text.len() - 2 * span);
    format!("{}{GAP}{}", &text[..head], &text[tail..])
}

pub(super) fn results(text: &mut String, report: &CheckReport, checks: &[Recipe]) {
    // Exclude run IDs and timing so identical failures do not invite another
    // submission when the only difference is the local attempt.
    for c in &report.commands {
        let outcome = if c.timed_out {
            "timed out".to_owned()
        } else {
            c.exit_code
                .map_or_else(|| "no confirmed exit".to_owned(), |n| format!("exit {n}"))
        };
        let _ = writeln!(
            text,
            "{} at project root [{}], {outcome}",
            c.recipe.argv().join(" "),
            c.environment
        );
        if c.truncated {
            text.push_str("Guest output reached its capture limit.\n");
        }
        if !c.successful() {
            if c.recipe.install() && c.exit_code == Some(0) && !c.timed_out {
                text.push_str("Dependency verification failed. Check the lockfile and cache.\n");
            }
            for (label, stream, limit) in [("stderr", &c.stderr, 1400), ("stdout", &c.stdout, 700)]
            {
                if !stream.is_empty() {
                    let _ = writeln!(text, "{label}\n{}", excerpt(stream, limit));
                }
            }
        }
    }
    for recipe in checks.iter().skip(report.commands.len()) {
        let _ = writeln!(text, "No result for {}", recipe.argv().join(" "));
    }
    for (index, f) in report.findings.iter().enumerate() {
        let status = match f.passed {
            Some(true) => "PASS",
            Some(false) => "FAIL",
            None => "UNVERIFIED",
        };
        // The complete conditions are already listed above in this order.
        let _ = writeln!(
            text,
            "[{status}] Criterion {} — {}",
            index + 1,
            privacy::evidence_text(&f.evidence, 512)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dev_007_019_keep_locations_and_bound_multibyte_diagnostics() {
        for source in [
            "  --> src/lib.rs:18:4",
            "src/main.c:19: error",
            "  File \"app.py\", line 8",
        ] {
            let pad = "対象".repeat(800);
            let body = format!("compile\n{pad}\n{source}\n{pad}\nfailed");
            let small = excerpt(&body, 700);
            assert!(small.len() <= 700 && small.starts_with("compile\n"));
            assert!(small.contains(source) && small.ends_with("\nfailed"));
        }
        let body = format!(
            "{}\nAPI_KEY = value\n{}",
            "a".repeat(1800),
            "b".repeat(1700)
        );
        assert_eq!(excerpt(&body, 700), "[redacted]");
        assert_eq!(excerpt("short\n", 700), "short\n");
    }
}
