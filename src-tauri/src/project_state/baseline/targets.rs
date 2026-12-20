//! Match declared entry points only to sources already in the bounded sample.
use super::*;

fn local<'a>(manifest: &Source, path: &str, files: &'a [Source]) -> Option<&'a Source> {
    let base = manifest.path.strip_suffix(manifest.name())?;
    let path = path.strip_prefix("./").unwrap_or(path);
    files.iter().find(|f| f.path.strip_prefix(base) == Some(path) && !f.test())
}

// Ignore whole comment lines and multiline examples. These are deliberately
// narrow signals, not a parser for arbitrary expressions.
pub(super) fn code(file: &Source) -> impl Iterator<Item = (usize, &str)> {
    let mut until = None;
    file.text.lines().enumerate().filter_map(move |(index, raw)| {
        let s = raw.trim();
        if let Some(end) = until {
            if s.contains(end) {
                until = None;
            }
        } else if !s.starts_with("//") {
            if let Some((_, tail)) = s.split_once("/*") {
                until = (!tail.contains("*/")).then_some("*/");
            } else if s.matches('\x60').count() % 2 == 1 {
                until = Some("\x60");
            } else {
                return Some((index + 1, s));
            }
        }
        None
    })
}

pub(super) fn node_cli(cap: &mut Capability, manifest: &Source, target: &Value, files: &[Source]) {
    let Some(file) = target.as_str().and_then(|p| local(manifest, p, files)) else { return };
    if !matches!(file.name().rsplit_once('.'), Some((_, "js" | "cjs" | "mjs" | "ts"))) {
        return;
    }
    if let Some((n, _)) =
        code(file).find(|(n, line)| (*n == 1 && line.starts_with("#!") && line.ends_with("node")) || line.starts_with("process.argv"))
    {
        cap.cite("implementation", &file.path, Some(n), "清单指向的命令入口");
        cap.facet("node-entry", "已定位清单中声明的 Node.js 命令入口");
    }
}

pub(super) fn library(cap: &mut Capability, manifest: &Source, data: &Value, files: &[Source]) {
    let exports = &data["exports"];
    let root = exports.get(".").unwrap_or(exports);
    let paths = if data.get("exports").is_none() {
        vec![&data["module"], &data["main"]]
    } else {
        vec![root, &root["import"], &root["require"], &root["default"]]
    };
    for path in paths.into_iter().filter_map(Value::as_str) {
        let Some(file) = local(manifest, path, files) else { continue };
        if file.name().ends_with(".d.ts")
            || !matches!(file.name().rsplit_once('.').map(|(_, ext)| ext), Some("js" | "ts" | "mjs" | "cjs" | "tsx" | "jsx"))
        {
            continue;
        }
        if let Some((n, _)) = code(file).find(|(_, line)| {
            let named = line.strip_prefix("export {").is_some_and(|rest| {
                let rest = rest.trim_start();
                !rest.is_empty() && !rest.starts_with('}') && !rest.starts_with("type ")
            });
            named
                || [
                    "export function ",
                    "export async function ",
                    "export const ",
                    "export default ",
                    "export class ",
                    "export * ",
                    "module.exports =",
                ]
                .iter()
                .any(|prefix| line.starts_with(prefix))
        }) {
            cap.cite("manifest", &manifest.path, None, "软件包的公开入口");
            cap.cite("implementation", &file.path, Some(n), "对外导出声明");
            break;
        }
    }
}

pub(super) fn python_lines(file: &Source) -> impl Iterator<Item = (usize, &str)> {
    let mut in_string = None;
    file.text.lines().enumerate().filter_map(move |(index, line)| {
        if let Some(end) = in_string {
            if line.contains(end) {
                in_string = None;
            }
        } else if !line.trim_start().starts_with('#') {
            in_string = ["\"\"\"", "'''"].into_iter().find(|mark| line.matches(mark).count() % 2 == 1);
            return Some((index + 1, line));
        }
        None
    })
}

