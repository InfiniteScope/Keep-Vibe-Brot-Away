//! Pair literal calls with unique declarations in the bounded source sample.
//! A match is static evidence, not a trace of an actual delivery.
use super::*;

mod lex;
mod rust;
#[cfg(test)]
mod tests;
mod web;

type Site<'a> = (&'a str, usize);
type Key<'a> = (&'a str, &'a str);
const IPC: &str = "IPC";

#[derive(Default)]
struct Index<'a> {
    sends: BTreeMap<Key<'a>, Site<'a>>,
    receives: BTreeMap<Key<'a>, Option<Site<'a>>>,
    registered: BTreeMap<&'a str, Option<(Option<&'a str>, Site<'a>)>>,
}

impl<'a> Index<'a> {
    fn receive(&mut self, key: Key<'a>, site: Site<'a>) {
        // Ambiguous handlers cannot establish a unique destination.
        self.receives.entry(key).and_modify(|s| *s = None).or_insert(Some(site));
    }

    fn routes(self) -> Vec<Route> {
        self.sends
            .into_iter()
            .filter_map(|(key @ (method, name), source)| {
                let target = self.receives.get(&key).copied().flatten()?;
                if source.0 == target.0 {
                    return None;
                }
                let (channel, title, sender, receiver) = if method == IPC {
                    let module = target.0.strip_suffix("/mod.rs").or_else(|| target.0.strip_suffix(".rs"))?.rsplit('/').next()?;
                    if self.registered.get(name)?.as_ref()?.0.is_some_and(|expected| expected != module) {
                        return None;
                    }
                    ("ipc", format!("invoke({name})"), "发起命令调用", "声明对应的命令处理函数")
                } else {
                    ("http", format!("{method} {name}"), "发起同源请求", "声明对应的请求处理方法")
                };
                let cite = |(file, line): Site, label: &str| Citation {
                    kind: "implementation".into(),
                    path: file.into(),
                    line: Some(line),
                    label: label.into(),
                };
                let mut evidence = vec![cite(source, sender), cite(target, receiver)];
                if method == IPC {
                    evidence.push(cite(self.registered.get(name)?.as_ref()?.1, "注册命令"));
                }
                Some(Route {
                    title: title.clone(),
                    channel: channel.into(),
                    group: 0,
                    node_ids: vec![],
                    steps: vec![source.0.into(), target.0.into()],
                    messages: vec![title],
                    evidence,
                })
            })
            .take(12)
            .collect()
    }
}

pub(super) fn collect(files: &[Source]) -> Vec<Route> {
    let mut index = Index::default();
    for file in files.iter().filter(|f| !f.test() && priority(&f.path).is_some()) {
        let path = file.path.to_ascii_lowercase();
        if path.split(['/', '.']).any(|part| {
            matches!(part, "docs" | "mock" | "mocks" | "demo" | "demos" | "template" | "templates" | "stories" | "story" | "sample")
        }) || path.ends_with(".d.ts")
        {
            continue;
        }
        let Some((_, ext)) = path.rsplit_once('.') else { continue };
        if !matches!(ext, "ts" | "js" | "tsx" | "jsx" | "mjs" | "cjs" | "vue" | "svelte" | "py" | "rs") {
            continue;
        }
        if !contains_any(&file.text, &["tauri", "invoke_handler", "fetch", "fastapi", "express"]) {
            continue;
        }
        let Some(code) = lex::scan(&file.text, ext) else { continue };
        if ext == "rs" { rust::inspect(&file.path, &code, &mut index) } else { web::inspect(&file.path, ext == "py", &code, &mut index) }
    }
    index.routes()
}

fn command(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        && entries::prose(value, 64).is_some()
}

fn route(value: &str) -> bool {
    value.len() <= 96
        && value.starts_with('/')
        && !value.contains("//")
        && !value.contains("..")
        && value.bytes().all(|c| c.is_ascii_alphanumeric() || b"/_-.".contains(&c))
        && entries::prose(&value.replace('/', " "), 96).is_some()
}

fn literal(value: &str) -> Option<&str> {
    let q = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    value[1..].strip_suffix(q)
}
