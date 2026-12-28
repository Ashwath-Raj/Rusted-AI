//! Conservative screening for engineering inputs, outbound context and execution evidence.
//! A match withholds the entire value, including subsequent lines of a key block.

/// Reject credentials even in common JSON, TOML and environment assignment forms.
/// Screening complements review of the exact material being sent.
#[must_use]
pub fn sensitive(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    if [
        "-----begin ",
        "authorization:",
        "bearer ",
        "cookie:",
        "x-api-key:",
        "github_pat_",
        "ghp_",
        "gho_",
        "xoxb-",
        "xoxp-",
        "sk-proj-",
        "sk-live-",
        "sk_live_",
        "sk_test_",
        "-----end private key",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
    {
        return true;
    }
    if lower
        .split(|c: char| c.is_whitespace() || "\"'\x60".contains(c))
        .any(|part| {
            (part.starts_with("sk-") || part.starts_with("akia")) && part.len() > 14
                || part.starts_with("eyj") && part.len() > 32 && part.matches('.').count() >= 2
                || part.split_once("://").is_some_and(|(_, rest)| {
                    rest.split('/')
                        .next()
                        .is_some_and(|host| host.contains('@'))
                })
        })
    {
        return true;
    }
    for (pos, ch) in lower.match_indices([':', '=']) {
        let key = lower[..pos]
            .trim_end_matches([' ', '\t', '\'', '"', '\x60'])
            .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
            .next()
            .unwrap_or("");
        if [
            "password",
            "passwd",
            "secret",
            "api_key",
            "api-key",
            "apikey",
            "token",
            "private_key",
            "accesskey",
            "access_key",
            "cookie",
            "sessionid",
            "authorization",
        ]
        .iter()
        .any(|suffix| key.ends_with(suffix))
        {
            let rest = lower[pos + ch.len()..].trim_start();
            if !rest.is_empty() && !rest.starts_with("[redacted]") {
                return true;
            }
        }
    }
    false
}

/// Bounded plain-text log output. Remove terminal control characters and withhold
/// the full output on a secret match to avoid leaking continuation lines.
#[must_use]
pub fn evidence_text(value: &str, max_bytes: usize) -> String {
    if sensitive(value) {
        return "[redacted]".to_owned();
    }
    value[..value.floor_char_boundary(max_bytes.min(value.len()))]
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sys_008_never_preserves_multiline_secrets_or_partial_utf8() {
        for sample in [
            "Cookie: session=something",
            "API_KEY = value",
            r#"{"password": "hidden"}"#,
            "-----BEGIN OPENSSH PRIVATE KEY-----\npart2\npart3",
            "https://user:pass@example.net/index",
            "client_secret='abc'",
            "X-Api-Key: secret",
            "export GITHUB_TOKEN=hidden",
            "Authorization: Bearer value",
        ] {
            assert_eq!(evidence_text(sample, 7), "[redacted]");
        }
        assert_eq!(evidence_text("éá", 3), "é");
        assert_eq!(
            evidence_text("src/main.rs:1:12\nerror", 40),
            "src/main.rs:1:12\nerror"
        );
    }
}
