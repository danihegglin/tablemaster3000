//! A small SQL lexer: just enough to split a script into statements and to
//! find the statement under the cursor, without being fooled by semicolons in
//! strings, quoted identifiers, dollar-quoted bodies or comments.

use std::ops::Range;

/// Byte ranges of the statements in `sql`, without the terminating `;` and
/// without surrounding whitespace. Empty statements are dropped.
pub fn split_statements(sql: &str) -> Vec<Range<usize>> {
    let bytes = sql.as_bytes();
    let mut out = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b';' => {
                push_trimmed(sql, start..i, &mut out);
                i += 1;
                start = i;
            }
            b'\'' | b'"' | b'`' => i = skip_quoted(bytes, i),
            b'-' if bytes.get(i + 1) == Some(&b'-') => i = skip_line(bytes, i),
            b'/' if bytes.get(i + 1) == Some(&b'*') => i = skip_block_comment(bytes, i),
            b'$' => i = skip_dollar_quoted(bytes, i),
            _ => i += 1,
        }
    }
    push_trimmed(sql, start..bytes.len(), &mut out);
    out
}

/// The statement containing byte `offset` (or the nearest one before it).
pub fn statement_at(sql: &str, offset: usize) -> Option<Range<usize>> {
    let statements = split_statements(sql);
    let mut best = None;
    for range in statements {
        if range.start <= offset {
            let hit = offset <= range.end + 1;
            best = Some(range);
            if hit {
                break;
            }
        } else if best.is_none() {
            best = Some(range);
            break;
        } else {
            break;
        }
    }
    best
}

/// The first keyword of a statement, upper-cased, skipping leading comments
/// and parentheses.
pub fn first_keyword(statement: &str) -> String {
    let bytes = statement.as_bytes();
    let mut i = 0;
    loop {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'(') {
            i += 1;
        }
        if bytes.get(i) == Some(&b'-') && bytes.get(i + 1) == Some(&b'-') {
            i = skip_line(bytes, i);
        } else if bytes.get(i) == Some(&b'/') && bytes.get(i + 1) == Some(&b'*') {
            i = skip_block_comment(bytes, i);
        } else {
            break;
        }
    }
    let start = i;
    while i < bytes.len() && (bytes[i].is_ascii_alphabetic() || bytes[i] == b'_') {
        i += 1;
    }
    statement[start..i].to_ascii_uppercase()
}

/// Whether the statement returns rows without side effects we need to worry
/// about, i.e. it is safe to wrap in a server-side cursor.
pub fn is_row_query(statement: &str) -> bool {
    matches!(first_keyword(statement).as_str(), "SELECT" | "WITH" | "VALUES" | "TABLE")
}

fn push_trimmed(sql: &str, range: Range<usize>, out: &mut Vec<Range<usize>>) {
    let slice = &sql[range.clone()];
    let trimmed_start = slice.len() - slice.trim_start().len();
    let trimmed = slice.trim();
    if trimmed.is_empty() || only_comments(trimmed) {
        return;
    }
    let start = range.start + trimmed_start;
    out.push(start..start + trimmed.len());
}

fn only_comments(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
        } else if bytes[i] == b'-' && bytes.get(i + 1) == Some(&b'-') {
            i = skip_line(bytes, i);
        } else if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i = skip_block_comment(bytes, i);
        } else {
            return false;
        }
    }
    true
}

pub(crate) fn skip_quoted(bytes: &[u8], start: usize) -> usize {
    let quote = bytes[start];
    let mut i = start + 1;
    while i < bytes.len() {
        if bytes[i] == quote {
            if bytes.get(i + 1) == Some(&quote) {
                i += 2;
                continue;
            }
            return i + 1;
        }
        if bytes[i] == b'\\' && quote == b'\'' && start > 0 && matches!(bytes[start - 1], b'E' | b'e') {
            i += 1;
        }
        i += 1;
    }
    bytes.len()
}

pub(crate) fn skip_line(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while i < bytes.len() && bytes[i] != b'\n' {
        i += 1;
    }
    i
}

pub(crate) fn skip_block_comment(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 2;
    let mut depth = 1;
    while i < bytes.len() {
        if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
            depth -= 1;
            i += 2;
            if depth == 0 {
                return i;
            }
        } else if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            depth += 1;
            i += 2;
        } else {
            i += 1;
        }
    }
    bytes.len()
}

/// Handles PostgreSQL `$$ ... $$` / `$tag$ ... $tag$`. Anything else starting
/// with `$` (like the `$1` placeholder) is skipped as a single byte.
pub(crate) fn skip_dollar_quoted(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
        i += 1;
    }
    if bytes.get(i) != Some(&b'$') || bytes.get(start + 1).is_some_and(|b| b.is_ascii_digit()) {
        return start + 1;
    }
    let tag = &bytes[start..=i];
    let mut j = i + 1;
    while j + tag.len() <= bytes.len() {
        if &bytes[j..j + tag.len()] == tag {
            return j + tag.len();
        }
        j += 1;
    }
    bytes.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(sql: &str) -> Vec<&str> {
        split_statements(sql).into_iter().map(|r| &sql[r]).collect()
    }

    #[test]
    fn splits_on_semicolons_only_outside_literals() {
        assert_eq!(split("select 1; select 2;"), vec!["select 1", "select 2"]);
        assert_eq!(split("select ';' ; select \"a;b\""), vec!["select ';'", "select \"a;b\""]);
        assert_eq!(split("select 1 -- no; split\n; select 2"), vec!["select 1 -- no; split", "select 2"]);
        assert_eq!(split("select /* ; */ 1"), vec!["select /* ; */ 1"]);
        assert_eq!(split("do $$ begin; end $$; select $1"), vec!["do $$ begin; end $$", "select $1"]);
        assert_eq!(split("do $f$ a; $$ b; $f$;"), vec!["do $f$ a; $$ b; $f$"]);
        assert_eq!(split("  ;; -- just a comment\n ;"), Vec::<&str>::new());
        assert_eq!(split("select 'it''s; fine'"), vec!["select 'it''s; fine'"]);
    }

    #[test]
    fn finds_statement_under_cursor() {
        let sql = "select 1;\n\nselect 2;\nselect 3";
        let at = |o| statement_at(sql, o).map(|r| &sql[r]);
        assert_eq!(at(0), Some("select 1"));
        assert_eq!(at(8), Some("select 1"));
        assert_eq!(at(9), Some("select 1"));
        assert_eq!(at(13), Some("select 2"));
        assert_eq!(at(sql.len()), Some("select 3"));
        assert_eq!(statement_at("", 0), None);
    }

    #[test]
    fn keywords() {
        assert_eq!(first_keyword("  -- hi\n /* x */ (select 1)"), "SELECT");
        assert!(is_row_query("with x as (select 1) select * from x"));
        assert!(!is_row_query("update t set a = 1"));
    }
}
