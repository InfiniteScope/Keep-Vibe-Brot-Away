//! Local, bounded evidence only. The two slices must refer to the same
//! immutable byte array and the very same non-boundary character offset.
use super::super::tokens::{Token, Token::*};
use super::{Case, Tokens, call_args};
use std::collections::BTreeMap;

type Cut = (usize, usize);
records! {copy
    #[derive(Default)] struct Input { multiline: bool, prefix: Option<Cut>, suffix: Option<Cut> }
    enum Origin<'a> { Text(&'a str), Index(usize), Bytes(usize, &'a str), Fixture(Input), Result(Case) }
}
use Origin::*;

records! { runtime pub(super) struct Locals<'a>(BTreeMap<&'a str, Origin<'a>>); }

queries! { multiline(text: &str) -> bool = text.lines().filter(|l| !l.trim().is_empty()).nth(1).is_some(); }

impl<'a> Locals<'a> {
    fn value(&self, t: &Token<'a>) -> Option<Origin<'a>> {
        match t {
            Id(name) => self.0.get(name).copied(),
            Lit(s) if s.contains('"') => {
                let (prefix, rest) = s.split_once('"')?;
                let text = rest.rsplit_once('"')?.0;
                (prefix.is_empty() && !text.contains('\\') || prefix.starts_with('r')).then_some(Text(text))
            }
            Lit(s) => s.parse().ok().map(Index),
            _ => None,
        }
    }

    queries! {
        pub(super) result(&self, name: &str) -> Option<Case> = match self.0.get(name)? { Result(case) => Some(*case), _ => None };
        text(&self, t: &Token<'a>) -> Option<&'a str> = match self.value(t)? { Text(v) => Some(v), _ => None };
        index(&self, t: &Token<'a>) -> Option<usize> = match self.value(t)? { Index(n) => Some(n), _ => None };
    }

    fn collect(&self, expr: Tokens<'a>, input: &mut Input, depth: u8) {
        return_if!(depth > 8);
        for (i, t) in expr.iter().enumerate() {
            match self.value(t) {
                Some(Fixture(v)) => {
                    input.multiline |= v.multiline;
                    input.prefix = input.prefix.or(v.prefix);
                    input.suffix = input.suffix.or(v.suffix);
                }
                Some(Text(v)) => input.multiline |= multiline(v),
                Some(Bytes(id, text)) => {
                    let (slot, cut) = match expr.get(i + 1) {
                        Some(Bracket([P('.'), P('.'), n])) => (&mut input.prefix, n),
                        Some(Bracket([n, P('.'), P('.')])) => (&mut input.suffix, n),
                        _ => continue,
                    };
                    let Some(n) = self.index(cut) else { continue };
                    when!(n < text.len() && !text.is_char_boundary(n) => *slot = Some((id, n)));
                }
                _ => match t {
                    Lit(s) => input.multiline |= serde_json::from_str::<String>(s).is_ok_and(|s| multiline(&s)),
                    Par(args) | Bracket(args) => self.collect(args, input, depth + 1),
                    _ => {}
                },
            }
        }
    }

    fn origin(&self, expr: Tokens<'a>, id: usize) -> Option<Origin<'a>> {
        match expr {
            [t] if self.value(t).is_some() => return self.value(t),
            [start, P('+'), delta] => return self.index(start)?.checked_add(self.index(delta)?).map(Index),
            [source, P('.'), Id("as_bytes"), Par([])] => return Some(Bytes(id, self.text(source)?)),
            [source, P('.'), Id("find"), Par([Lit(c)]), P('.'), Id("unwrap" | "expect"), Par(_)] => {
                return self.text(source)?.find(c.strip_prefix('\'')?.strip_suffix('\'')?.parse::<char>().ok()?).map(Index);
            }
            _ => {}
        }
        let decoder = call_args(expr, |name| name.split('_').any(|s| matches!(s, "lines" | "stream" | "sse" | "chunks")));
        let mut input = Input::default();
        self.collect(decoder.unwrap_or(expr), &mut input, 0);
        if decoder.is_some() {
            return_if!(input.prefix.is_some() && input.prefix == input.suffix, Some(Result(Case::Utf8)));
            return input.multiline.then_some(Result(Case::Lines));
        }
        let joined = |f: &str| matches!(f, "collect" | "join" | "concat");
        if let Some(Id(from)) = expr.first().filter(|_| call_args(expr, joined).is_some()) {
            return_if!(let Some(case) = self.result(from), Some(Result(case)));
        }
        (input.multiline || input.prefix.is_some() || input.suffix.is_some()).then_some(Fixture(input))
    }

    pub(super) fn bind(&mut self, stmt: Tokens<'a>, id: usize) {
        let (name, tail) = match stmt {
            [Id("mut"), Id(var), ..] => (var, &[][..]),
            [Id(var), tail @ ..] => (var, tail),
            _ => return,
        };
        let value = tail.iter().position(|t| matches!(t, P('='))).and_then(|i| self.origin(&tail[i + 1..], id));
        self.0.remove(name);
        self.0.extend(value.map(|v| (*name, v)));
    }
}
