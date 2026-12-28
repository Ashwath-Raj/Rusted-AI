//! Strict, atomic unified-diff checking in memory. No fuzz, strip-count guessing,
//! hooks, executable modes, partial application or host Git process.

mod review;
use super::*;
use std::fmt::Write;
use std::iter::Peekable;
use std::str::SplitInclusive;

type Lines<'a> = Peekable<SplitInclusive<'a, char>>;
const BAD_DIFF: ProjectError =
    Invalid("Expected a complete text-only unified diff with exact file and hunk headers.");
const NO_NL: &str = "\\ No newline at end of file";

fn text_body(bytes: Option<&Vec<u8>>) -> std::result::Result<&str, ()> {
    let body = bytes.map_or(&[][..], Vec::as_slice);
    if body.contains(&0) {
        return Err(());
    }
    std::str::from_utf8(body).map_err(|_| ())
}

fn path_field<'a>(header: &'a str, prefix: &str, side: &str) -> Result<Option<&'a str>> {
    let field = header
        .strip_prefix(prefix)
        .ok_or(BAD_DIFF)?
        .trim_end_matches('\n')
        .split('\t')
        .next()
        .ok_or(BAD_DIFF)?;
    if field == "/dev/null" {
        return Ok(None);
    }
    let path = field.strip_prefix(side).unwrap_or(field);
    check_path(path)?;
    Ok(Some(path))
}

fn range(raw: &str, prefix: char) -> Result<(usize, usize)> {
    let text = raw.strip_prefix(prefix).ok_or(BAD_DIFF)?;
    let (start, count) = text.split_once(',').unwrap_or((text, "1"));
    let index = start.parse::<usize>().map_err(|_| BAD_DIFF)?;
    let count = count.parse::<usize>().map_err(|_| BAD_DIFF)?;
    if index > MAX_TREE_BYTES || count > MAX_TREE_BYTES {
        return Err(BAD_DIFF);
    }
    Ok((
        if count == 0 {
            index
        } else {
            index.checked_sub(1).ok_or(BAD_DIFF)?
        },
        count,
    ))
}

fn hunks(source: &[u8], lines: &mut Lines<'_>) -> Result<Vec<u8>> {
    let mut old = std::str::from_utf8(source)
        .map_err(|_| BAD_DIFF)?
        .split_inclusive('\n');
    let (mut old_pos, mut new_pos, mut output) = (0, 0, String::new());
    let mut changed = false;
    while lines.peek().is_some_and(|line| line.starts_with("@@ ")) {
        let header = lines.next().ok_or(BAD_DIFF)?;
        let mut fields = header.split_whitespace();
        if fields.next() != Some("@@") {
            return Err(BAD_DIFF);
        }
        let (old_start, mut remove) = range(fields.next().ok_or(BAD_DIFF)?, '-')?;
        let (new_start, mut add) = range(fields.next().ok_or(BAD_DIFF)?, '+')?;
        if fields.next() != Some("@@") || old_pos > old_start {
            return Err(BAD_DIFF);
        }
        while old_pos < old_start {
            output.push_str(old.next().ok_or(Conflict)?);
            old_pos += 1;
            new_pos += 1;
        }
        if new_pos != new_start {
            return Err(Conflict);
        }
        while remove > 0 || add > 0 {
            let line = lines.next().ok_or(BAD_DIFF)?;
            let kind = *line.as_bytes().first().ok_or(BAD_DIFF)?;
            if !matches!(kind, b' ' | b'+' | b'-') {
                return Err(BAD_DIFF);
            }
            let mut body = &line[1..];
            if lines
                .peek()
                .is_some_and(|next| next.trim_end_matches('\n') == NO_NL)
            {
                lines.next();
                body = body.strip_suffix('\n').ok_or(BAD_DIFF)?;
            } else if !body.ends_with('\n') {
                return Err(BAD_DIFF);
            }
            changed |= kind != b' ';
            if kind != b'+' {
                remove = remove.checked_sub(1).ok_or(BAD_DIFF)?;
                if old.next() != Some(body) {
                    return Err(Conflict);
                }
                old_pos += 1;
            }
            if kind != b'-' {
                add = add.checked_sub(1).ok_or(BAD_DIFF)?;
                output.push_str(body);
                new_pos += 1;
            }
        }
    }
    if !changed {
        return Err(BAD_DIFF);
    }
    for line in old {
        output.push_str(line);
    }
    Ok(output.into_bytes())
}

