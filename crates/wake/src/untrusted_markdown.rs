//! Keep transcript Markdown formatting without letting its image syntax or
//! raw HTML make the UI component load a local file or remote resource.

use markdown::mdast::Node;

fn has_loadable_node(node: &Node) -> bool {
    matches!(
        node,
        Node::Image(_) | Node::ImageReference(_) | Node::Html(_)
    ) || node
        .children()
        .is_some_and(|children| children.iter().any(has_loadable_node))
}

pub(crate) fn literal(source: &str) -> String {
    let longest = source
        .split(|character| character != '`')
        .map(str::len)
        .max()
        .unwrap_or(0);
    let fence = "`".repeat(longest.saturating_add(1).max(3));
    format!("{fence}\n{source}\n{fence}")
}

fn unsafe_spans(node: &Node, spans: &mut Vec<(usize, usize, bool)>) -> Option<()> {
    let replace = match node {
        Node::Image(_) | Node::ImageReference(_) => Some(false),
        Node::Html(_) => Some(true),
        _ => None,
    };
    if let Some(html) = replace {
        let position = node.position()?;
        spans.push((position.start.offset, position.end.offset, html));
        return Some(());
    }
    if let Some(children) = node.children() {
        for child in children {
            unsafe_spans(child, spans)?;
        }
    }
    Some(())
}

/// Returns None when parsing or source spans cannot be trusted; the caller
/// must then render as plain text rather than Markdown.
pub(crate) fn sanitize(source: &str) -> Option<String> {
    let ast = markdown::to_mdast(source, &markdown::ParseOptions::gfm()).ok()?;
    let mut spans = Vec::new();
    unsafe_spans(&ast, &mut spans)?;
    if spans.is_empty() {
        return Some(source.to_owned());
    }
    spans.sort_unstable_by_key(|span| span.0);
    let mut end = source.len();
    let mut output = source.to_owned();
    for (start, stop, html) in spans.into_iter().rev() {
        if start > stop
            || stop > end
            || !source.is_char_boundary(start)
            || !source.is_char_boundary(stop)
        {
            return None;
        }
        let replacement = if html {
            source[start..stop]
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        } else {
            "[image reference omitted; archived attachments are shown separately]".into()
        };
        output.replace_range(start..stop, &replacement);
        end = start;
    }
    let reparsed = markdown::to_mdast(&output, &markdown::ParseOptions::gfm()).ok()?;
    (!has_loadable_node(&reparsed)).then_some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transcript_images_and_html_cannot_make_the_renderer_load_resources() {
        let source = "你好 ![secret](file:///tmp/private.png) and ![web][ref]\n\n<img src=\"https://example.invalid/tracker\">\n<script>alert(1)</script>\n\n```md\n![code](https://example.invalid/kept-as-code)\n```\n\n[ref]: https://example.invalid/other";
        let safe = sanitize(source).unwrap();
        assert!(safe.contains("你好"));
        assert!(safe.contains("![code](https://example.invalid/kept-as-code)"));
        assert!(safe.contains("&lt;script&gt;"));
        let parsed = markdown::to_mdast(&safe, &markdown::ParseOptions::gfm()).unwrap();
        assert!(!has_loadable_node(&parsed), "{safe}");
    }

    #[test]
    fn literal_fallback_keeps_image_syntax_inside_a_code_fence() {
        let raw = "``````\n![secret](file:///tmp/private.png)\n<img src='https://example.invalid'>";
        let parsed = markdown::to_mdast(&literal(raw), &markdown::ParseOptions::gfm()).unwrap();
        assert!(!has_loadable_node(&parsed));
    }
}