pub(super) fn python(cap: &mut Capability, manifest: &Source, target: &str, files: &[Source]) {
    let Some((module, function)) = target.split_once(':') else { return };
    if target.len() > 256
        || module.split('.').chain([function]).any(|part| part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
    {
        return;
    }
    let module = module.replace('.', "/");
    let paths = [format!("{module}.py"), format!("{module}/__init__.py"), format!("src/{module}.py"), format!("src/{module}/__init__.py")];
    let Some(file) = paths.iter().find_map(|path| local(manifest, path, files)) else { return };
    let declaration = format!("def {function}(");
    if let Some((n, _)) = python_lines(file).find(|(_, line)| line.strip_prefix("async ").unwrap_or(line).starts_with(&declaration)) {
        cap.cite("implementation", &file.path, Some(n), "清单声明的 Python 命令函数");
        cap.facet("python-entry", "已定位命令对应的函数声明");
    }
}

// Restrict Rust signals to direct calls from non-test top-level functions.
// Do not inspect string literals, nested test modules or macro examples.
pub(super) fn rust_call(text: &str, main_only: bool, names: &[&str]) -> bool {
    use proc_macro2::{Delimiter, TokenStream, TokenTree};
    if !contains_any(text, names) {
        return false;
    }
    let Ok(stream) = text.parse::<TokenStream>() else { return false };
    let (mut function, mut selected, mut test) = (false, false, false);
    for token in stream {
        match token {
            TokenTree::Group(g) if g.delimiter() == Delimiter::Bracket => {
                test |= matches!(g.stream().to_string().as_str(), "test" | "tokio :: test" | "cfg (test)");
            }
            TokenTree::Ident(id) => {
                selected |= function && (!main_only || id == "main");
                function = id == "fn";
            }
            TokenTree::Group(g) if g.delimiter() == Delimiter::Brace => {
                if selected && !test {
                    let mut path = String::new();
                    for t in g.stream() {
                        match t {
                            TokenTree::Ident(id) => {
                                if !path.ends_with(':') {
                                    path.clear();
                                }
                                path.push_str(&id.to_string());
                            }
                            TokenTree::Punct(p) if p.as_char() == ':' => path.push(':'),
                            TokenTree::Group(args)
                                if args.delimiter() == Delimiter::Parenthesis && args.stream().is_empty() && names.contains(&path.as_str()) =>
                            {
                                return true;
                            }
                            _ => path.clear(),
                        }
                    }
                }
                selected = false;
                test = false;
            }
            _ => {}
        }
    }
    false
}

pub(super) fn cargo(cap: &mut Capability, manifest: &Source, data: &Value, files: &[Source]) {
    if !data["package"]["name"].is_string() {
        return;
    }
    let automatic = data["package"]["autobins"] != false;
    let declared = data["bin"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|target| target["name"].as_str().is_some_and(|s| !s.trim().is_empty()))
        .filter_map(|target| target["path"].as_str())
        .map(|p| p.strip_prefix("./").unwrap_or(p))
        .filter(|p| p.ends_with(".rs"))
        .collect::<BTreeSet<_>>();
    let base = manifest.path.trim_end_matches("Cargo.toml");
    for f in files {
        let Some(path) = f.path.strip_prefix(base) else { continue };
        let bin = path.strip_prefix("src/bin/").is_some_and(|p| match p.split_once('/') {
            Some((_, rest)) => rest == "main.rs",
            None => p.ends_with(".rs"),
        });
        if (declared.contains(path) || automatic && (path == "src/main.rs" || bin))
            && !f.test()
            && rust_call(&f.text, true, &["std::env::args", "std::env::args_os", "env::args", "env::args_os"])
        {
            cap.cite("manifest", &manifest.path, None, "Cargo 软件包");
            cap.cite("implementation", &f.path, f.line("fn main("), "程序入口读取命令行参数");
            cap.facet("cargo-entry", "已定位读取命令行参数的程序入口");
            cap.needs("Cargo");
        }
    }
}
