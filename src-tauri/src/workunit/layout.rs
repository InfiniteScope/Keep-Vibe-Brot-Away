//! Suppress a narrow class of formatting-only Rust snapshots. Compare balanced
//! changed fragments locally, never persist/log the patch or invoke a formatter.
use proc_macro2::{Delimiter, Group, TokenStream, TokenTree};
use std::process::Stdio;
use tokio::io::AsyncReadExt;

const LIMIT: usize = 64 * 1024;

pub(super) async fn check(root: &str, base: &str) -> bool {
    let read = async {
        let mut child = super::git::git_command(
            root,
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "--no-color",
                "--unified=0",
                base,
                "--",
            ],
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
        let mut patch = String::new();
        child
            .stdout
            .take()?
            .take((LIMIT + 1) as u64)
            .read_to_string(&mut patch)
            .await
            .ok()?;
        if patch.len() > LIMIT || !child.wait().await.ok()?.success() {
            return None;
        }
        Some(patch)
    };
    tokio::time::timeout(std::time::Duration::from_secs(1), read)
        .await
        .is_ok_and(|text| text.is_some_and(|patch| only_layout(&patch)))
}

pub(crate) fn only_layout(patch: &str) -> bool {
    if patch.len() > LIMIT {
        return false;
    }
    let (mut old, mut new) = (String::new(), String::new());
    let mut hunk = false;
    for line in patch.lines() {
        if line.starts_with("@@ ") || line.starts_with("diff --git ") {
            if hunk && !same(&old, &new) {
                return false;
            }
            old.clear();
            new.clear();
            hunk = line.starts_with("@@ ");
        } else if !hunk {
            if !(line.starts_with("index ")
                || ((line.starts_with("--- ") || line.starts_with("+++ "))
                    && line.ends_with(".rs")))
            {
                return false;
            }
        } else if let Some(s) = line.strip_prefix('-') {
            old.push_str(s);
            old.push('\n');
        } else if let Some(s) = line.strip_prefix('+') {
            new.push_str(s);
            new.push('\n');
        } else {
            return false;
        }
    }
    hunk && same(&old, &new)
}

fn same(old: &str, new: &str) -> bool {
    // Keep comments, opaque macros, partial syntax, deep nesting and deletions
    // visible rather than guessing at their intent.
    let parse = |text: &str| {
        if text.trim().is_empty()
            || text.contains("//")
            || text.contains("/*")
            || text.matches(['{', '[', '(']).count() > 128
        {
            return None;
        }
        let tokens = text.parse::<TokenStream>().ok()?;
        Some(normalize(tokens, Delimiter::None).to_string())
    };
    matches!((parse(old),parse(new)), (Some(a),Some(b)) if a==b)
}

// Whitespace between Rust tokens is immaterial here. Recognize a final
// collection comma and rustfmt's single-expression closure layout. Preserve
// literals, tuple commas, macro arguments, statements and all other tokens.
fn normalize(stream: TokenStream, parent: Delimiter) -> TokenStream {
    let mut tokens: Vec<_> = stream.into_iter().collect();
    let punct = |t: &TokenTree, c| matches!(t,TokenTree::Punct(p) if p.as_char()==c);
    if tokens.last().is_some_and(|t| punct(t, ','))
        && (matches!(parent, Delimiter::Brace | Delimiter::Bracket)
            || (parent == Delimiter::Parenthesis
                && tokens.iter().filter(|t| punct(t, ',')).count() > 1))
    {
        tokens.pop();
    }
    let mut out = TokenStream::new();
    for (n, t) in tokens.iter().enumerate() {
        if let TokenTree::Group(g) = t {
            if n > 0 && punct(&tokens[n - 1], '!') {
                out.extend([t.clone()]);
                continue;
            }
            let inner = normalize(g.stream(), g.delimiter());
            if parent == Delimiter::Parenthesis
                && g.delimiter() == Delimiter::Brace
                && n == 3
                && tokens.len() == 4
                && punct(&tokens[0], '|')
                && punct(&tokens[2], '|')
                && !inner.clone().into_iter().any(|token| punct(&token, ';'))
            {
                out.extend(inner);
            } else {
                out.extend([TokenTree::Group(Group::new(g.delimiter(), inner))]);
            }
        } else {
            out.extend([t.clone()]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suppress_only_recognized_layout() {
        assert!(same("f(a,\n b,\n);", "f(a, b);"));
        assert!(same(".map(|x| { x + 1 })", ".map(|x| x + 1)"));
        assert!(!same("f(a,b);", "f(b,a);"));
        assert!(!same("let x=(a,);", "let x=(a);"));
        assert!(!same("log!(x,);", "log!(x);"));
        assert!(!same("let x=\"a b\";", "let x=\"ab\";"));
        assert!(!same("fn f() {", "fn f(){"));
        assert!(!only_layout(
            "@@ -1 +1 @@\n-f(0);\n+f( 0 );\n@@ -3 +3 @@\n-x();\n+y();\n"
        ));
    }
}
