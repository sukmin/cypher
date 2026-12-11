//! 마크다운 파일 앞의 `---` YAML frontmatter를 읽는 작은 파서.
//!
//! 메모 파일과 규칙 파일에 쓰이는 범위(스칼라, 한 단계 중첩 맵, 리스트)만 다룬다.

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Str(String),
    List(Vec<String>),
    Map(Vec<(String, Value)>),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Frontmatter {
    pub entries: Vec<(String, Value)>,
}

impl Frontmatter {
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    /// `["metadata", "type"]` 같은 경로로 문자열 값을 찾는다.
    pub fn get_str_path(&self, path: &[&str]) -> Option<&str> {
        let (first, rest) = path.split_first()?;
        let mut cur = self.get(first)?;
        for key in rest {
            match cur {
                Value::Map(m) => cur = m.iter().find(|(k, _)| k == key).map(|(_, v)| v)?,
                _ => return None,
            }
        }
        match cur {
            Value::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.get_str_path(&[key])
    }

    /// 스칼라 하나든 리스트든 문자열 목록으로 돌려준다.
    pub fn get_list(&self, key: &str) -> Option<Vec<String>> {
        match self.get(key)? {
            Value::Str(s) if s.is_empty() => Some(Vec::new()),
            Value::Str(s) => Some(vec![s.clone()]),
            Value::List(l) => Some(l.clone()),
            Value::Map(_) => None,
        }
    }
}

/// 문서를 (frontmatter 원문, 본문, 본문이 시작하는 줄 번호(0부터))로 나눈다.
pub fn split(text: &str) -> (Option<&str>, &str, usize) {
    let t = text.strip_prefix('\u{feff}').unwrap_or(text);
    let offset = text.len() - t.len();
    let mut lines = t.split_inclusive('\n');
    let Some(first) = lines.next() else {
        return (None, text, 0);
    };
    if first.trim_end() != "---" {
        return (None, text, 0);
    }
    let fm_start = offset + first.len();
    let mut pos = fm_start;
    let mut line_no = 1;
    for line in lines {
        line_no += 1;
        if line.trim_end() == "---" {
            let fm = &text[fm_start..pos];
            let body = &text[pos + line.len()..];
            return (Some(fm), body, line_no);
        }
        pos += line.len();
    }
    (None, text, 0)
}

pub fn parse(text: &str) -> Option<Frontmatter> {
    let (fm, _, _) = split(text);
    fm.map(parse_block)
}

pub fn parse_block(fm: &str) -> Frontmatter {
    let lines: Vec<&str> = fm.lines().collect();
    let mut i = 0;
    let entries = parse_map(&lines, &mut i, 0);
    Frontmatter { entries }
}

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start_matches([' ', '\t']).len()
}

fn is_skippable(line: &str) -> bool {
    let t = line.trim();
    t.is_empty() || t.starts_with('#')
}

fn parse_map(lines: &[&str], i: &mut usize, indent: usize) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    while *i < lines.len() {
        let line = lines[*i];
        if is_skippable(line) {
            *i += 1;
            continue;
        }
        let ind = indent_of(line);
        if ind < indent {
            break;
        }
        let t = line.trim();
        let Some((k, v)) = t.split_once(':') else {
            *i += 1;
            continue;
        };
        let key = unquote(k.trim()).to_string();
        let v = v.trim();
        *i += 1;
        if !v.is_empty() {
            // 여러 줄 값: `description: >`(접어 이음)·`|`(줄 그대로) 다음의 더 들여쓴 줄들이 값이다.
            if let Some(folded) = block_scalar_style(v) {
                out.push((key, Value::Str(block_scalar(lines, i, ind, folded))));
                continue;
            }
            let mut value = parse_inline(v);
            // 따옴표 없는 값이 더 들여쓴 다음 줄로 이어지면 공백 하나로 이어 붙인다.
            if let Value::Str(text) = &mut value {
                if !v.starts_with(['"', '\'', '[', '{']) {
                    while *i < lines.len() {
                        let next = lines[*i];
                        let t = next.trim();
                        if t.is_empty() || indent_of(next) <= ind || t.starts_with('#') || t.starts_with("- ") || t.contains(": ") || t.ends_with(':') {
                            break;
                        }
                        text.push(' ');
                        text.push_str(strip_comment(t));
                        *i += 1;
                    }
                }
            }
            out.push((key, value));
            continue;
        }
        // 값이 비어 있으면 다음 줄들이 리스트이거나 중첩 맵이다.
        let mut j = *i;
        while j < lines.len() && is_skippable(lines[j]) {
            j += 1;
        }
        if j < lines.len() {
            let child_ind = indent_of(lines[j]);
            let child = lines[j].trim();
            if child.starts_with("- ") || child == "-" {
                if child_ind >= ind {
                    *i = j;
                    out.push((key, Value::List(parse_list(lines, i, child_ind))));
                    continue;
                }
            } else if child_ind > ind {
                *i = j;
                out.push((key, Value::Map(parse_map(lines, i, child_ind))));
                continue;
            }
        }
        out.push((key, Value::Str(String::new())));
    }
    out
}

