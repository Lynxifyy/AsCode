//! `git blame --line-porcelain` parsing.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameLine {
    pub hash: String,
    pub author: String,
    /// Unix seconds.
    pub time: i64,
    pub line: u32,
    pub text: String,
}

pub(crate) fn parse(text: &str) -> Vec<BlameLine> {
    let mut lines = Vec::new();
    let mut hash = String::new();
    let mut author = String::new();
    let mut time = 0;
    let mut number = 0;
    for line in text.lines() {
        if let Some(content) = line.strip_prefix('\t') {
            lines.push(BlameLine {
                hash: hash.chars().take(7).collect(),
                author: author.clone(),
                time,
                line: number,
                text: content.to_string(),
            });
            continue;
        }
        let mut parts = line.splitn(4, ' ');
        let first = parts.next().unwrap_or("");
        if first.len() == 40 && first.chars().all(|c| c.is_ascii_hexdigit()) {
            hash = first.to_string();
            let _orig = parts.next();
            number = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
            continue;
        }
        match first {
            "author" => author = line.trim_start_matches("author ").to_string(),
            "author-time" => time = line.trim_start_matches("author-time ").parse().unwrap_or(0),
            _ => {}
        }
    }
    lines
}
