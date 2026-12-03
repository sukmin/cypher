//! 모든 메모리 파일(CLAUDE.md 계층, 규칙, 자동 메모리) 내용 검색.

use std::path::PathBuf;

use crate::discover::{Kind, Snapshot};
use crate::fsutil;

#[derive(Debug, Clone)]
pub struct Hit {
    pub kind: Kind,
    pub path: PathBuf,
    /// 1부터. 0이면 파일 이름이 맞은 것.
    pub line: usize,
    pub text: String,
    /// `text` 안에서 맞은 부분의 바이트 범위
    pub span: (usize, usize),
}

pub const MAX_HITS: usize = 500;

/// 대소문자를 무시하고(옵션) 줄 단위로 찾는다. 공백으로 나눈 여러 단어는 모두 들어 있는 줄만.
pub fn search(snap: &Snapshot, query: &str, case_sensitive: bool) -> Vec<Hit> {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(|t| if case_sensitive { t.to_string() } else { t.to_lowercase() })
        .collect();
    if terms.is_empty() {
        return Vec::new();
    }
    let norm = |s: &str| if case_sensitive { s.to_string() } else { s.to_lowercase() };
    let mut out = Vec::new();
    for e in snap.entries.iter().filter(|e| e.exists) {
        let name = e.file_name();
        let lname = norm(&name);
        if terms.iter().all(|t| lname.contains(t.as_str())) {
            let span = find_span(&name, &terms[0], case_sensitive);
            out.push(Hit { kind: e.kind, path: e.path.clone(), line: 0, text: name.clone(), span });
        }
        let Ok((text, _)) = fsutil::read_text(&e.path) else { continue };
        for (i, line) in text.lines().enumerate() {
            let l = norm(line);
            if terms.iter().all(|t| l.contains(t.as_str())) {
                let span = find_span(line, &terms[0], case_sensitive);
                out.push(Hit { kind: e.kind, path: e.path.clone(), line: i + 1, text: line.to_string(), span });
                if out.len() >= MAX_HITS {
                    return out;
                }
            }
        }
    }
    out
}

/// 원문에서 `term`이 나타나는 바이트 범위.
/// 대소문자를 무시할 때는 원문을 통째로 소문자로 바꿔 찾은 뒤 원래 위치로 되돌린다.
/// (`İ`처럼 소문자가 되면 길이가 달라지는 글자가 있어도 찾기와 강조 위치가 어긋나지 않는다.)
fn find_span(text: &str, term: &str, case_sensitive: bool) -> (usize, usize) {
    if case_sensitive {
        return text.find(term).map(|s| (s, s + term.len())).unwrap_or((0, 0));
    }
    // lower의 바이트마다 원문에서 그 글자가 시작하는 위치
    let mut lower = String::with_capacity(text.len());
    let mut origin = Vec::with_capacity(text.len() + 1);
    for (o, ch) in text.char_indices() {
        for lc in ch.to_lowercase() {
            let before = lower.len();
            lower.push(lc);
            origin.extend(std::iter::repeat_n(o, lower.len() - before));
        }
    }
    origin.push(text.len());
    let term = term.to_lowercase();
    let Some(s) = lower.find(&term) else { return (0, 0) };
    let start = origin[s];
    let mut end = origin[s + term.len()];
    if end <= start {
        // 한 글자가 펼쳐진 소문자의 앞부분만 맞은 경우: 그 글자 전체를 강조
        end = start + text[start..].chars().next().map_or(0, char::len_utf8);
    }
    (start, end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discover::discover;
    use crate::locations::Locations;
    use std::fs;

    #[test]
    fn highlight_survives_length_changing_lowercase() {
        let text = "여행지: İstanbul 그리고 Seoul";
        let (s, e) = find_span(text, "i\u{307}stanbul", false);
        assert_eq!(&text[s..e], "İstanbul");
        let (s, e) = find_span(text, "SEOUL", false);
        assert_eq!(&text[s..e], "Seoul");
    }

    #[test]
    fn finds_all_terms_case_insensitively() {
        let tmp = crate::paths::absolutize(&std::env::temp_dir()).join(format!("lorellin-search-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("p")).unwrap();
        fs::create_dir_all(tmp.join("m")).unwrap();
        fs::write(tmp.join("p/CLAUDE.md"), "# 규칙\n통합 테스트는 실제 DB\nUse Postgres DB\n").unwrap();
        fs::write(tmp.join("m/db-notes.md"), "---\nname: db\n---\npostgres 16 사용\n").unwrap();
        let s = discover(&Locations::at(&tmp.join("loc")), &tmp.join("p"), Some(&tmp.join("m")));

        let hits = search(&s, "postgres", false);
        assert_eq!(hits.len(), 2);
        let h = &hits[0];
        assert_eq!(&h.text[h.span.0..h.span.1], "Postgres");

        assert_eq!(search(&s, "테스트 DB", false).len(), 1);
        assert_eq!(search(&s, "Postgres", true).len(), 1);
        assert!(search(&s, "db-notes", false).iter().any(|h| h.line == 0));
        assert!(search(&s, "  ", false).is_empty());
        let _ = fs::remove_dir_all(&tmp);
    }
}
