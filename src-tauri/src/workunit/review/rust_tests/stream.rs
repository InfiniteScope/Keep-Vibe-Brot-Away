//! Limited provenance for direct assignments in Rust streaming tests.
use super::{calls, parens, punct, Case, Delimiter, T};
use std::collections::BTreeMap;
use std::rc::Rc;

// Keep only the shape of a fixture. In particular a byte slice elsewhere in a
// test is not evidence that both pieces reached the decoder. Each byte binding
// gets a local ordinal to distinguish two sources, even after a shadowing let.
#[derive(Default)]
struct Input {
    multiline: bool,
    prefix: Option<(usize, usize)>,
    suffix: Option<(usize, usize)>,
}

enum Origin {
    Text(Rc<str>),
    Index(usize),
    Bytes(usize, Rc<str>),
    Fixture(Input),
    Result(Case),
}

#[derive(Default)]
pub(super) struct Locals(BTreeMap<String, Origin>);

impl Locals {
    // Only offsets into an exact, local string can establish a split inside
    // a UTF-8 character. Do not guess at escaped or computed string contents.
    fn text(&self, token: &T) -> Option<Rc<str>> {
        match token {
            T::Ident(name) => match self.0.get(&name.to_string())? {
                Origin::Text(value) => Some(value.clone()),
                _ => None,
            },
            T::Literal(lit) => {
                let value = lit.to_string();
                let (prefix, rest) = value.split_once('"')?;
                let text = rest.rsplit_once('"')?.0;
                if prefix.is_empty() && !text.contains('\\') || prefix.starts_with('r') {
                    Some(Rc::from(text))
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn index(&self, token: &T) -> Option<usize> {
        match token {
            T::Literal(lit) => lit.to_string().parse().ok(),
            T::Ident(name) => match self.0.get(&name.to_string())? {
                Origin::Index(n) => Some(*n),
                _ => None,
            },
            _ => None,
        }
    }

    pub(super) fn result(&self, name: &str) -> Option<Case> {
        match self.0.get(name)? {
            Origin::Result(case) => Some(*case),
            _ => None,
        }
    }

    fn collect(&self, expr: &[T], input: &mut Input, depth: u8) {
        if depth > 8 {
            return;
        }
        for (i, token) in expr.iter().enumerate() {
            match token {
                T::Literal(lit) => {
                    let s = lit.to_string();
                    // Count a real second line, not a final newline or a quoted backslash.
                    let s = if s.starts_with('"') {
                        s.trim_matches('"').replace("\\\\", "").replace("\\n", "\n")
                    } else {
                        s
                    };
                    input.multiline |= s.lines().filter(|l| !l.trim().is_empty()).nth(1).is_some();
                }
                T::Ident(name) => {
                    let key = name.to_string();
                    let origin = self.0.get(&key);
                    match origin {
                        Some(Origin::Fixture(v)) => {
                            input.multiline |= v.multiline;
                            input.prefix = input.prefix.or(v.prefix);
                            input.suffix = input.suffix.or(v.suffix);
                        }
                        Some(Origin::Text(v)) => {
                            input.multiline |=
                                v.lines().filter(|l| !l.trim().is_empty()).nth(1).is_some();
                        }
                        _ => {}
                    }
                    let (Some(Origin::Bytes(id, text)), Some(T::Group(range))) =
                        (origin, expr.get(i + 1))
                    else {
                        continue;
                    };
                    if range.delimiter() != Delimiter::Bracket {
                        continue;
                    }
                    let range = range.stream().into_iter().collect::<Vec<_>>();
                    let (slot, cut) = match range.as_slice() {
                        [a, b, n] if punct(a, '.') && punct(b, '.') => (&mut input.prefix, n),
                        [n, a, b] if punct(a, '.') && punct(b, '.') => (&mut input.suffix, n),
                        _ => continue,
                    };
                    if let Some(index) = self.index(cut) {
                        if index < text.len() && !text.is_char_boundary(index) {
                            *slot = Some((*id, index));
                        }
                    }
                }
                T::Group(g) if g.delimiter() != Delimiter::Brace => {
                    self.collect(
                        &g.stream().into_iter().collect::<Vec<_>>(),
                        input,
                        depth + 1,
                    );
                }
                _ => {}
            }
        }
    }

    fn origin(&self, expr: &[T], id: usize) -> Option<Origin> {
        match expr {
            [token] => {
                if let Some(text) = self.text(token) {
                    return Some(Origin::Text(text));
                }
                if let Some(index) = self.index(token) {
                    return Some(Origin::Index(index));
                }
            }
            [start, add, delta] if punct(add, '+') => {
                return self
                    .index(start)?
                    .checked_add(self.index(delta)?)
                    .map(Origin::Index);
            }
            [source, dot, T::Ident(method), T::Group(args)]
                if punct(dot, '.')
                    && method == "as_bytes"
                    && parens(args)
                    && args.stream().is_empty() =>
            {
                return Some(Origin::Bytes(id, self.text(source)?));
            }
            [source, dot, T::Ident(find), T::Group(args), sep, T::Ident(unwrap), T::Group(_)]
                if punct(dot, '.')
                    && find == "find"
                    && parens(args)
                    && punct(sep, '.')
                    && (unwrap == "unwrap" || unwrap == "expect") =>
            {
                let arg = args.stream().to_string();
                let ch = arg
                    .strip_prefix('\'')?
                    .strip_suffix('\'')?
                    .parse::<char>()
                    .ok()?;
                return self.text(source)?.find(ch).map(Origin::Index);
            }
            _ => {}
        }
        // Inspect the decoder's own argument, not a subsequent error message,
        // an assertion's diagnostic or an unrelated fallback value.
        let decoder = expr.windows(2).find_map(|w| match w {
            [T::Ident(name), T::Group(args)]
                if parens(args)
                    && name
                        .to_string()
                        .split('_')
                        .any(|part| matches!(part, "lines" | "stream" | "sse" | "chunks")) =>
            {
                Some(args)
            }
            _ => None,
        });
        let mut input = Input::default();
        if let Some(args) = decoder {
            self.collect(
                &args.stream().into_iter().collect::<Vec<_>>(),
                &mut input,
                0,
            );
            if input.prefix.is_some() && input.prefix == input.suffix {
                return Some(Origin::Result(Case::Utf8));
            }
            return input.multiline.then_some(Origin::Result(Case::Lines));
        }
        if let Some(T::Ident(from)) = expr.first() {
            if calls(expr, |f| matches!(f, "collect" | "join" | "concat")) {
                if let Some(result) = self.result(&from.to_string()) {
                    return Some(Origin::Result(result));
                }
            }
        }
        self.collect(expr, &mut input, 0);
        (input.multiline || input.prefix.is_some() || input.suffix.is_some())
            .then_some(Origin::Fixture(input))
    }

    pub(super) fn bind(&mut self, stmt: &[T], id: usize) {
        let (var, tail) = match stmt {
            // A mutable variable can be overwritten; don't carry the previous
            // immutable binding across a declaration with the same name.
            [T::Ident(m), T::Ident(var), ..] if m == "mut" => (var, &[][..]),
            [T::Ident(var), tail @ ..] => (var, tail),
            _ => return,
        };
        let key = var.to_string();
        let value = tail
            .iter()
            .position(|t| punct(t, '='))
            .and_then(|pos| self.origin(&tail[pos + 1..], id));
        if let Some(value) = value {
            self.0.insert(key, value);
        } else {
            self.0.remove(&key);
        }
    }
}
