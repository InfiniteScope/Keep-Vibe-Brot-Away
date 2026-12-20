//! Keep literal tokens intact. Contents of comments, strings and component
//! templates must never supply an import, registration or executable call.
#[derive(Default)]
pub(super) struct Code<'a> {
    pub words: Vec<&'a str>,
    pub lines: Vec<usize>,
}

fn quoted(text: &str, delimiter: &str, escapes: bool) -> Option<usize> {
    let mut i = 0;
    while i < text.len() {
        let rest = &text[i..];
        if rest.starts_with(delimiter) {
            return Some(i + delimiter.len());
        }
        if escapes && rest.starts_with('\\') {
            i += 1;
        }
        i += text[i..].chars().next()?.len_utf8();
    }
    None
}

fn block(text: &str) -> Option<usize> {
    let (mut i, mut depth) = (2, 1);
    while depth > 0 {
        match text.as_bytes().get(i..i + 2)? {
            b"/*" => {
                depth += 1;
                i += 2;
            }
            b"*/" => {
                depth -= 1;
                i += 2;
            }
            _ => i += 1,
        }
    }
    Some(i)
}

fn token(s: &str, py: bool, rs: bool) -> Option<(usize, bool)> {
    let c = s.chars().next()?;
    if c.is_whitespace() {
        return Some((s.len() - s.trim_start().len(), false));
    }
    if if py { c == '#' } else { s.starts_with("//") } {
        return Some((s.find('\n').unwrap_or(s.len()), false));
    }
    if !py && s.starts_with("/*") {
        return Some((block(s)?, false));
    }
    if rs && c == 'r' {
        let n = s[1..].bytes().take_while(|b| *b == b'#').count();
        if s[1 + n..].starts_with('"') {
            let end = format!("\"{}", &s[1..1 + n]);
            return Some((n + 2 + quoted(&s[n + 2..], &end, false)?, true));
        }
    }
    if rs && c == '\'' && !s[1..].starts_with('\\') && s.chars().nth(2) != Some('\'') {
        return Some((1, true)); // lifetime
    }
    if matches!(c, '\'' | '"' | '`') {
        let n = if py && (s.starts_with("\"\"\"") || s.starts_with("'''")) { 3 } else { 1 };
        return Some((n + quoted(&s[n..], &s[..n], true)?, true));
    }
    let word = |x: char| x.is_alphanumeric() || matches!(x, '_' | '$');
    Some((if word(c) { s.len() - s.trim_start_matches(word).len() } else { c.len_utf8() }, true))
}

pub(super) fn scan<'a>(src: &'a str, ext: &str) -> Option<Code<'a>> {
    let mut line = 1;
    let mut text = src;
    if matches!(ext, "vue" | "svelte") {
        let (top, script) = src.split_once("<script")?;
        if !script.starts_with('>') && !script.starts_with(char::is_whitespace)
            || top.rsplit_once("<!--").is_some_and(|(_, r)| !r.contains("-->"))
        {
            return None;
        }
        let (_, body) = script.split_once('>')?;
        line += src[..src.len() - body.len()].matches('\n').count();
        text = body.split_once("</script>")?.0;
    }
    let mut tokens = Code::default();
    while !text.is_empty() {
        let (n, keep) = token(text, ext == "py", ext == "rs")?;
        let (part, rest) = text.split_at(n);
        if keep {
            if tokens.words.len() >= 32_768 {
                return None;
            }
            tokens.words.push(part);
            tokens.lines.push(line);
        }
        line += part.matches('\n').count();
        text = rest;
    }
    Some(tokens)
}
