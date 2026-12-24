use super::*;

fn method(s: &str) -> Option<&'static str> {
    ["GET", "POST", "PUT", "PATCH", "DELETE"].into_iter().find(|m| m.eq_ignore_ascii_case(s))
}

fn request<'a>(words: &[&'a str]) -> Option<Key<'a>> {
    let ["fetch", "(", arg, tail @ ..] = words else { return None };
    let url = literal(arg).filter(|v| route(v))?;
    if tail.starts_with(&[")"]) {
        return Some(("GET", url));
    }
    let [",", "{", options @ ..] = tail else { return None };
    let (mut nested, mut verb) = (0usize, None);
    for (i, &token) in options.iter().enumerate().take(96) {
        if nested == 0 {
            if token == "}" {
                return (options.get(i + 1) == Some(&")")).then_some((verb?, url));
            }
            if i == 0 || options[i - 1] == "," {
                // A computed key or spread may override an earlier method.
                if matches!(token, "." | "[") {
                    return None;
                }
                if literal(token).unwrap_or(token) == "method" {
                    let [_, ":", value, "," | "}", ..] = &options[i..] else { return None };
                    if verb.replace(method(literal(value)?)?).is_some() {
                        return None;
                    }
                }
            }
        }
        match token {
            "{" | "[" | "(" => nested += 1,
            "}" | "]" | ")" => nested = nested.checked_sub(1)?,
            _ => {}
        }
    }
    None
}

fn ipc<'a>(mut args: &[&'a str]) -> Option<Key<'a>> {
    if args.starts_with(&["<"]) {
        let mut depth = 0;
        let end = args.iter().take(64).position(|s| {
            if *s == "<" {
                depth += 1
            }
            if *s == ">" {
                depth -= 1
            }
            depth == 0
        })?;
        args = &args[end + 1..];
    }
    let ["(", value, "," | ")", ..] = args else { return None };
    Some((IPC, literal(value).filter(|v| command(v))?))
}

// A direct call alone cannot resolve a local parameter, alias or destructured
// binding. Allow the verified import itself, but decline ambiguous files.
fn ambiguous(words: &[&str], name: &str, imported: bool) -> bool {
    words
        .iter()
        .enumerate()
        .filter(|&(i, word)| {
            let prev = i.checked_sub(1).map(|j| words[j]);
            *word == name && prev != Some(".") && (prev == Some("function") || !matches!(words.get(i + 1), Some(&"(" | &"<" | &".")))
        })
        .nth(usize::from(imported))
        .is_some()
}

// Only one bare binding may introduce the server. In particular, a parameter
// named "app" could refer to an unrelated router in a nested function.
fn unique_server(words: &[&str], name: &str) -> bool {
    words
        .iter()
        .enumerate()
        .filter(|&(i, word)| {
            *word == name
                && words.get(i + 1) != Some(&".")
                && !words[..i].ends_with(&["."])
                && !words[..i].ends_with(&["export", "default"])
                && !words[..i].ends_with(&["module", ".", "exports", "="])
        })
        .nth(1)
        .is_none()
}

pub(super) fn inspect<'a>(path: &'a str, py: bool, code: &lex::Code<'a>, index: &mut Index<'a>) {
    let w = &code.words;
    // A shadowed fetch can carry a base URL or use different method semantics.
    let local_fetch = !py && ambiguous(w, "fetch", false);
    if !py && w.windows(3).any(|row| matches!(row,["it"|"test"|"describe","(",name] if literal(name).is_some())) {
        return;
    }
    let (mut invoke, mut app, mut framework) = (None, None, None);
    for (i, word) in w.iter().enumerate() {
        let tail = &w[i..];
        let site = (path, code.lines[i]);
        if py {
            match tail {
                ["from", "fastapi", "import", "FastAPI", rest @ ..] if !rest.starts_with(&["as"]) && !ambiguous(w, "FastAPI", true) => {
                    framework = Some("FastAPI")
                }
                [id, "=", "FastAPI", "(", ")", ..] if framework.is_some() && !w[..i].ends_with(&["."]) => {
                    app = unique_server(w, id).then_some(*id);
                }
                ["@", id, ".", verb, "(", arg, options @ ..]
                    if app == Some(*id)
                        && matches!(options.first(), Some(&")" | &","))
                        && options.windows(2).take(48).any(|row| matches!(row, [")", "def" | "async"])) =>
                {
                    if let (Some(m), Some(url)) = (method(verb), literal(arg).filter(|v| route(v))) {
                        index.receive((m, url), site);
                    }
                }
                _ => {}
            }
            continue;
        }
        match tail {
            ["import", "{", names @ ..] => {
                if let Some(end) = names.iter().take(48).position(|s| *s == "}")
                    && let ["}", "from", source, ..] = &names[end..]
                    && matches!(literal(source), Some("@tauri-apps/api/core" | "@tauri-apps/api/tauri"))
                {
                    for name in names[..end].split(|s| *s == ",") {
                        match name {
                            ["invoke"] => invoke = Some("invoke"),
                            ["invoke", "as", local] => invoke = Some(*local),
                            _ => {}
                        }
                    }
                    invoke = invoke.filter(|name| !ambiguous(w, name, true));
                }
            }
            ["import", id, "from", src, ..] | ["const", id, "=", "require", "(", src, ")", ..]
                if literal(src) == Some("express") && !ambiguous(w, id, true) =>
            {
                framework = Some(*id)
            }
            ["const", id, "=", factory, "(", ")", ..] if framework == Some(*factory) => app = unique_server(w, id).then_some(*id),
            [id, ".", verb, "(", arg, ",", handler, ..]
                if app == Some(*id)
                    && (i == 0 || w[i - 1] != ".")
                    && (*handler == "("
                        || (handler.starts_with(char::is_alphabetic) && !matches!(*handler, "null" | "undefined" | "false" | "true"))) =>
            {
                if let (Some(m), Some(url)) = (method(verb), literal(arg).filter(|v| route(v))) {
                    index.receive((m, url), site);
                }
            }
            _ => {}
        }
        if i > 0
            && (matches!(w[i - 1], "." | "/" | "function" | "new")
                || code.lines[i - 1] == site.1
                    && w[i - 1].starts_with(char::is_alphabetic)
                    && !matches!(w[i - 1], "return" | "await" | "void" | "yield"))
        {
            continue;
        }
        let key = if invoke == Some(*word) {
            ipc(&tail[1..])
        } else if !local_fetch {
            request(tail)
        } else {
            None
        };
        if let Some(key) = key {
            index.sends.entry(key).or_insert(site);
        }
    }
}