/// `>`·`|`(뒤에 `-`·`+`·숫자, 주석이 붙을 수 있다)면 여러 줄 값의 시작이다. `>`(접어 이음)이면 `Some(true)`.
fn block_scalar_style(v: &str) -> Option<bool> {
    let head = v.split(" #").next().unwrap_or(v).trim_end();
    let folded = match head.chars().next()? {
        '>' => true,
        '|' => false,
        _ => return None,
    };
    head[1..].chars().all(|c| c == '-' || c == '+' || c.is_ascii_digit()).then_some(folded)
}

/// 여러 줄 값의 본문: 키보다 더 들여쓴 줄(사이의 빈 줄 포함)을 모은다. 접어 이음이면 줄을 공백으로, 빈 줄은 줄바꿈으로 잇는다.
fn block_scalar(lines: &[&str], i: &mut usize, key_indent: usize, folded: bool) -> String {
    let mut body: Vec<&str> = Vec::new();
    let mut base: Option<usize> = None;
    while *i < lines.len() {
        let line = lines[*i];
        if line.trim().is_empty() {
            body.push("");
            *i += 1;
            continue;
        }
        let ind = indent_of(line);
        if ind <= key_indent {
            break;
        }
        let base = *base.get_or_insert(ind);
        body.push(line.get(base.min(ind)..).unwrap_or(line.trim_start()));
        *i += 1;
    }
    while body.last() == Some(&"") {
        body.pop();
    }
    if !folded {
        return body.join("\n");
    }
    let mut out = String::new();
    for part in body {
        if part.is_empty() {
            out.push('\n');
        } else {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push(' ');
            }
            out.push_str(part);
        }
    }
    out
}

fn parse_list(lines: &[&str], i: &mut usize, indent: usize) -> Vec<String> {
    let mut out = Vec::new();
    while *i < lines.len() {
        let line = lines[*i];
        if is_skippable(line) {
            *i += 1;
            continue;
        }
        if indent_of(line) != indent {
            break;
        }
        let t = line.trim();
        let Some(item) = t.strip_prefix('-') else { break };
        let item = item.trim();
        if !item.is_empty() {
            out.push(unquote(item).to_string());
        }
        *i += 1;
    }
    out
}

fn parse_inline(v: &str) -> Value {
    if let Some(inner) = v.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        let items = split_top_level_commas(inner)
            .into_iter()
            .map(|s| unquote(s.trim()).to_string())
            .filter(|s| !s.is_empty())
            .collect();
        return Value::List(items);
    }
    Value::Str(unquote(strip_comment(v)).to_string())
}

/// 따옴표 밖의 ` #` 이후는 주석.
fn strip_comment(v: &str) -> &str {
    if v.starts_with('"') || v.starts_with('\'') {
        return v;
    }
    match v.find(" #") {
        Some(p) => v[..p].trim_end(),
        None => v,
    }
}

