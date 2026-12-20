//! Extract routes from explicit diagrams in current documentation. A diagram
//! is local evidence of a design, not a program to execute or render.
use super::*;

mod graph;
mod table;
use graph::{Graph, name};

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
        let mut code = None;
        let mut table = table::Transfers::default();
        let mut comment = false;
        let mut block = Vec::new();
        for (index, line) in file.text.lines().take(2400).enumerate() {
            let raw = line.trim();
            if let Some((mark, language)) = code {
                if raw == mark {
                    collect_block(file, active.2, language, &block, &mut routes);
                    code = None;
                    block.clear();
                } else if !language.is_empty() && block.len() < 100 {
                    block.push((index + 1, line));
                }
                continue;
            }
            if !comment
                && !active.0
                && raw.starts_with('|')
                && raw.ends_with('|')
                && raw.len() <= LINE_LIMIT
                && !line.starts_with("    ")
                && !line.starts_with('\t')
            {
                table.row(raw, index + 1);
                continue;
            }
            table.finish(file, active.2, &mut routes);
            if comment || raw.contains("<!--") {
                comment = !raw.contains("-->");
                continue;
            }
            let title = raw.trim_start_matches('#');
            let depth = raw.len() - title.len();
            if (1..=6).contains(&depth) && title.starts_with(' ') {
                let parent = sections[depth - 1];
                let title = title.trim();
                active = (parent.0 || skip_heading(title), parent.1 || flow_heading(title), title);
                sections[depth..].fill(active);
                continue;
            }
            if let Some(mark) = ["\x60\x60\x60", "~~~"].into_iter().find(|m| raw.starts_with(m)) {
                let language = raw[mark.len()..].trim();
                let lang = if active.0 {
                    ""
                } else {
                    match language {
                        "mermaid" => "mermaid",
                        "text" | "txt" | "plaintext" | "ascii" | "" if active.1 => "text",
                        _ => "",
                    }
                };
                code = Some((mark, lang));
                continue;
            }
            if !active.0
                && active.1
                && line.len() <= LINE_LIMIT
                && (raw.contains('→') || raw.contains("->") || raw.contains('←'))
                && !line.starts_with("    ")
                && !line.starts_with('\t')
                && !raw.starts_with('>')
                && !skip_heading(raw)
                && !raw.contains(['。', '？', '!', '！', '；'])
            {
                collect_block(file, active.2, "text", &[(index + 1, documents::item(raw).unwrap_or(raw))], &mut routes);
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
        let arrow = if body.contains('←') {
            "←"
        } else if body.contains('→') {
            "→"
        } else {
            "->"
        };
        let nodes = body.split(arrow).map(name).collect::<Option<Vec<_>>>();
        let Some(nodes) = nodes.filter(|v| !v.is_empty() && v.len() <= 14) else {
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
        for pair in nodes.windows(2) {
            let (a, b) = if arrow == "←" { (&pair[1], &pair[0]) } else { (&pair[0], &pair[1]) };
            graph.connect(a, b, "", n, n);
        }
        let end = if arrow == "←" { nodes[0].clone() } else { nodes.last().unwrap().clone() };
        if branch.is_none() {
            parents.clear();
        }
        parents.push((branch.map_or(0, |i| line[..i].chars().count() + 1), end.clone(), n));
        last = Some((end, n));
    }
}
