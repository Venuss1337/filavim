//! Bounded highlighting of ordinary script and style bodies inside HTML.
use super::{Highlight, Rope, collect_cancellable, parse};
use tree_sitter::{Node, Parser, Tree};

pub(super) fn add_highlights(
    parser: &mut Parser,
    tree: &Tree,
    text: &Rope,
    highlights: &mut Vec<Highlight>,
    cancelled: &impl Fn() -> bool,
) {
    const MAX_BODY_BYTES: usize = 128 * 1024;
    let mut remaining = 256 * 1024;
    let mut bodies = 0;
    let mut visited = 0usize;
    let mut cursor = tree.walk();

    loop {
        visited += 1;
        if (visited.is_multiple_of(256) && cancelled()) || bodies == 32 || remaining == 0 {
            break;
        }

        let node = cursor.node();
        if node.kind() == "raw_text" && node.end_byte() <= text.len_bytes() {
            let bytes = node.end_byte() - node.start_byte();
            if bytes > 0
                && bytes <= MAX_BODY_BYTES
                && bytes <= remaining
                && let Some(language) = body_language(node, text)
            {
                remaining -= bytes;
                bodies += 1;
                if parser.set_language(&language).is_ok()
                    && parser.set_included_ranges(&[node.range()]).is_ok()
                {
                    if let Some(body) = parse(parser, text, None, cancelled) {
                        highlights.extend(collect_cancellable(&body, cancelled));
                    } else {
                        parser.reset();
                    }
                }
            }
        }

        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                highlights.sort_unstable_by_key(|span| span.range.start);
                return;
            }
        }
    }

    highlights.sort_unstable_by_key(|span| span.range.start);
}

fn body_language(node: Node<'_>, text: &Rope) -> Option<tree_sitter::Language> {
    let element = node.parent()?;
    let (language, allowed): (_, &[_]) = match element.kind() {
        "script_element" => (
            tree_sitter_javascript::LANGUAGE.into(),
            &["module", "text/javascript", "application/javascript"][..],
        ),
        "style_element" => (tree_sitter_css::LANGUAGE.into(), &["text/css"][..]),
        _ => return None,
    };

    let tag = element.named_child(0)?;
    let mut cursor = tag.walk();
    for attribute in tag
        .named_children(&mut cursor)
        .filter(|child| child.kind() == "attribute")
    {
        let name = text
            .byte_slice(attribute.named_child(0)?.byte_range())
            .to_string();
        if name.eq_ignore_ascii_case("lang") {
            return None;
        }
        if name.eq_ignore_ascii_case("type") {
            let value = attribute.named_child(1)?;
            if value.end_byte() - value.start_byte() > 64 {
                return None;
            }
            let value = text.byte_slice(value.byte_range()).to_string();
            let value = value.trim_matches(['\'', '"']).trim();
            if !allowed
                .iter()
                .any(|allowed| value.eq_ignore_ascii_case(allowed))
            {
                return None;
            }
        }
    }

    Some(language)
}
