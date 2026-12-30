//! Static hints for ONE verified before/after pair. No paths or source text
//! leave the detector. Test means related test code changed, never a result.
use std::collections::{BTreeSet, HashMap};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum Signal {
    Upload,
    Network,
    Offline,
    Redis,
    Fallback,
    Login,
    Performance,
    Payment,
    Retry,
    Storage,
    Permission,
    Test,
}

use Signal::*;
type Hints = BTreeSet<Signal>;

pub(super) fn detect(path: &str, old: &str, new: &str) -> Vec<Signal> {
    if path.len() > 1024 || old.len().max(new.len()) > 128 * 1024 || old == new || old.contains('\0') || new.contains('\0') {
        return vec![];
    }
    let path = path.to_ascii_lowercase().replace('\\', "/");
    let Some((stem, ext)) = path.rsplit('/').next().and_then(|file| file.rsplit_once('.')) else { return vec![] };
    if !matches!(ext, "rs" | "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "py" | "go" | "java" | "kt" | "cs" | "swift" | "cpp" | "c" | "h")
        || stem.ends_with(".min")
        || stem.ends_with(".d")
        || path.split(['/', '.', '_', '-']).any(|s| {
            matches!(s, "docs" | "doc" | "fixture" | "fixtures" | "testdata" | "snapshots" | "generated" | "mock" | "mocks" | "vendor")
        })
    {
        return vec![];
    }
    let test = path.split(['/', '.', '_', '-']).any(|s| matches!(s, "tests" | "test" | "spec"));
    let (Some(left), Some(right)) = (lex(old, ext), lex(new, ext)) else { return vec![] };
    if left.iter().flat_map(|l| &l.tokens).eq(right.iter().flat_map(|l| &l.tokens)) {
        return vec![];
    }
    let (Some(before), Some(after)) = (scopes(left, ext, test), scopes(right, ext, test)) else { return vec![] };
    let mut found = Hints::new();
    changes(&before, &after, &mut found);
    changes(&after, &before, &mut found);
    found.into_iter().collect()
}

struct Line<'a> {
    indent: usize,
    tokens: Vec<&'a str>,
}

fn lex<'a>(mut text: &'a str, ext: &str) -> Option<Vec<Line<'a>>> {
    let mut lines = vec![];
    let mut count = 0;
    while !text.is_empty() {
        let indent = text.len() - text.trim_start_matches([' ', '\t']).len();
        let tokens = line(&mut text, ext)?;
        count += tokens.len();
        if count > 32_768 {
            return None;
        }
        if !tokens.is_empty() {
            lines.push(Line { indent, tokens });
        }
    }
    Some(lines)
}

// Keep operators, identifiers and numbers. Literals have a single neutral
// spelling, including URLs, test titles and HTTP methods. Skip malformed input.
fn line<'a>(rest: &mut &'a str, ext: &str) -> Option<Vec<&'a str>> {
    let mut row = vec![];
    while let Some(ch) = rest.chars().next() {
        let s = *rest;
        *rest = &s[ch.len_utf8()..];
        if ch == '\n' {
            break;
        }
        if ch.is_whitespace() {
            continue;
        }
        if (ext == "py" && ch == '#') || (ext != "py" && s.starts_with("//")) {
            *rest = s.split_once('\n').map_or("", |(_, tail)| tail);
            break;
        }
        if ext != "py"
            && let Some(comment) = s.strip_prefix("/*")
        {
            let (body, tail) = comment.split_once("*/")?;
            if ext == "rs" && body.contains("/*") {
                return None;
            }
            *rest = tail;
            continue;
        }
        if ext == "rs" && ch == 'r' && rest.starts_with('#') {
            let hashes = rest.len() - rest.trim_start_matches('#').len();
            if let Some(body) = rest[hashes..].strip_prefix('"') {
                if hashes > 255 {
                    return None;
                }
                *rest = body.split_once(&format!("\"{}", &rest[..hashes]))?.1;
                row.push("~literal");
                continue;
            }
        }
        if matches!(ch, '\'' | '"' | '`')
            && !(ext == "rs" && ch == '\'' && rest.starts_with(char::is_alphabetic) && rest.chars().nth(1) != Some('\''))
        {
            if ext == "py" && s.as_bytes().get(..3) == Some(&[ch as u8; 3]) {
                *rest = s[3..].split_once(&s[..3])?.1;
            } else {
                loop {
                    let c = rest.chars().next()?;
                    *rest = &rest[c.len_utf8()..];
                    if c == ch {
                        break;
                    }
                    if c == '\\' {
                        *rest = &rest[rest.chars().next()?.len_utf8()..];
                    }
                }
            }
            row.push("~literal");
        } else if ident(ch) {
            let end = s.find(|c| !ident(c)).unwrap_or(s.len());
            row.push(&s[..end]);
            *rest = &s[end..];
        } else {
            row.push(&s[..ch.len_utf8()]);
        }
    }
    Some(row)
}

