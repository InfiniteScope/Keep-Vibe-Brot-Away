use super::*;

// Read only top-level functions. Discard nested modules, cfg/test-only items,
// macro examples and string contents. Stop on an unbalanced delimiter.
fn end(words: &[&str], open: &str, close: &str) -> Option<usize> {
    let mut depth = 0;
    for (i, t) in words.iter().enumerate() {
        if *t == open {
            depth += 1;
        }
        if *t == close {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

const HANDLERS: &[&str] = &["tauri", ":", ":", "generate_handler", "!", "["];

fn registered<'a>(path: &'a str, lines: &[usize], body: &[&'a str], wrappers: &BTreeSet<&str>, index: &mut Index<'a>) {
    for (i, _) in body.iter().enumerate() {
        let Some(args) = body[i..].strip_prefix(&[".", "invoke_handler", "("]) else { continue };
        let (list, left, right) = if args.starts_with(HANDLERS) {
            (&args[5..], "[", "]")
        } else if let [mac, "!", "{", ..] = args
            && wrappers.contains(mac)
        {
            (&args[2..], "{", "}")
        } else {
            continue;
        };
        let Some(stop) = end(list, left, right) else { continue };
        for (at, pair) in list[..=stop].windows(2).enumerate() {
            if matches!(pair[1], "," | "]" | "}") && command(pair[0]) {
                let parent = match &list[..at] {
                    [.., module, ":", ":"] if !matches!(*module, "crate" | "self" | "super") => Some(*module),
                    _ => None,
                };
                let offset = body.len() - list.len() + at;
                index.registered.entry(pair[0]).and_modify(|item| *item = None).or_insert(Some((parent, (path, lines[offset]))));
            }
        }
    }
}

pub(super) fn inspect<'a>(path: &'a str, code: &lex::Code<'a>, index: &mut Index<'a>) {
    let words = &code.words;
    let mut wrappers = BTreeSet::new();
    let (mut i, mut hidden, mut tagged, mut function) = (0, false, false, None);
    while i < words.len() {
        let tail = &words[i..];
        match tail {
            ["#", "[", ..] => {
                let Some(n) = end(tail, "[", "]") else { return };
                hidden |= matches!(tail.get(2), Some(&"cfg" | &"test" | &"cfg_attr")) || tail[..n].contains(&"test");
                tagged |= tail[2..n] == ["tauri", ":", ":", "command"];
                i += n;
            }
            ["fn", name, "(", ..] if !hidden => {
                function = Some((*name, code.lines[i]));
            }
            ["{", ..] => {
                let Some(n) = end(tail, "{", "}") else { return };
                if let Some((name, line)) = function
                    && !hidden
                {
                    if tagged && command(name) {
                        index.receive((IPC, name), (path, line));
                    }
                    registered(path, &code.lines[i..=i + n], &tail[..=n], &wrappers, index);
                } else if !hidden
                    && i >= 3
                    && words[i - 3..i - 1] == ["macro_rules", "!"]
                    && let Some(at) = tail[..n].windows(HANDLERS.len()).position(|w| w == HANDLERS)
                    && tail[at + HANDLERS.len()..n].iter().take_while(|s| **s != "]").any(|s| s.starts_with('$') && s.len() > 1)
                {
                    // Only trust a wrapper whose definition delegates to Tauri.
                    wrappers.insert(words[i - 1]);
                }
                i += n;
                (hidden, tagged, function) = (false, false, None);
            }
            [";", ..] => (hidden, tagged, function) = (false, false, None),
            _ => {}
        }
        i += 1;
    }
}
