//! Extract routes from explicit diagrams in current documentation. A diagram
//! is local evidence of a design, not a program to execute or render.
use super::*;

mod graph;
mod table;
use graph::{Graph, name};
use markdown::Line;

#[cfg(test)]
mod tests;

const MAX_ROUTES: usize = 12;
const LINE_LIMIT: usize = 512;

fn skip_heading(heading: &str) -> bool {
    let lower = heading.to_ascii_lowercase();
    contains_any(
        &lower,
        &["示例", "例子", "举例", "故障排查", "计划", "假设", "演示", "历史", "草案", "过时", "废弃", "已弃用", "旧版", "未来", "设想"],
    ) || lower.split(|c: char| !c.is_ascii_alphanumeric()).any(|part| {
        matches!(
            part,
            "archive"
                | "archived"
                | "legacy"
                | "old"
                | "deprecated"
                | "previous"
                | "history"
                | "example"
                | "drafts"
                | "examples"
                | "sample"
                | "samples"
                | "proposal"
                | "proposed"
                | "future"
                | "draft"
                | "roadmap"
                | "planned"
                | "hypothetical"
                | "mock"
                | "todo"
                | "troubleshooting"
        )
    })
}

fn flow_heading(heading: &str) -> bool {
    contains_any(
        &heading.to_ascii_lowercase(),
        &[
            "流程",
            "关系",
            "架构",
            "链路",
            "路径",
            "流转",
            "数据流",
            "时序",
            "flow",
            "journey",
            "architecture",
            "pipeline",
            "sequence",
            "how it works",
        ],
    )
}

pub(super) fn collect(files: &[Source]) -> Vec<Route> {
    let mut routes = Vec::new();
    for file in files.iter().filter(|f| !tradeoffs::record_path(&f.path) && documents::current(&f.path, &f.text)) {
        let mut sections = [(false, false, ""); 7];
        let mut active = sections[0];
        let mut lang = "";
        let mut table = table::Transfers::default();
        let mut block = Vec::new();
        for (n, line) in markdown::lines(&file.text).take(2400) {
            if let Line::Text(raw) = line
                && !active.0
                && raw.starts_with('|')
                && raw.ends_with('|')
                && raw.len() <= LINE_LIMIT
            {
                table.row(raw, n);
                continue;
            }
            table.finish(file, active.2, &mut routes);
            let raw = match line {
                Line::Open(language) => {
                    lang = match language {
                        _ if active.0 => "",
                        "mermaid" => "mermaid",
                        "text" | "txt" | "plaintext" | "ascii" | "" if active.1 => "text",
                        _ => "",
                    };
                    continue;
                }
                Line::Code(body) => {
                    if !lang.is_empty() && block.len() < 100 {
                        block.push((n, body));
                    }
                    continue;
                }
                Line::Close => {
                    collect_block(file, active.2, lang, &block, &mut routes);
                    block.clear();
                    continue;
                }
                Line::Hidden => continue,
                Line::Text(raw) => raw,
            };
            let title = raw.trim_start_matches('#');
            let depth = raw.len() - title.len();
            if (1..=6).contains(&depth) && title.starts_with(' ') {
                let parent = sections[depth - 1];
                let title = title.trim();
                active = (parent.0 || skip_heading(title), parent.1 || flow_heading(title), title);
                sections[depth..].fill(active);
                continue;
            }
            if !active.0
                && active.1
                && raw.len() <= LINE_LIMIT
                && (raw.contains(['→', '←']) || raw.contains("->") || raw.contains("<-"))
                && !raw.starts_with('>')
                && !skip_heading(raw)
                && !raw.contains(['。', '？', '!', '！', '；'])
            {
                collect_block(file, active.2, "text", &[(n, documents::item(raw).unwrap_or(raw))], &mut routes);
            }
        }
        table.finish(file, active.2, &mut routes);
        if routes.len() >= MAX_ROUTES {
            break;
        }
    }
    routes.truncate(MAX_ROUTES);
    routes
}