fn ident(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '$')
}

#[derive(Default)]
struct Scope<'a> {
    name: &'a str,
    test: bool,
    rows: Vec<Row<'a>>,
}

#[derive(Hash, PartialEq, Eq)]
struct Row<'a> {
    code: Vec<&'a str>,
    recovery: bool,
}

fn function<'a>(head: &[&'a str]) -> Option<&'a str> {
    if matches!(head.first(), Some(&"test" | &"it" | &"describe")) && head.contains(&"(") {
        return head.first().copied();
    }
    if let Some(i) = head.iter().position(|t| matches!(*t, "fn" | "func" | "function" | "def")) {
        return head.get(i + 1).copied();
    }
    if let Some(prefix) = head.strip_suffix(&["=", ">"]) {
        let assign = prefix.windows(2).position(|pair| pair[0] == "=" && pair[1] != ">")?;
        return prefix.get(assign.checked_sub(1)?).copied();
    }
    if head.iter().any(|t| matches!(*t, "if" | "for" | "while" | "switch" | "catch" | "match" | "with" | "return")) {
        return None;
    }
    let i = head.iter().position(|t| *t == "(")?;
    let name = head.get(i.checked_sub(1)?)?;
    (head.ends_with(&[")"]) && !head[..i].contains(&".")).then_some(name)
}

// Split logical statements, keeping multiline calls (including fetch options)
// together. A nested block inherits its function, a sibling never does.
fn scopes<'a>(lines: Vec<Line<'a>>, ext: &str, test: bool) -> Option<Vec<Scope<'a>>> {
    let mut units = vec![Scope { test, ..Scope::default() }];
    let mut stack = vec![];
    let (mut current, mut parens, mut attr) = (0, 0usize, false);
    let mut row = vec![];
    let mut recovery = false;
    for Line { indent, tokens } in lines {
        if ext == "py" && parens == 0 {
            while stack.last().is_some_and(|&(_, level, _)| indent <= level) {
                (current, _, recovery) = stack.pop()?;
            }
        }
        if tokens.starts_with(&["#", "["]) || tokens.starts_with(&["@"]) {
            attr |= tokens.contains(&"test") || tokens.contains(&"Test");
            if !tokens.contains(&"fn") && !tokens.contains(&"void") {
                continue;
            }
        }
        for t in tokens.into_iter().chain(["\n"]) {
            if t == "(" {
                parens += 1
            }
            if t == ")" {
                parens = parens.saturating_sub(1)
            }
            let py_block = ext == "py" && t == ":" && parens == 0 && (row.contains(&"def") || row.first() == Some(&"except"));
            let opens = (t == "{" && (parens == 0 || row.ends_with(&["=", ">"]))) || py_block;
            if opens && let Some(name) = function(&row) {
                if name.len() > 256 || stack.len() >= 128 || units.len() >= 2048 {
                    return None;
                }
                stack.push((current, indent, recovery));
                recovery = false;
                let test =
                    units[current].test || attr || matches!(name, "test" | "it") || name.starts_with("test_") || name.starts_with("Test");
                current = units.len();
                units.push(Scope { name, test, rows: vec![] });
                attr = false;
                row.clear();
                parens = 0;
                continue;
            }
            if py_block || (parens == 0 && (matches!(t, ";" | "\n") || (ext != "py" && matches!(t, "{" | "}")))) {
                let branch = row.iter().any(|t| matches!(*t, "catch" | "except" | "Err" | "unwrap_or_else" | "or_else" | "is_err"))
                    || row.windows(2).any(|w| matches!(w, ["?", "?"] | ["|", "|"]));
                if !row.is_empty() {
                    units[current].rows.push(Row { code: std::mem::take(&mut row), recovery: recovery || branch })
                }
                if t == "{" || py_block {
                    stack.push((current, indent, recovery));
                    recovery |= branch;
                }
                if t == "}" {
                    (current, _, recovery) = stack.pop()?;
                }
            } else if t != "\n" {
                row.push(t);
            }
            if stack.len() > 128 || row.len() > 2048 {
                return None;
            }
        }
    }
    Some(units)
}

