//! 지시 문장과 링크 점검 (AgentLint·claude-memory-lint·memvet에서 가져온 규칙).
//!
//! - 막연한 지시: "깔끔한 코드", "follow best practices"처럼 기준이 없는 줄
//! - 강조 과다: IMPORTANT·반드시가 너무 잦으면 무엇이 중요한지 흐려진다
//! - 자리표시자: `{{이름}}`, `TODO:` 같은 /init·템플릿 잔재
//! - 개인 경로: 팀이 공유하는 파일 안의 `C:\Users\나\…`, `/home/나/…`
//! - 링크: 없는 파일을 가리키는 `[글](경로)`, 없는 제목을 가리키는 `#앵커`
//! - 색인 본문: MEMORY.md에 링크가 아닌 본문이 많이 섞임

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

use crate::audit::{Finding, Severity, finding};
use crate::fsutil::Texts;
use crate::markdown::Doc;

// 점검은 모두 문서 module의 산문 줄만 본다: frontmatter·코드 블록·블록 주석 안은 Claude가 지시로 읽지 않는다.

// ───────────────────────── 막연한 지시 ─────────────────────────

const VAGUE: &[&str] = &[
    "be helpful",
    "be accurate",
    "be careful",
    "clean code",
    "best practice",
    "good code",
    "readable code",
    "high quality code",
    "high-quality code",
    "maintainable code",
    "think step by step",
    "깔끔한 코드",
    "깨끗한 코드",
    "좋은 코드",
    "모범 사례",
    "베스트 프랙티스",
    "가독성 좋은",
    "가독성 있게",
    "꼼꼼하게",
    "신중하게",
    "정확하게 답",
    "품질 높은 코드",
    "고품질 코드",
    "유지보수하기 좋은",
];

/// 한 줄 전체가 기준 없는 지시인가: 짧고, 막연한 표현이 있고, 숫자·코드 같은 구체적 기준이 없다.
fn is_vague(line: &str) -> bool {
    let body = line.trim().trim_start_matches(['-', '*', '+', '>', ' ']).trim();
    if body.is_empty() || body.starts_with('#') || body.chars().count() > 50 || body.contains('`') || body.chars().any(|c| c.is_ascii_digit()) {
        return false;
    }
    let low = body.to_lowercase();
    VAGUE.iter().any(|p| low.contains(p))
}

// ───────────────────────── 강조 과다 ─────────────────────────

static EMPHASIS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(IMPORTANT|MUST|NEVER|ALWAYS|CRITICAL)\b|반드시|절대로?\s|\*\*중요\*\*").unwrap());
/// 이 횟수 이상이고 10줄에 한 번보다 잦으면 알린다.
const EMPHASIS_MIN: usize = 8;

// ───────────────────────── 자리표시자 ─────────────────────────

static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\{\{[^{}\n]{1,40}\}\}|^\s*(?:[-*+]\s+)?(?:TODO|TBD|FIXME)\b:?|<(?:your|my|project|프로젝트|여기에)[^<>\n]{0,30}>").unwrap()
});

// ───────────────────────── 개인 경로 ─────────────────────────

static PERSONAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\b[a-z]:[\\/]+users[\\/]+([^\\/\s`'"<>]+)|/Users/([^/\s`'"<>]+)|/home/([^/\s`'"<>]+)"#).unwrap());
/// 예시로 흔히 쓰는 이름은 개인 경로로 보지 않는다.
const PLACEHOLDER_USERS: &[&str] = &["user", "username", "you", "me", "name", "$user", "%username%", "<user>", "your-name", "yourname", "someone", "public", "shared", "default"];

// ───────────────────────── 링크 ─────────────────────────

/// GitHub식 제목 앵커: 소문자, 글자·숫자·`-`·`_`만 남기고 공백은 `-`.
pub fn heading_anchor(title: &str) -> String {
    title
        .trim()
        .to_lowercase()
        .chars()
        .filter_map(|c| match c {
            ' ' => Some('-'),
            c if c.is_alphanumeric() || c == '-' || c == '_' => Some(c),
            _ => None,
        })
        .collect()
}

fn anchors_of(text: &str) -> Vec<String> {
    Doc::new(text)
        .prose()
        .filter_map(|l| {
            let t = l.text.trim_start();
            let h = t.trim_start_matches('#');
            (t.starts_with('#') && h.starts_with(' ')).then(|| heading_anchor(h))
        })
        .collect()
}

/// 링크 대상에서 경로와 앵커를 꺼낸다. 웹 주소·메일·절대 URL은 `None`.
fn split_target(raw: &str) -> Option<(String, Option<String>)> {
    let t = raw.trim();
    let t = t.strip_prefix('<').and_then(|x| x.split_once('>')).map(|(a, _)| a).unwrap_or_else(|| t.split_whitespace().next().unwrap_or(""));
    if t.is_empty() || t.contains("://") || t.starts_with("mailto:") || t.starts_with("data:") {
        return None;
    }
    let (p, a) = match t.split_once('#') {
        Some((p, a)) => (p, Some(a.to_string()).filter(|a| !a.is_empty())),
        None => (t, None),
    };
    Some((crate::markdown::percent_decode(p), a.map(|a| crate::markdown::percent_decode(&a))))
}

// ───────────────────────── 점검 ─────────────────────────

/// 지시 파일 한 개. `shared`면 팀이 함께 쓰는 파일(개인 경로 점검).
pub(crate) fn check_instruction(path: &Path, text: &str, shared: bool, texts: &Texts, out: &mut Vec<Finding>) {
    let doc = Doc::new(text);
    let mut prose = 0;
    let mut emphasis = 0;
    for l in doc.prose() {
        prose += 1;
        let plain = l.without_code();
        if is_vague(l.text) {
            out.push(finding(
                Severity::Info,
                "vague-rule",
                path,
                Some(l.no),
                format!("`{}` — 기준이 없는 지시입니다. Claude는 이미 그렇게 하려 하므로 토큰만 차지합니다. 숫자·명령·예시로 구체적으로 쓰거나 삭제하세요.", l.text.trim().trim_start_matches(['-', '*', '+', ' '])),
            ));
        }
        emphasis += EMPHASIS.find_iter(&plain).count();
        if let Some(m) = PLACEHOLDER.find(l.text) {
            out.push(finding(Severity::Warn, "placeholder", path, Some(l.no), format!("채우지 않은 자리표시자 `{}` — Claude가 글자 그대로 읽습니다. 채우거나 삭제하세요.", m.as_str().trim())));
        }
        if shared && let Some(c) = PERSONAL.captures(l.text) {
            let user = c.iter().skip(1).flatten().next().map(|m| m.as_str().to_lowercase()).unwrap_or_default();
            if !PLACEHOLDER_USERS.contains(&user.as_str()) {
                out.push(finding(
                    Severity::Warn,
                    "personal-path",
                    path,
                    Some(l.no),
                    format!("팀이 함께 쓰는 파일에 개인 경로 `{}` — 다른 사람 컴퓨터에는 없습니다. 상대 경로로 쓰거나 CLAUDE.local.md로 옮기세요.", c.get(0).map_or("", |m| m.as_str())),
                ));
            }
        }
    }
    if emphasis >= EMPHASIS_MIN && emphasis * 10 > prose {
        out.push(finding(
            Severity::Info,
            "emphasis-heavy",
            path,
            None,
            format!("강조 표현(IMPORTANT·MUST·반드시 등)이 {emphasis}번 나옵니다. 모두 강조하면 무엇이 중요한지 흐려지니, 정말 어기면 안 되는 몇 가지에만 쓰세요."),
        ));
    }
    check_links(path, text, texts, out);
}

/// 로컬 파일을 가리키는 Markdown 링크가 살아 있는가. 앵커(`#제목`)가 있으면 그 제목도 확인한다.
/// 링크한 파일의 본문은 `texts`에서 얻는다.
pub(crate) fn check_links(path: &Path, text: &str, texts: &Texts, out: &mut Vec<Finding>) {
    let base = path.parent().unwrap_or(Path::new("."));
    for l in Doc::new(text).prose() {
        let n = l.no;
        for link in l.links() {
            let Some((rel, anchor)) = split_target(link.target) else { continue };
            let fetched;
            let (target_text, target) = if rel.is_empty() {
                (Some(text), path.to_path_buf())
            } else {
                let t = base.join(&rel);
                if !t.exists() {
                    out.push(finding(Severity::Warn, "link-missing", path, Some(n), format!("링크 `{rel}` — 가리키는 파일이 없습니다")));
                    continue;
                }
                let is_md = t.extension().is_some_and(|e| e.eq_ignore_ascii_case("md"));
                fetched = if is_md && anchor.is_some() { texts.get(&t) } else { None };
                (fetched.as_deref(), t)
            };
            if let (Some(a), Some(tt)) = (&anchor, target_text)
                && !anchors_of(tt).iter().any(|h| h == &a.to_lowercase())
            {
                let name = target.file_name().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
                out.push(finding(Severity::Info, "link-anchor", path, Some(n), format!("링크 `{rel}#{a}` — {name}에 해당 제목이 없습니다")));
            }
        }
    }
}

/// MEMORY.md에 링크가 아닌 본문이 몇 줄 있나. 많으면 매 세션 읽히는 한도를 본문이 차지한다.
pub const INDEX_PROSE_MAX: usize = 10;

pub fn check_index_prose(path: &Path, text: &str, out: &mut Vec<Finding>) {
    let mut first = None;
    let mut n = 0;
    for l in Doc::new(text).prose() {
        let t = l.text.trim();
        if t.is_empty() || t.starts_with('#') || t == "---" || t.contains("](") {
            continue;
        }
        n += 1;
        first.get_or_insert(l.no);
    }
    if n > INDEX_PROSE_MAX {
        out.push(finding(
            Severity::Info,
            "index-prose",
            path,
            first,
            format!("MEMORY.md에 링크가 아닌 본문이 {n}줄 있습니다. 색인은 매 세션 앞부분이 읽히므로, 내용은 메모리 파일로 옮기고 한 줄 링크만 남기세요."),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn codes(text: &str, shared: bool) -> Vec<(String, Option<usize>)> {
        let mut out = Vec::new();
        check_instruction(Path::new("/nowhere/CLAUDE.md"), text, shared, &Texts::default(), &mut out);
        out.into_iter().map(|f| (f.code.to_string(), f.line)).collect()
    }

    #[test]
    fn vague_rules() {
        assert!(is_vague("- 깔끔한 코드를 작성한다"));
        assert!(is_vague("* Follow best practices."));
        assert!(!is_vague("- 함수는 40줄 이하로, 깔끔한 코드 유지"), "숫자 기준이 있으면 구체적");
        assert!(!is_vague("- `cargo clippy`가 통과하는 깔끔한 코드"));
        assert!(!is_vague("## 좋은 코드란"));
    }

    #[test]
    fn placeholders_and_personal_paths() {
        let text = "# {{project_name}}\n- TODO: 빌드 명령 적기\n- 로그는 C:\\Users\\alice\\logs 에\n- 예: /home/user/app\n```\nTODO in code is fine\n```\n- 이 TODO 주석 규칙은 내용\n";
        let got = codes(text, true);
        assert!(got.contains(&("placeholder".into(), Some(1))));
        assert!(got.contains(&("placeholder".into(), Some(2))));
        assert!(got.contains(&("personal-path".into(), Some(3))));
        assert!(!got.iter().any(|(c, l)| c == "personal-path" && *l == Some(4)), "user는 예시 이름");
        assert!(!got.iter().any(|(_, l)| matches!(l, Some(6) | Some(8))));
        assert!(!codes(text, false).iter().any(|(c, _)| c == "personal-path"), "개인 파일은 괜찮다");
    }

    #[test]
    fn emphasis_density() {
        let heavy: String = (0..9).map(|i| format!("- IMPORTANT: 규칙 {i}\n")).collect();
        assert!(codes(&heavy, false).iter().any(|(c, _)| c == "emphasis-heavy"));
        let light = format!("- NEVER push to main\n{}", "- 평범한 줄\n".repeat(30));
        assert!(!codes(&light, false).iter().any(|(c, _)| c == "emphasis-heavy"));
    }

    #[test]
    fn links_and_anchors() {
        let dir = std::env::temp_dir().join(format!("lorellin-links-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("docs")).unwrap();
        fs::write(dir.join("docs/setup.md"), "# 설치\n## Install Steps\n").unwrap();
        fs::write(dir.join("docs/설치.md"), "x").unwrap();
        // 퍼센트 인코딩한 한글 경로(docs/설치.md)와 앵커(#빠른-시작)도 풀어서 확인한다
        let text = "## 빠른 시작\n[설치](docs/setup.md#install-steps) [없음](docs/gone.md) [앵커](docs/setup.md#nope)\n[웹](https://x.y/a.md) [위로](#빠른-시작) [틀림](#없는-제목)\n`[코드](nope.md)`\n[인코딩](docs/%EC%84%A4%EC%B9%98.md) [인코딩 앵커](#%EB%B9%A0%EB%A5%B8-%EC%8B%9C%EC%9E%91)\n";
        let mut out = Vec::new();
        check_links(&dir.join("CLAUDE.md"), text, &Texts::default(), &mut out);
        let msgs: Vec<String> = out.iter().map(|f| format!("{}:{}", f.code, f.message)).collect();
        assert_eq!(msgs.len(), 3, "{msgs:?}");
        assert!(msgs[0].starts_with("link-missing") && msgs[0].contains("docs/gone.md"));
        assert!(msgs[1].starts_with("link-anchor") && msgs[1].contains("#nope"));
        assert!(msgs[2].starts_with("link-anchor") && msgs[2].contains("#없는-제목"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn block_comment_lines_get_no_wording_findings() {
        let text = "<!--\n- 깔끔한 코드를 작성한다\n- TODO: 나중에\n-->\n- 깔끔한 코드를 작성한다\n";
        let got = codes(text, false);
        assert!(!got.iter().any(|(_, l)| matches!(l, Some(1..=4))), "주석 안 줄은 Claude가 보지 않는다: {got:?}");
        assert!(got.contains(&("vague-rule".into(), Some(5))), "주석 밖의 같은 줄은 경고: {got:?}");
    }

    #[test]
    fn rule_frontmatter_gets_no_wording_findings() {
        let text = "---\ndescription: 깔끔한 코드\nname: {{이름}}\n---\n- 깔끔한 코드를 작성한다\n";
        let got = codes(text, false);
        assert!(!got.iter().any(|(_, l)| matches!(l, Some(1..=4))), "frontmatter는 지시 본문이 아니다: {got:?}");
        assert!(got.contains(&("vague-rule".into(), Some(5))), "줄 번호는 frontmatter를 포함한 파일 기준: {got:?}");
    }

    #[test]
    fn links_in_block_comments_and_inline_code_are_not_checked() {
        let dir = std::env::temp_dir().join(format!("lorellin-links-comment-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let text = "<!-- [없음](gone.md) -->\n<!--\n[없음](gone2.md)\n-->\n`[코드](gone3.md)` ``[이중 `코드`](gone4.md)``\n[진짜](gone5.md)\n";
        let mut out = Vec::new();
        check_links(&dir.join("CLAUDE.md"), text, &Texts::default(), &mut out);
        let got: Vec<(String, Option<usize>)> = out.into_iter().map(|f| (f.code.to_string(), f.line)).collect();
        assert_eq!(got, vec![("link-missing".to_string(), Some(6))], "주석·인라인 코드 안의 링크 모양은 링크가 아니다");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn index_prose() {
        let mut out = Vec::new();
        let ok = "# 메모\n- [a](a.md) — 설명\n\n<!-- c -->\n";
        check_index_prose(Path::new("MEMORY.md"), ok, &mut out);
        assert!(out.is_empty());
        let bad = format!("# 메모\n- [a](a.md)\n{}", "본문 문장입니다\n".repeat(11));
        check_index_prose(Path::new("MEMORY.md"), &bad, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].line, Some(3));
    }
}