fn collect_block(file: &Source, heading: &str, lang: &str, block: &[(usize, &str)], out: &mut Vec<Route>) {
    if lang.is_empty()
        || block.is_empty()
        || out.len() >= MAX_ROUTES
        || block.len() >= 100
        || block.iter().any(|(_, raw)| raw.len() > LINE_LIMIT)
    {
        return;
    }
    let mut graph = Graph::default();
    let mut lines = block.iter().copied().filter(|(_, s)| !s.trim().is_empty() && !s.trim().starts_with("%%"));
    match lang {
        "mermaid" => {
            let Some((_, header)) = lines.next() else { return };
            match header.split_whitespace().next() {
                Some("flowchart" | "graph") => {
                    for (line, stmt) in lines {
                        for statement in stmt.split(';').map(str::trim).filter(|s| !s.is_empty()) {
                            graph.statement(statement, line);
                        }
                    }
                }
                Some("sequenceDiagram") => {
                    for (line, stmt) in lines {
                        graph.sequence(stmt.trim(), line);
                    }
                }
                _ => return,
            }
        }
        "text" => plain(&mut graph, lines),
        _ => return,
    }
    let title = name(heading).unwrap_or_else(|| "文档流程".into());
    graph.write(&file.path, &title, block[0].0, out);
}

// Every separator carries its own direction. In "A → B ← C" both senders
// refer to the same occurrence of B, which is also the next branch parent.
fn chain(mut text: &str) -> Option<(Vec<String>, Vec<bool>)> {
    if text.contains(['↔', '⇄', '⇆']) || text.contains("<->") || text.contains("<-->") {
        return None;
    }
    let mut nodes = vec![];
    let mut backwards = vec![];
    while let Some((at, arrow)) =
        ["→", "←", "-->", "<--", "->", "<-"].into_iter().filter_map(|a| text.find(a).map(|i| (i, a))).min_by_key(|pair| pair.0)
    {
        if nodes.len() >= 13 {
            return None;
        }
        nodes.push(name(&text[..at])?);
        backwards.push(arrow.starts_with(['←', '<']));
        text = &text[at + arrow.len()..];
    }
    nodes.push(name(text)?);
    Some((nodes, backwards))
}

// Indentation determines a branch's parent. Two siblings are never joined.
// An isolated right-to-left arrow introduces another input, not an output.
fn plain<'a>(graph: &mut Graph, lines: impl Iterator<Item = (usize, &'a str)>) {
    let mut parents = Vec::<(usize, String, usize)>::new();
    let mut last = None;
    let mut continuation = false;
    for (n, line) in lines {
        let branch = line.find(['├', '└', '╰']);
        let tail = branch.map_or(line, |i| &line[i..]);
        let label = tail.trim_start_matches([' ', '\t', '│', '├', '└', '╰', '─', '━']);
        let parent = if let Some(i) = branch {
            let level = line[..i].chars().count() + 1;
            parents.retain(|(depth, _, _)| *depth < level);
            parents.last().map(|(_, node, line)| (node.clone(), *line))
        } else {
            last.clone()
        };
        if matches!(label.trim(), "↓" | "→" | "->") && branch.is_none() {
            continuation = true;
            continue;
        }
        let down = continuation || label.starts_with(['↓', '→']) || label.starts_with("->");
        continuation = false;
        let body = label.trim_start_matches(['↓', '→', '-', '>', ' ']);
        let Some((nodes, backwards)) = chain(body) else {
            last = None;
            parents.clear();
            continue;
        };
        let nodes = nodes.into_iter().enumerate().map(|(i, s)| graph.occurrence(s, n, i)).collect_vec();
        if (branch.is_some() || down)
            && let Some((from, start)) = parent
        {
            graph.connect(&from, &nodes[0], "", start, n);
        }
        let mut end = nodes[0].clone();
        for (pair, reverse) in nodes.windows(2).zip(backwards) {
            let (a, b) = if reverse {
                (&pair[1], &pair[0])
            } else {
                end = pair[1].clone();
                (&pair[0], &pair[1])
            };
            graph.connect(a, b, "", n, n);
        }
        if branch.is_none() {
            parents.clear();
        }
        parents.push((branch.map_or(0, |i| line[..i].chars().count() + 1), end.clone(), n));
        last = Some((end, n));
    }
}