impl SourceTree {
    /// A successful dry run returns an independent candidate. Nothing is
    /// committed until its changed paths, bytes and base digest are reviewed.
    pub fn dry_run(&self, bytes: &[u8], expected_tree: &str) -> Result<Self> {
        if self.identity() != expected_tree {
            return Err(Conflict);
        }
        if bytes.is_empty() || bytes.len() > MAX_PACKAGE_BYTES || bytes.contains(&0) {
            return Err(BAD_DIFF);
        }
        let patch = std::str::from_utf8(bytes).map_err(|_| BAD_DIFF)?;
        let mut lines = patch.split_inclusive('\n').peekable();
        let mut seen = BTreeSet::new();
        let mut out = self.0.clone();
        while let Some(first) = lines.peek().copied() {
            let mut git_header = None;
            let mut creating = None;
            if first.starts_with("diff --git ") {
                git_header = lines.next();
                creating = match lines.peek().map(|s| s.trim_end()) {
                    Some("new file mode 100644") => Some(true),
                    Some("deleted file mode 100644") => Some(false),
                    _ => None,
                };
                if creating.is_some() {
                    lines.next();
                }
                if lines.peek().is_some_and(|s| s.starts_with("index ")) {
                    let index = lines.next().ok_or(BAD_DIFF)?.trim_end();
                    let pair = index.strip_prefix("index ").ok_or(BAD_DIFF)?;
                    let pair = pair.strip_suffix(" 100644").unwrap_or(pair);
                    let (a, b) = pair.split_once("..").ok_or(BAD_DIFF)?;
                    if [a, b].iter().any(|id| {
                        id.is_empty()
                            || id.len() > 64
                            || !id.bytes().all(|ch| ch.is_ascii_hexdigit())
                    }) {
                        return Err(BAD_DIFF);
                    }
                }
                // Git represents empty files with a mode header and no hunks.
                // Require identical, exact source and target paths. A deletion
                // without a hunk may only remove a genuinely empty file.
                if let Some(create) = creating
                    && lines
                        .peek()
                        .is_none_or(|line| line.starts_with("diff --git "))
                {
                    let pair = first
                        .strip_prefix("diff --git a/")
                        .ok_or(BAD_DIFF)?
                        .strip_suffix('\n')
                        .ok_or(BAD_DIFF)?;
                    let name = pair
                        .get(..pair.len().checked_sub(3).ok_or(BAD_DIFF)? / 2)
                        .ok_or(BAD_DIFF)?;
                    check_path(name)?;
                    if pair != format!("{name} b/{name}")
                        || !seen.insert(name)
                        || seen.len() > MAX_FILES
                    {
                        return Err(BAD_DIFF);
                    }
                    match (create, self.0.get(name)) {
                        (true, None) => {
                            out.insert(name.to_owned(), Vec::new());
                        }
                        (false, Some(bytes)) if bytes.is_empty() => {
                            out.remove(name);
                        }
                        _ => return Err(Conflict),
                    }
                    continue;
                }
            }
            let from = path_field(lines.next().ok_or(BAD_DIFF)?, "--- ", "a/")?;
            let to = path_field(lines.next().ok_or(BAD_DIFF)?, "+++ ", "b/")?;
            if creating.is_some_and(|create| create != from.is_none() || create != to.is_some()) {
                return Err(BAD_DIFF);
            }
            let name = from.or(to).ok_or(BAD_DIFF)?;
            if let Some(header) = git_header
                && header.trim_end_matches('\n') != format!("diff --git a/{name} b/{name}")
            {
                return Err(BAD_DIFF);
            }
            if from.is_some() && to.is_some() && from != to
                || !seen.insert(name)
                || seen.len() > MAX_FILES
            {
                return Err(BAD_DIFF);
            }
            let old = match (from, self.0.get(name)) {
                (None, None) => &[][..],
                (Some(_), Some(bytes)) => bytes.as_slice(),
                _ => return Err(Conflict),
            };
            let content = hunks(old, &mut lines)?;
            if to.is_some() {
                out.insert(name.to_owned(), content);
            } else if content.is_empty() {
                out.remove(name);
            } else {
                return Err(Conflict);
            }
        }
        Self::validated(out)
    }

    /// Bounded review diff with contextual hunks and exact binary fingerprints.
    #[must_use]
    pub fn diff(&self, next: &Self) -> String {
        let mut text = String::new();
        for change in self.changes(next) {
            let path = &change.path;
            let a = self.0.get(path);
            let b = next.0.get(path);
            let _ = writeln!(text, "diff --git a/{path} b/{path}");
            if a.is_none() {
                text.push_str("new file mode 100644\n");
            } else if b.is_none() {
                text.push_str("deleted file mode 100644\n");
            }
            let (Ok(old), Ok(new)) = (text_body(a), text_body(b)) else {
                let _ = writeln!(
                    text,
                    "Binary {} -> {}",
                    change.before.as_deref().unwrap_or("absent"),
                    change.after.as_deref().unwrap_or("absent")
                );
                continue;
            };
            if old.is_empty() && new.is_empty() {
                continue;
            }
            let _ = writeln!(
                text,
                "--- {}\n+++ {}",
                if a.is_some() {
                    format!("a/{path}")
                } else {
                    "/dev/null".into()
                },
                if b.is_some() {
                    format!("b/{path}")
                } else {
                    "/dev/null".into()
                }
            );
            review::render(&mut text, old, new);
        }
        text
    }
}
