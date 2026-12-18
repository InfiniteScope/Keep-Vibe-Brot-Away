//! Suppress a narrow class of formatting-only Rust snapshots. Compare balanced
//! changed fragments locally, never persist/log the patch or invoke a formatter.
use proc_macro2::{Delimiter, Group, TokenStream, TokenTree};
const LIMIT: usize = 64 * 1024;

pub(super) async fn check(root: &str, base: &str) -> bool {
    let args = ["diff", "--no-ext-diff", "--no-textconv", "--no-renames", "--no-color", "--unified=0", base, "--"];
    super::git::bounded(root, &args, &[], LIMIT, 1).await.is_some_and(|data| std::str::from_utf8(&data).is_ok_and(only_layout))
}

pub(crate) fn only_layout(patch: &str) -> bool {
    return_if!(patch.len() > LIMIT, false);
    let (mut old, mut new) = (String::new(), String::new());
    let mut hunk = false;
    for line in patch.lines() {
        if line.starts_with("@@ ") || line.starts_with("diff --git ") {
            return_if!(hunk && !same(&old, &new), false);
            old.clear();
            new.clear();
            hunk = line.starts_with("@@ ");
        } else if !hunk {
            let path = (line.starts_with("--- ") || line.starts_with("+++ ")) && line.ends_with(".rs");
            return_if!(!line.starts_with("index ") && !path, false);
        } else {
            let side = match line.as_bytes().first() {
                Some(b'-') => &mut old,
                Some(b'+') => &mut new,
                _ => return false,
            };
            side.push_str(&line[1..]);
            side.push('\n');
        }
    }
    hunk && same(&old, &new)
}

fn same(old: &str, new: &str) -> bool {
    // Keep comments, opaque macros, partial syntax, deep nesting and deletions
    // visible rather than guessing at their intent.
    let parse = |text: &str| {
        return_if!(text.trim().is_empty() || text.contains("//") || text.contains("/*"), None);
        return_if!(text.matches(['{', '[', '(']).count() > 128, None);
        Some(normalize(text.parse().ok()?, Delimiter::None).to_string())
    };
    matches!((parse(old),parse(new)), (Some(a),Some(b)) if a==b)
}

// Whitespace between Rust tokens is immaterial here. Recognize a final
// collection comma and rustfmt's single-expression closure layout. Preserve
// literals, tuple commas, macro arguments, statements and all other tokens.
fn normalize(stream: TokenStream, parent: Delimiter) -> TokenStream {
    let mut tokens: Vec<_> = stream.into_iter().collect();
    let punct = |t: &TokenTree, c| matches!(t,TokenTree::Punct(p) if p.as_char()==c);
    let paren = parent == Delimiter::Parenthesis;
    let comma = |t: &TokenTree| punct(t, ',');
    let trailing = matches!(parent, Delimiter::Brace | Delimiter::Bracket) || paren && tokens.iter().filter(|t| comma(t)).count() > 1;
    when!(trailing && tokens.last().is_some_and(comma) => tokens.pop());
    let closure = paren && tokens.len() == 4 && punct(&tokens[0], '|') && punct(&tokens[2], '|');
    tokens
        .iter()
        .enumerate()
        .flat_map(|(i, t)| {
            let TokenTree::Group(g) = t else { return TokenStream::from(t.clone()) };
            return_if!(i > 0 && punct(&tokens[i - 1], '!'), TokenStream::from(t.clone()));
            let d = g.delimiter();
            let inner = normalize(g.stream(), d);
            let wrap = closure && i == 3 && d == Delimiter::Brace && !inner.clone().into_iter().any(|token| punct(&token, ';'));
            if wrap { inner } else { TokenTree::Group(Group::new(d, inner)).into() }
        })
        .collect()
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
        assert!(!only_layout("@@ -1 +1 @@\n-f(0);\n+f( 0 );\n@@ -3 +3 @@\n-x();\n+y();\n"));
    }
}
