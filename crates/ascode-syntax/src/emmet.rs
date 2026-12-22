//! A subset of Emmet's HTML abbreviation syntax.
//!
//! Supported: element names, `#id`, `.class`, `[attr]` / `[attr=value]`,
//! `{text}`, `+` siblings, `>` children, `*n` repetition and `$` numbering.
//! Anything outside that (filters, lorem, implicit CSS) expands to `None` so
//! the caller can leave the typed text alone.

const VOID: [&str; 14] = [
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

#[derive(Debug, Default, Clone)]
struct Node {
    name: String,
    id: Option<String>,
    classes: Vec<String>,
    attrs: Vec<(String, Option<String>)>,
    text: Option<String>,
    repeat: usize,
    children: Vec<Node>,
}

/// Expand `abbreviation` to HTML indented with `indent` per level.
pub fn expand(abbreviation: &str, indent: &str) -> Option<String> {
    let trimmed = abbreviation.trim();
    if trimmed.is_empty() || has_stray_whitespace(trimmed) {
        return None;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    let mut pos = 0;
    let nodes = parse_group(&chars, &mut pos)?;
    if pos != chars.len() {
        return None;
    }
    let mut out = String::new();
    for (index, node) in nodes.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        render(node, 0, indent, None, &mut out);
    }
    Some(out)
}

/// Whitespace between nodes means this is prose, but it is legal inside an
/// attribute list or a text block.
fn has_stray_whitespace(text: &str) -> bool {
    let mut depth = 0i32;
    for c in text.chars() {
        match c {
            '[' | '{' => depth += 1,
            ']' | '}' => depth -= 1,
            c if c.is_whitespace() && depth <= 0 => return true,
            _ => {}
        }
    }
    false
}

fn parse_group(chars: &[char], pos: &mut usize) -> Option<Vec<Node>> {
    let mut nodes = Vec::new();
    loop {
        nodes.push(parse_node(chars, pos)?);
        if chars.get(*pos) == Some(&'+') {
            *pos += 1;
        } else {
            break;
        }
    }
    Some(nodes)
}

fn parse_node(chars: &[char], pos: &mut usize) -> Option<Node> {
    let start = *pos;
    let mut node = Node {
        name: take_while(chars, pos, |c| c.is_ascii_alphanumeric() || c == '-'),
        ..Node::default()
    };
    loop {
        match chars.get(*pos) {
            Some('#') => {
                *pos += 1;
                node.id = Some(take_word(chars, pos)?);
            }
            Some('.') => {
                *pos += 1;
                node.classes.push(take_word(chars, pos)?);
            }
            Some('[') => {
                *pos += 1;
                parse_attrs(chars, pos, &mut node.attrs)?;
                if chars.get(*pos) != Some(&']') {
                    return None;
                }
                *pos += 1;
            }
            Some('{') => {
                *pos += 1;
                let start = *pos;
                while *pos < chars.len() && chars[*pos] != '}' {
                    *pos += 1;
                }
                if chars.get(*pos) != Some(&'}') {
                    return None;
                }
                node.text = Some(chars[start..*pos].iter().collect());
                *pos += 1;
            }
            _ => break,
        }
    }
    if node.name.is_empty() {
        if node.id.is_none() && node.classes.is_empty() && node.attrs.is_empty() {
            return None;
        }
        node.name = "div".to_string();
    }
    if chars.get(*pos) == Some(&'*') {
        *pos += 1;
        let digits = take_while(chars, pos, |c| c.is_ascii_digit());
        node.repeat = digits.parse().ok().filter(|n: &usize| *n > 0)?;
    }
    if chars.get(*pos) == Some(&'>') {
        *pos += 1;
        node.children = parse_group(chars, pos)?;
    }
    (*pos > start).then_some(node)
}

fn parse_attrs(
    chars: &[char],
    pos: &mut usize,
    attrs: &mut Vec<(String, Option<String>)>,
) -> Option<()> {
    loop {
        while chars.get(*pos) == Some(&' ') {
            *pos += 1;
        }
        if chars.get(*pos) == Some(&']') {
            return Some(());
        }
        let name = take_while(chars, pos, |c| c.is_ascii_alphanumeric() || c == '-');
        if name.is_empty() {
            return None;
        }
        if chars.get(*pos) == Some(&'=') {
            *pos += 1;
            let value = match chars.get(*pos) {
                Some(quote @ ('"' | '\'')) => {
                    *pos += 1;
                    let start = *pos;
                    while *pos < chars.len() && chars[*pos] != *quote {
                        *pos += 1;
                    }
                    if chars.get(*pos) != Some(quote) {
                        return None;
                    }
                    let value: String = chars[start..*pos].iter().collect();
                    *pos += 1;
                    value
                }
                _ => take_while(chars, pos, |c| !c.is_whitespace() && c != ']'),
            };
            attrs.push((name, Some(value)));
        } else {
            attrs.push((name, None));
        }
    }
}

fn take_word(chars: &[char], pos: &mut usize) -> Option<String> {
    let word = take_while(chars, pos, |c| {
        c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '$'
    });
    (!word.is_empty()).then_some(word)
}

fn take_while(chars: &[char], pos: &mut usize, keep: impl Fn(char) -> bool) -> String {
    let start = *pos;
    while *pos < chars.len() && keep(chars[*pos]) {
        *pos += 1;
    }
    chars[start..*pos].iter().collect()
}

fn numbered(text: &str, index: Option<usize>) -> String {
    match index {
        Some(index) => text.replace('$', &index.to_string()),
        None => text.to_string(),
    }
}

fn render(node: &Node, depth: usize, indent: &str, inherited: Option<usize>, out: &mut String) {
    let repeats = node.repeat.max(1);
    for step in 1..=repeats {
        let index = if node.repeat > 1 {
            Some(step)
        } else {
            inherited
        };
        if step > 1 {
            out.push('\n');
        }
        let pad = indent.repeat(depth);
        let tag = numbered(&node.name, index);
        out.push_str(&pad);
        out.push('<');
        out.push_str(&tag);
        if let Some(id) = &node.id {
            out.push_str(&format!(" id=\"{}\"", numbered(id, index)));
        }
        if !node.classes.is_empty() {
            let classes: Vec<String> = node.classes.iter().map(|c| numbered(c, index)).collect();
            out.push_str(&format!(" class=\"{}\"", classes.join(" ")));
        }
        for (name, value) in &node.attrs {
            match value {
                Some(value) => out.push_str(&format!(" {}=\"{}\"", name, numbered(value, index))),
                None => {
                    out.push(' ');
                    out.push_str(name);
                }
            }
        }
        out.push('>');
        if VOID.contains(&tag.as_str()) {
            continue;
        }
        if let Some(text) = &node.text {
            out.push_str(&numbered(text, index));
            out.push_str(&format!("</{tag}>"));
            continue;
        }
        if node.children.is_empty() {
            out.push_str(&format!("</{tag}>"));
            continue;
        }
        out.push('\n');
        for (position, child) in node.children.iter().enumerate() {
            if position > 0 {
                out.push('\n');
            }
            render(child, depth + 1, indent, index, out);
        }
        out.push('\n');
        out.push_str(&pad);
        out.push_str(&format!("</{tag}>"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn children_and_repetition() {
        assert_eq!(
            expand("ul>li*3", "  ").unwrap(),
            "<ul>\n  <li></li>\n  <li></li>\n  <li></li>\n</ul>"
        );
    }

    #[test]
    fn id_class_and_text() {
        assert_eq!(
            expand("div#main.card>p{Hello}", "  ").unwrap(),
            "<div id=\"main\" class=\"card\">\n  <p>Hello</p>\n</div>"
        );
    }

    #[test]
    fn attributes_and_void_elements() {
        assert_eq!(
            expand("img[src=logo.png alt=Logo]", "  ").unwrap(),
            "<img src=\"logo.png\" alt=\"Logo\">"
        );
    }

    #[test]
    fn implicit_div_and_siblings() {
        assert_eq!(
            expand(".card+p", "  ").unwrap(),
            "<div class=\"card\"></div>\n<p></p>"
        );
    }

    #[test]
    fn dollar_numbers_repeated_items() {
        assert_eq!(
            expand("li.item$*2", "  ").unwrap(),
            "<li class=\"item1\"></li>\n<li class=\"item2\"></li>"
        );
    }

    #[test]
    fn rejects_text_that_is_not_an_abbreviation() {
        assert_eq!(expand("", "  "), None);
        assert_eq!(expand("hello world", "  "), None);
        assert_eq!(expand("div>", "  "), None);
        assert_eq!(expand("div{open", "  "), None);
        assert_eq!(expand("!", "  "), None);
    }
}
