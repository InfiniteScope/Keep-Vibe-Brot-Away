//! Keep prose, diagram extraction and document previews on the same lines.
//! A shorter fence inside a Markdown example belongs to the example.
pub(super) enum Line<'a> {
    Hidden,
    Text(&'a str),
    Open(&'a str),
    Code(&'a str),
    Close,
}

pub(super) fn lines(text: &str) -> impl Iterator<Item = (usize, Line<'_>)> {
    let mut front = None;
    let mut comment = false;
    let mut fence = None;
    text.trim_start_matches('\u{feff}').lines().enumerate().map(move |(index, raw)| {
        let s = raw.trim();
        let indented = raw.starts_with("    ") || raw.starts_with('\t');
        let line = if let Some((marker, width)) = fence {
            if !indented && s.len() >= width && s.trim_start_matches(marker).is_empty() {
                fence = None;
                Line::Close
            } else {
                Line::Code(raw)
            }
        } else if let Some(end) = front {
            if s == end {
                front = None;
            }
            Line::Hidden
        } else if index == 0 && matches!(s, "---" | "+++") {
            front = Some(s);
            Line::Hidden
        } else if comment || s.contains("<!--") {
            comment = !s.rsplit_once("<!--").map_or(s, |(_, rest)| rest).contains("-->");
            Line::Hidden
        } else if indented || s.is_empty() {
            Line::Hidden
        } else if let Some(marker @ ('\x60' | '~')) = s.chars().next()
            && let info = s.trim_start_matches(marker)
            && s.len() - info.len() >= 3
        {
            fence = Some((marker, s.len() - info.len()));
            Line::Open(info.trim())
        } else {
            Line::Text(s)
        };
        (index + 1, line)
    })
}

pub(super) fn prose_lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    lines(text).filter_map(|(n, line)| match line {
        Line::Text(s) if !s.starts_with('>') => Some((n, s)),
        _ => None,
    })
}
