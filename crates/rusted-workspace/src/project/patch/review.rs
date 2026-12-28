//! Human-readable review patches. The strict parser is independent of this
//! presentation algorithm. Bound line indexing, including for all-newline inputs.
use super::NO_NL;
use std::{collections::HashMap, fmt::Write, ops::Range};

const CONTEXT: usize = 3;
const INDEX_LIMIT: usize = 32_768;

fn line(text: &mut String, sign: char, content: &str) {
    text.push(sign);
    text.push_str(content);
    if !content.ends_with('\n') {
        let _ = writeln!(text, "\n{NO_NL}");
    }
}

fn header(text: &mut String, a: &Range<usize>, b: &Range<usize>) {
    let _ = writeln!(
        text,
        "@@ -{},{} +{},{} @@",
        a.start + usize::from(!a.is_empty()),
        a.len(),
        b.start + usize::from(!b.is_empty()),
        b.len(),
    );
}

// A longest increasing subsequence of lines that are unique in both files
// gives stable anchors even when several blocks have moved. No cross-product
// of matching lines is constructed. The maps are never iterated in hash order.
fn anchors(a: &[&str], b: &[&str]) -> Vec<(usize, usize)> {
    fn unique<'s>(lines: &[&'s str]) -> HashMap<&'s str, Option<usize>> {
        let mut seen = HashMap::with_capacity(lines.len());
        for (i, &s) in lines.iter().enumerate() {
            seen.entry(s).and_modify(|ix| *ix = None).or_insert(Some(i));
        }
        seen
    }
    let left = unique(a);
    let right = unique(b);
    let mut links: Vec<(usize, usize, Option<usize>)> = Vec::new();
    let mut tails: Vec<usize> = Vec::new();
    for (i, &s) in a.iter().enumerate() {
        let (Some(Some(_)), Some(&Some(j))) = (left.get(s), right.get(s)) else {
            continue;
        };
        let p = tails.partition_point(|&t| links[t].1 < j);
        let prev = p.checked_sub(1).map(|k| tails[k]);
        let index = links.len();
        links.push((i, j, prev));
        if p == tails.len() {
            tails.push(index);
        } else {
            tails[p] = index;
        }
    }
    let mut result = Vec::with_capacity(tails.len() + 1);
    let mut cursor = tails.last().copied();
    while let Some(k) = cursor {
        let (i, j, prev) = links[k];
        result.push((i, j));
        cursor = prev;
    }
    result.reverse();
    result.push((a.len(), b.len()));
    result
}

struct Edit {
    before: Range<usize>,
    after: Range<usize>,
}

fn edits(a: &[&str], b: &[&str]) -> Vec<Edit> {
    let mut changes = Vec::new();
    let (mut x, mut y) = (0, 0);
    for (end_a, end_b) in anchors(a, b) {
        let (mut i, mut j) = (end_a, end_b);
        while i > x && j > y && a[i - 1] == b[j - 1] {
            i -= 1;
            j -= 1;
        }
        while x < i || y < j {
            while x < i && y < j && a[x] == b[y] {
                x += 1;
                y += 1;
            }
            if x == i && y == j {
                break;
            }
            let start = (x, y);
            if i - x == j - y {
                // Also preserve equal runs inside a gap of repeated lines.
                while x < i && a[x] != b[y] {
                    x += 1;
                    y += 1;
                }
            } else {
                (x, y) = (i, j);
            }
            changes.push(Edit {
                before: start.0..x,
                after: start.1..y,
            });
        }
        (x, y) = (end_a + 1, end_b + 1);
    }
    changes
}

fn hunk(text: &mut String, a: &[&str], b: &[&str], changes: &[Edit]) {
    let (Some(first), Some(last)) = (changes.first(), changes.last()) else {
        return;
    };
    let context = first.before.start.min(CONTEXT);
    let before = first.before.start - context..(last.before.end + CONTEXT).min(a.len());
    let after = first.after.start - context..(last.after.end + CONTEXT).min(b.len());
    header(text, &before, &after);
    let mut i = before.start;
    for edit in changes {
        for s in &a[i..edit.before.start] {
            line(text, ' ', s);
        }
        for s in &a[edit.before.clone()] {
            line(text, '-', s);
        }
        for s in &b[edit.after.clone()] {
            line(text, '+', s);
        }
        i = edit.before.end;
    }
    for s in &a[i..before.end] {
        line(text, ' ', s);
    }
}

pub(super) fn render(text: &mut String, old: &str, new: &str) {
    let read = |s: &str| s.split_inclusive('\n').take(INDEX_LIMIT + 1).count();
    if read(old) > INDEX_LIMIT || read(new) > INDEX_LIMIT {
        contiguous(text, old, new);
        return;
    }
    let a: Vec<_> = old.split_inclusive('\n').collect();
    let b: Vec<_> = new.split_inclusive('\n').collect();
    let changes = edits(&a, &b);
    // Headers must not exhaust the vault's per-object budget when almost
    // every line is short and sparse edits would create thousands of hunks.
    let separate = changes
        .windows(2)
        .filter(|pair| pair[1].before.start - pair[0].before.end > 2 * CONTEXT)
        .count();
    if separate > (old.len() + new.len()) / 64 + 1 {
        contiguous(text, old, new);
        return;
    }
    let mut start = 0;
    for (j, pair) in changes.windows(2).enumerate() {
        if pair[1].before.start - pair[0].before.end > 2 * CONTEXT {
            hunk(text, &a, &b, &changes[start..=j]);
            start = j + 1;
        }
    }
    hunk(text, &a, &b, &changes[start..]);
}

// Very high line counts use constant additional memory, retaining context
// at the beginning and end of one contiguous replacement.
fn contiguous(text: &mut String, old: &str, new: &str) {
    let lines = |s: &str| s.split_inclusive('\n').count();
    let (m, n) = (lines(old), lines(new));
    let prefix = old
        .split_inclusive('\n')
        .zip(new.split_inclusive('\n'))
        .take_while(|(x, y)| x == y)
        .count();
    let suffix = if old.ends_with('\n') == new.ends_with('\n') {
        old.rsplit_terminator('\n')
            .zip(new.rsplit_terminator('\n'))
            .take(m.min(n) - prefix)
            .take_while(|(x, y)| x == y)
            .count()
    } else {
        0
    };
    let start = prefix.saturating_sub(CONTEXT);
    let skip = suffix.saturating_sub(CONTEXT);
    header(text, &(start..m - skip), &(start..n - skip));
    let mut left = old.split_inclusive('\n').skip(start);
    for s in left.by_ref().take(prefix - start) {
        line(text, ' ', s);
    }
    for s in left.by_ref().take(m - prefix - suffix) {
        line(text, '-', s);
    }
    for s in new
        .split_inclusive('\n')
        .skip(prefix)
        .take(n - prefix - suffix)
    {
        line(text, '+', s);
    }
    for s in left.take(suffix - skip) {
        line(text, ' ', s);
    }
}