/// `{a,b}` 같은 글로브 중괄호 안의 쉼표는 나누지 않는다.
fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut start = 0;
    let mut escaped = false;
    for (idx, c) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match (quote, c) {
            (Some('"'), '\\') => escaped = true,
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '{' | '[') => depth += 1,
            (None, '}' | ']') => depth -= 1,
            (None, ',') if depth == 0 => {
                out.push(&s[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

/// 따옴표를 벗기고 이스케이프를 푼다. `"…"`는 `\\` `\"` `\n` `\t`, `'…'`는 `''`.
fn unquote(s: &str) -> String {
    let b = s.as_bytes();
    if b.len() >= 2 && b[0] == b'"' && b[b.len() - 1] == b'"' {
        let mut out = String::new();
        let mut chars = s[1..s.len() - 1].chars();
        while let Some(c) = chars.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(o) => out.push(o),
                None => out.push('\\'),
            }
        }
        out
    } else if b.len() >= 2 && b[0] == b'\'' && b[b.len() - 1] == b'\'' {
        s[1..s.len() - 1].replace("''", "'")
    } else {
        s.to_string()
    }
}

/// frontmatter에 쓸 수 있게 값을 따옴표로 감싸야 하는지 판단해 직렬화한다.
pub fn yaml_scalar(s: &str) -> String {
    let needs_quote = s.is_empty()
        || s.contains(": ")
        || s.contains(" #")
        || s.starts_with(['-', '[', '{', '"', '\'', '&', '*', '!', '|', '>', '%', '@', '`', '#'])
        || s.ends_with(':')
        || s != s.trim()
        || s.chars().any(char::is_control);
    if needs_quote {
        let mut out = String::from("\"");
        for c in s.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '"' => out.push_str("\\\""),
                '\n' => out.push_str("\\n"),
                '\t' => out.push_str("\\t"),
                '\r' => {}
                c if c.is_control() => out.push(' '),
                c => out.push(c),
            }
        }
        out.push('"');
        out
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn 여러_줄_값을_읽는다() {
        let fm = super::parse_block("name: 이름\ndescription: >\n  첫 줄\n  둘째 줄\nbody: |\n  가\n  나: 다\nplain: 하나\n  둘\ntype: user\n");
        let get = |k: &str| fm.entries.iter().find(|(key, _)| key == k).map(|(_, v)| v.clone());
        assert_eq!(get("description"), Some(super::Value::Str("첫 줄 둘째 줄".into())));
        assert_eq!(get("body"), Some(super::Value::Str("가\n나: 다".into())));
        assert_eq!(get("plain"), Some(super::Value::Str("하나 둘".into())));
        assert_eq!(get("type"), Some(super::Value::Str("user".into())));
    }

    use super::*;

    #[test]
    fn parses_memory_frontmatter_with_nested_metadata() {
        let text = "---\nname: user-role\ndescription: 백엔드 개발자, Rust 선호\nmetadata:\n  type: user\n---\n\n본문\n";
        let fm = parse(text).unwrap();
        assert_eq!(fm.get_str("name"), Some("user-role"));
        assert_eq!(fm.get_str("description"), Some("백엔드 개발자, Rust 선호"));
        assert_eq!(fm.get_str_path(&["metadata", "type"]), Some("user"));
        let (_, body, line) = split(text);
        assert_eq!(body, "\n본문\n");
        assert_eq!(line, 6);
    }

    #[test]
    fn parses_top_level_type_and_lists() {
        let text = "---\ntype: feedback\npaths:\n  - \"src/**/*.rs\"\n  - tests/*.rs\n---\nx";
        let fm = parse(text).unwrap();
        assert_eq!(fm.get_str("type"), Some("feedback"));
        assert_eq!(fm.get_list("paths").unwrap(), vec!["src/**/*.rs", "tests/*.rs"]);
    }

    #[test]
    fn parses_inline_list_keeping_brace_commas() {
        let fm = parse("---\npaths: [\"src/{a,b}/*.ts\", lib/**]\n---\n").unwrap();
        assert_eq!(fm.get_list("paths").unwrap(), vec!["src/{a,b}/*.ts", "lib/**"]);
    }

    #[test]
    fn no_frontmatter() {
        assert!(parse("# 제목\n---\n").is_none());
        assert!(parse("---\nunterminated").is_none());
    }

    #[test]
    fn yaml_scalar_quotes_when_needed() {
        assert_eq!(yaml_scalar("plain words"), "plain words");
        assert_eq!(yaml_scalar("a: b"), "\"a: b\"");
        assert_eq!(yaml_scalar("say \"hi\": now"), "\"say \\\"hi\\\": now\"");
    }

    #[test]
    fn quoted_values_round_trip() {
        for v in ["say \"hi\": now", r"C:\x: y", "- dash", "it's: ok", "첫 줄\n둘째 줄", "탭\t값"] {
            let fm = parse(&format!("---\ndescription: {}\n---\n", yaml_scalar(v))).unwrap();
            assert_eq!(fm.get_str("description"), Some(v), "{v}");
        }
        let fm = parse("---\na: 'it''s'\nb: [\"x\\\"y\", 'z']\n---\n").unwrap();
        assert_eq!(fm.get_str("a"), Some("it's"));
        assert_eq!(fm.get_list("b"), Some(vec!["x\"y".to_string(), "z".to_string()]));
    }
}