// Exact identifier components, including snake_case and camelCase.
fn words(name: &str) -> impl Iterator<Item = String> + '_ {
    let bytes = name.as_bytes();
    name.char_indices()
        .filter_map(move |(i, c)| {
            let capital =
                i > 0 && c.is_ascii_uppercase() && (!bytes[i - 1].is_ascii_uppercase() || bytes.get(i + 1).is_some_and(u8::is_ascii_lowercase));
            (capital || c == '_').then_some(i)
        })
        .chain([name.len()])
        .scan(0, |start, end| {
            let part = &name[*start..end];
            *start = end;
            Some(part.trim_matches('_').to_ascii_lowercase())
        })
        .filter(|s| !s.is_empty())
}

fn hints(row: &[&str]) -> Hints {
    let mut out = Hints::new();
    let call_site = row.contains(&"(");
    let assign = row.contains(&"=") && !row.contains(&"~literal");
    let guard = row.contains(&"if") || row.contains(&"while");
    let limit = row.contains(&"<") || row.contains(&">");
    if !call_site && !guard && !assign && !row.contains(&".") && !limit {
        return out;
    }
    let mut payload = false;
    let mut sending = false;
    for (i, &id) in row.iter().enumerate() {
        if !id.starts_with(char::is_alphabetic) && !id.starts_with('_') {
            continue;
        }
        let tail = &row[i + 1..];
        let call = tail.first() == Some(&"(");
        let receiver = tail.first() == Some(&".") || tail.starts_with(&[":", ":"]);
        let member = i > 0 && row[i - 1] == ".";
        let action = call || receiver || member;
        let setting = (tail.first() == Some(&"=") && assign) || (tail.first() == Some(&":") && call_site);
        sending |= (id == "body" && !member && matches!(tail.first(), Some(&":" | &"," | &"}" | &"=")))
            || (matches!(id, "post" | "put" | "send") && call);
        if member && id == "onLine" {
            out.insert(Offline);
        }
        if call && matches!(id, "signIn" | "sign_in" | "logIn" | "log_in") {
            out.insert(Login);
        }
        if call && (id == "fetch" || id.eq_ignore_ascii_case("websocket")) {
            out.insert(Network);
        }
        for word in words(id) {
            out.insert(match word.as_str() {
                "upload" if call => Upload,
                "axios" | "http" | "https" | "reqwest" | "requests" | "httpclient" if action => Network,
                "offline" | "online" if action || guard || setting => Offline,
                "redis" | "ioredis" if action => Redis,
                "fallback" if action => Fallback,
                "login" | "signin" | "authenticate" if action => Login,
                "cache" | "cached" | "latency" | "timeout" | "ttl" | "delay" | "sleep" | "performance" | "benchmark" if action || setting => {
                    Performance
                }
                "payment" | "payments" | "pay" | "charge" | "checkout" if action => Payment,
                "retry" | "retries" | "backoff" | "attempts" | "attempt" if action || setting || limit => Retry,
                "storage" | "indexeddb" | "database" | "db" | "sqlite" | "postgres" | "postgresql" | "sqlx" | "rusqlite" if action => Storage,
                "permission" | "permissions" | "authorize" | "authorized" | "authorization" | "role" | "access" | "acl" | "rbac" if action => {
                    Permission
                }
                "body" | "payload" | "formdata" | "data" | "user" | "profile" | "file" => {
                    payload = true;
                    continue;
                }
                _ => continue,
            });
        }
    }
    if out.contains(&Network) && payload && sending {
        out.insert(Upload);
    }
    if !out.is_empty() && matches!(row, ["it" | "test", "(", ..]) {
        out.insert(Test);
    }
    out
}

