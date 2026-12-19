//! Parse each side once. Only words, literals, punctuation and delimiter
//! groups survive. All borrowed slices expire with this file's arena.
use bumpalo::Bump;
use proc_macro2::{Delimiter, TokenStream, TokenTree};

records! {copy pub(super) enum Token<'a> { Id(&'a str), Lit(&'a str), P(char), Par(Tokens<'a>), Block(Tokens<'a>), Bracket(Tokens<'a>) } }
pub(super) type Tokens<'a> = &'a [Token<'a>];

fn collect(arena: &Bump, stream: TokenStream, depth: u8) -> Option<Tokens<'_>> {
    use Token::*;
    let mut tokens = Vec::new();
    for token in stream {
        tokens.push(match token {
            TokenTree::Ident(id) => Id(arena.alloc_str(&id.to_string())),
            TokenTree::Literal(lit) => Lit(arena.alloc_str(&lit.to_string())),
            TokenTree::Punct(p) => P(p.as_char()),
            TokenTree::Group(g) => {
                let args = collect(arena, g.stream(), depth.checked_sub(1)?)?;
                match g.delimiter() {
                    Delimiter::Parenthesis => Par(args),
                    Delimiter::Brace => Block(args),
                    Delimiter::Bracket => Bracket(args),
                    Delimiter::None => return None,
                }
            }
        });
    }
    Some(arena.alloc_slice_copy(&tokens))
}

pub(super) fn inspect(f: &super::files::Pair, out: &mut Vec<super::Item>) {
    let arena = Bump::new();
    let parse = |s: &str| collect(&arena, s.parse().ok()?, 64);
    return_if!(!f.new.contains("_SECS") && !f.new.contains("test") && !f.new.contains("send_private_msg") && !f.new.contains("OneBot"));
    let (Some(old), Some(new)) = (parse(&f.old), parse(&f.new)) else { return };
    super::behavior::timing(f, out, old, new);
    super::rust_tests::summarize(f, out, old, new);
    super::protocol::inspect(f, out, old, new);
}