// Count occurrences rather than aligning by line number or comparing every
// pair of lines. Run in both directions so removals keep their old context.
fn changes(from: &[Scope<'_>], to: &[Scope<'_>], found: &mut Hints) {
    let mut counts = HashMap::new();
    for unit in from {
        for row in &unit.rows {
            *counts.entry((unit.name, unit.test, row)).or_insert(0usize) += 1;
        }
    }
    for unit in to {
        let mut changed = Hints::new();
        let mut all = Hints::new();
        let mut recovery = false;
        let mut changed_recovery = false;
        let mut assertion = false;
        let mut top_level_try = false;
        for row in &unit.rows {
            let count = counts.entry((unit.name, unit.test, row)).or_default();
            let added = *count == 0;
            *count = count.saturating_sub(1);
            let direct = hints(&row.code);
            if unit.name.is_empty() && row.code.first() == Some(&"try") {
                top_level_try = true;
                all.clear();
            }
            all.extend(&direct);
            let backup = direct.contains(&Fallback) || (row.recovery && direct.contains(&Storage));
            recovery |= backup;
            if added {
                changed_recovery |= backup;
                if backup && (direct.contains(&Redis) || (top_level_try && row.recovery && all.contains(&Redis))) {
                    changed.extend([Redis, Fallback]);
                }
                changed.extend(direct);
                assertion |= unit.test && row.code.iter().any(|t| matches!(*t, "expect" | "assert" | "assert_eq" | "assertEquals"));
            }
        }
        if assertion && !unit.name.is_empty() {
            changed.extend(&all)
        }
        if changed.is_empty() {
            continue;
        }
        if !unit.name.is_empty() {
            let context = hints(&[unit.name, "("]);
            all.extend(&context);
            changed.extend(context);
            if all.contains(&Redis) && (changed_recovery || (recovery && changed.contains(&Redis))) {
                changed.extend([Redis, Fallback]);
            }
            for (subject, detail) in [(Payment, Retry), (Login, Performance), (Login, Redis)] {
                if changed.contains(&detail) && all.contains(&subject) {
                    changed.insert(subject);
                }
            }
        }
        if unit.test {
            changed.insert(Test);
        }
        found.extend(changed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_and_removals_keep_their_own_context() {
        let before = "async function login() { const delayMs = 10; return cache.get(key); }";
        let after = "async function login() { const delayMs = 20; return cache.get(key); }";
        assert_eq!(detect("src/session.ts", before, after), [Login, Performance]);
        assert_eq!(detect("api.rs", "fn payment_api() { with_retry(3, send); }", "fn payment_api() { send(); }"), [Payment, Retry]);
        assert_eq!(detect("s.py", "", "def login():\n    return redis.get(key)\n"), [Redis, Login]);
        assert_eq!(detect("a.ts", "checkPermission(user);", ""), [Permission]);
        assert_eq!(detect("a.ts", "", "localStorage.setItem(key, value);"), [Storage]);
    }

    #[test]
    fn network_and_upload_need_distinct_evidence() {
        let send = "fetch('/profile', {\n method: 'POST',\n body: JSON.stringify(userData)\n});";
        assert_eq!(detect("a.ts", "", send), [Upload, Network]);
        assert_eq!(detect("a.ts", "", "if (!navigator.onLine) return; fetch(url);"), [Network, Offline]);
        assert_eq!(detect("a.ts", "", "axios.post(url, profile);"), [Upload, Network]);
        assert_eq!(detect("a.ts", "", "fetch(url); fetch(url);"), [Network]);
        assert_eq!(detect("a.ts", "fetch(url);", "fetch(url); fetch(url);"), [Network]);
    }

    #[test]
    fn recovery_requires_local_evidence() {
        let before = "async function read() { try {return await redis.get(key);} catch(e) { throw e; } }";
        let after = before.replace("throw e", "return db.find(key)");
        assert_eq!(detect("read.ts", before, &after), [Redis, Fallback, Storage]);
        assert_eq!(
            detect("read.ts", "", "function a(){ redis.get(k); } function b(){ try { run(); } catch(e){ db.get(k); }}"),
            [Redis, Storage]
        );
        assert_eq!(detect("read.ts", "", "function a(){ redis.get(k); db.save(k); }"), [Redis, Storage]);
        let dual = "function read(){try {redis.get(k);} catch(e) { db.get(k); } db.save(k); }";
        assert_eq!(detect("read.ts", dual, &dual.replace("save(k)", "save(k, v)")), [Storage]);
        assert_eq!(detect("read.ts", "", "redis.get(k) ?? db.find(k)"), [Redis, Fallback, Storage]);
        assert_eq!(detect("read.ts", "", "try { await redis.get(k) } catch { await db.find(k) }"), [Redis, Fallback, Storage]);
        assert_eq!(
            detect("read.py", "", "def read():\n    try:\n        return redis.get(k)\n    except Error:\n        return db.get(k)"),
            [Redis, Fallback, Storage]
        );
        assert_eq!(detect("read.rs", "", "fn read(){ match redis.get(k) { Ok(v) => v, Err(_) => {db.get(k)} } }"), [Redis, Fallback, Storage]);
    }

    #[test]
    fn ignore_unchanged_neighbors_and_substrings() {
        let before = "function login() { redis.get(key); let size = 1; } function other() { log(1); }";
        assert!(detect("login.ts", before, &before.replace('1', "2")).is_empty());
        assert_eq!(detect("login.ts", before, &before.replace("log(1)", "retry(2)")), [Retry]);
        assert!(detect("payment.rs", "", "fn redisplay(){ prefetcher(); repayment(); retrying(); disallowed(); }").is_empty());
        assert!(
            detect("x.py", "def login():\n    return login()\n", "def login():\n    return login()\n\ndef other():\n    log(1)").is_empty()
        );
    }

    #[test]
    fn related_tests_are_not_execution_results() {
        let test = "test('sample', async () => { await retryPayment(); expect(attempts).toBe(2); });";
        assert_eq!(detect("service.ts", "", test), [Payment, Retry, Test]);
        assert_eq!(detect("service.ts", test, &test.replace("toBe(2)", "toBe(3)")), [Payment, Retry, Test]);
        assert_eq!(detect("src/lib.rs", "", "#[tokio::test]\nasync fn works() { assert!(has_permission(user)); }"), [Permission, Test]);
        assert_eq!(detect("tests\\client.spec.ts", "", "expect(isOffline()).toBe(true)"), [Offline, Test]);
        assert_eq!(detect("client.ts", "", "it('x', () => expect(retryPayment()).toBe(1))"), [Payment, Retry, Test]);
        let other = "it('login', () => { expect(2).toBe(2) });";
        assert!(detect("service.ts", test, &format!("{test}\n{other}")).is_empty());
    }

    #[test]
    fn opaque_comments_strings_and_data() {
        for path in ["README.md", "docs/demo.ts", "tests/fixtures/a.ts", "testdata/a.go", "x.json", "a.min.js", "x.d.ts"] {
            assert!(detect(path, "", "fetch(url); redis.get(k);").is_empty());
        }
        assert!(detect("a.rs", "", "/* redis.get(k)\n */ let msg = r#\"retryPayment() \" fetch(url)\"#; // login()").is_empty());
        assert!(detect("a.py", "", "'''\nredis.get(key)\n'''\n# checkPermission()").is_empty());
        assert!(detect("x.test.ts", "", "it('retryPayment()', () => { const data = { login: 'redis.get()' }; });").is_empty());
        assert!(detect("x.test.ts", "", "const cases = [{ offline: false, retry: 3, login: true }];").is_empty());
        assert!(detect("x.test.ts", "", "const paymentLabel = 'retry'; const cacheKey = 'login';").is_empty());
        assert!(detect("a.ts", "fetch('x');", " /*new*/ fetch (\n \"y\"\n ); // redis.get()").is_empty());
        assert!(detect("a.ts", "fetch(url, {method:'GET'})", "fetch(url, {method:'POST'})").is_empty());
        assert!(detect("a.ts", "redis.get(key)", "redis\n  .get (key)").is_empty());
    }

    #[test]
    fn skip_unsafe_or_excessive_inputs_as_a_pair() {
        assert!(detect("a.ts", "", &"fetch(url);".repeat(15_000)).is_empty());
        assert!(detect("a.ts", "fetch(url)", &";".repeat(35_000)).is_empty());
        assert!(detect("a.ts", "fetch(url)", &"{".repeat(129)).is_empty());
        assert!(detect("a.ts", "fetch(url)", "/* unterminated").is_empty());
        assert!(detect("a.ts", "fetch(url)", "fetch(\0)").is_empty());
    }
}
