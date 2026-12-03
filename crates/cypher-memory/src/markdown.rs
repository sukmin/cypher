//! Markdown 문서 한 개를 "Claude가 실제로 보는 것" 기준으로 한 번 분류한다.
//!
//! 파일을 읽지 않는 순수 module이다. 본문 문자열을 받아 빌려 쓴다.

use std::sync::LazyLock;

use regex::Regex;

/// 줄 하나의 분류.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    /// 문서 첫 줄 `---`부터 닫는 `---`까지 (`frontmatter::split` 규칙).
    Frontmatter,
    /// 코드 울타리의 여는 줄·닫는 줄.
    Fence,
    /// 코드 울타리 안의 줄.
    Code,
    /// 블록 HTML 주석 줄. Claude Code가 지우고 읽는다.
    Comment,
    /// 그 밖의 모든 줄 (빈 줄 포함).
    Prose,
}

/// 분류된 줄 하나.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line<'a> {
    /// 파일 기준 1부터 세는 줄 번호
    pub no: usize,
    pub kind: LineKind,
    /// 줄 끝 문자(`\n`, `\r\n`)를 뺀 원문
    pub text: &'a str,
}

/// 줄 안의 인라인 코드 조각 하나.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodeSpan<'a> {
    /// 여는 백틱부터 닫는 백틱까지의 바이트 범위 (`Line::text` 기준)
    pub start: usize,
    pub end: usize,
    /// 백틱 안의 코드. 양끝이 모두 공백이면 하나씩 뺀다 (CommonMark).
    pub code: &'a str,
}

impl<'a> Line<'a> {
    /// frontmatter를 여닫는 `---` 줄인가. frontmatter는 처음 닫는 `---`에서 끝나므로 그 안의 `---` 줄은 여는 줄과 닫는 줄뿐이다.
    pub fn is_frontmatter_delimiter(&self) -> bool {
        self.kind == LineKind::Frontmatter && self.text.trim_start_matches('\u{feff}').trim_end() == "---"
    }

    /// 이 줄의 인라인 코드 조각. CommonMark처럼 같은 길이의 백틱 묶음끼리 짝짓고,
    /// 짝이 없는 백틱 묶음과 `\`로 이스케이프한 백틱은 글자로 본다. 줄을 넘는 인라인 코드는 다루지 않는다.
    pub fn code_spans(&self) -> Vec<CodeSpan<'a>> {
        let t = self.text;
        let b = t.as_bytes();
        let run_at = |i: usize| b[i..].iter().take_while(|&&c| c == b'`').count();
        let mut out = Vec::new();
        let mut i = 0;
        while i < b.len() {
            match b[i] {
                b'\\' if b.get(i + 1).is_some_and(u8::is_ascii_punctuation) => i += 2,
                b'`' => {
                    let n = run_at(i);
                    let mut j = i + n;
                    let mut close = None;
                    while j < b.len() {
                        if b[j] == b'`' {
                            let m = run_at(j);
                            if m == n {
                                close = Some(j);
                                break;
                            }
                            j += m;
                        } else {
                            j += 1;
                        }
                    }
                    match close {
                        Some(j) => {
                            let raw = &t[i + n..j];
                            let strip = raw.len() >= 2 && raw.starts_with(' ') && raw.ends_with(' ') && !raw.bytes().all(|c| c == b' ');
                            let code = if strip { &raw[1..raw.len() - 1] } else { raw };
                            out.push(CodeSpan { start: i, end: j + n, code });
                            i = j + n;
                        }
                        None => i += n,
                    }
                }
                _ => i += 1,
            }
        }
        out
    }

    /// 인라인 코드 조각(백틱 포함)을 같은 바이트 길이의 공백으로 지운 줄. 바이트 위치가 원문과 같다.
    pub fn without_code(&self) -> String {
        let mut out = String::with_capacity(self.text.len());
        let mut at = 0;
        for s in self.code_spans() {
            out.push_str(&self.text[at..s.start]);
            out.extend(std::iter::repeat_n(' ', s.end - s.start));
            at = s.end;
        }
        out.push_str(&self.text[at..]);
        out
    }
}

/// 줄 안의 Markdown 링크 하나 (`[글](대상)`, `![글](대상)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Link<'a> {
    /// `[`(그림이면 `!`)부터 `)`까지의 바이트 범위 (`Line::text` 기준)
    pub start: usize,
    pub end: usize,
    /// `[…]` 안의 글
    pub title: &'a str,
    /// 괄호 안의 원문 (`docs/a.md#제목`, `<my note.md>` 같은). 꺾쇠·앵커·제목 해석은 호출 쪽이 한다.
    pub target: &'a str,
    /// `![…](…)` 그림 링크인가
    pub image: bool,
}

impl<'a> Line<'a> {
    /// 인라인 코드 밖의 링크. 글 부분에 인라인 코드가 있어도(`` [`a.rs`](a.rs) ``) 링크지만,
    /// 링크 전체가 코드 안이거나 대상이 코드와 겹치면 링크가 아니다. 대상이 빈 `[글]()`은 링크로 보지 않는다.
    ///
    /// 링크 찾기 규칙 (CommonMark처럼): 글은 `](`의 `]`와 짝이 맞는 `[`에서 시작하므로 `[a] · [x](x.md)`는
    /// `[x](x.md)`만, `[a [b] c](x.md)`는 글이 `a [b] c`인 링크 하나이고, 짝이 없는 `[a] 더](x.md)`는 링크가 아니다.
    /// 대상이 `<…>`이면 그 안의 `)`는 끝으로 보지 않고, `>` 뒤에는 제목(`"…"`, `'…'`, `(…)`)과 `)`만 올 수 있다.
    /// 그렇게 닫히지 않는 `<…>` 대상은 링크가 아니다 (뒤의 링크를 삼키지 않는다).
    pub fn links(&self) -> Vec<Link<'a>> {
        let spans = self.code_spans();
        let plain = self.without_code();
        let mut out = Vec::new();
        let mut pos = 0;
        while let Some(rel) = plain[pos..].find("](") {
            let mid = pos + rel;
            let dest_start = mid + 2;
            let Some(open) = balancing_open(&plain[pos..mid]).map(|i| pos + i) else {
                pos = dest_start;
                continue;
            };
            let rest = &plain[dest_start..];
            let lead = rest.len() - rest.trim_start().len();
            let close = if rest[lead..].starts_with('<') {
                match angle_dest_close(&rest[lead..]) {
                    Some(i) => dest_start + lead + i,
                    None => {
                        pos = dest_start;
                        continue;
                    }
                }
            } else {
                let Some(i) = rest.find(')') else { break };
                dest_start + i
            };
            pos = close + 1;
            let overlaps = spans.iter().any(|s| s.start < close && dest_start < s.end);
            if close == dest_start || overlaps {
                continue;
            }
            let image = plain[..open].ends_with('!');
            out.push(Link {
                start: if image { open - 1 } else { open },
                end: close + 1,
                title: &self.text[open + 1..mid],
                target: &self.text[dest_start..close],
                image,
            });
        }
        out
    }
}

/// 링크 글의 `]` 바로 앞까지인 `before`에서, 그 `]`와 짝이 맞는 `[`의 위치. 사이의 `[…]`는 짝을 맞춰 건너뛴다.
fn balancing_open(before: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (i, b) in before.bytes().enumerate().rev() {
        match b {
            b']' => depth += 1,
            b'[' if depth == 0 => return Some(i),
            b'[' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// `<`로 시작하는 링크 대상에서 링크를 닫는 `)`의 위치. `>`로 닫힌 뒤 공백, 제목(`"…"`, `'…'`, `(…)`), 공백, `)` 순이어야 하고,
/// 그렇지 않으면(`>`가 없거나 사이에 `<`가 있거나 `>` 뒤에 다른 글자가 오면) `None`.
fn angle_dest_close(dest: &str) -> Option<usize> {
    let b = dest.as_bytes();
    // `\`는 다음 글자를 글자 그대로 둔다
    let after = |open: usize, close: u8| -> Option<usize> {
        let mut i = open + 1;
        loop {
            match *b.get(i)? {
                c if c == close => return Some(i + 1),
                b'\\' => i += 2,
                c if c == b'<' && close == b'>' => return None,
                _ => i += 1,
            }
        }
    };
    let skip_ws = |mut i: usize| {
        while b.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        i
    };
    let end = after(0, b'>')?;
    let mut i = skip_ws(end);
    if i > end && matches!(b.get(i), Some(b'"' | b'\'' | b'(')) {
        let close = if b[i] == b'(' { b')' } else { b[i] };
        i = skip_ws(after(i, close)?);
    }
    (b.get(i) == Some(&b')')).then_some(i)
}

/// `%20` 같은 퍼센트 인코딩을 푼다. 올바르지 않은 `%`는 글자 그대로 둔다.
pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 분류된 문서.
#[derive(Debug, Clone)]
pub struct Doc<'a> {
    lines: Vec<Line<'a>>,
}

impl<'a> Doc<'a> {
    pub fn new(text: &'a str) -> Doc<'a> {
        let (_, _, fm_lines) = split_frontmatter(text);
        let mut fences = Fences::default();
        let mut in_comment = false;
        let lines = text
            .lines()
            .enumerate()
            .map(|(idx, line)| {
                let kind = if idx < fm_lines {
                    LineKind::Frontmatter
                } else if in_comment {
                    in_comment = !line.contains("-->");
                    LineKind::Comment
                } else if fences.step(line) {
                    LineKind::Fence
                } else if fences.inside() {
                    LineKind::Code
                } else if let Some(rest) = line.trim_start().strip_prefix("<!--") {
                    in_comment = !rest.contains("-->");
                    LineKind::Comment
                } else {
                    LineKind::Prose
                };
                Line { no: idx + 1, kind, text: line }
            })
            .collect();
        Doc { lines }
    }

    /// 모든 줄과 분류. `text.lines()`·`text.split_inclusive('\n')`와 같은 순서·개수다.
    pub fn lines(&self) -> &[Line<'a>] {
        &self.lines
    }

    /// 산문 줄만: frontmatter·울타리·코드·블록 주석 밖의 줄 (빈 줄 포함). 점검·사용 기록이 쓴다.
    pub fn prose(&self) -> impl Iterator<Item = &Line<'a>> {
        self.lines.iter().filter(|l| l.kind == LineKind::Prose)
    }

    /// Claude가 지시로 읽는 본문 줄: 산문 줄과 코드 줄 (울타리 줄·frontmatter·블록 주석 제외).
    /// 코드 줄인지는 `kind == LineKind::Code`로 본다. 명령 점검이 쓴다.
    pub fn prose_and_code(&self) -> impl Iterator<Item = &Line<'a>> {
        self.lines.iter().filter(|l| matches!(l.kind, LineKind::Prose | LineKind::Code))
    }

    /// Claude가 받는 본문: 블록 주석 줄을 뺀 나머지 줄(frontmatter 포함)을 `\n`으로 이은 것. 토큰 계산이 쓴다.
    pub fn claude_text(&self) -> String {
        self.lines.iter().filter(|l| l.kind != LineKind::Comment).map(|l| l.text).collect::<Vec<_>>().join("\n")
    }
}

/// 문서를 (frontmatter 원문, 본문, 본문이 시작하는 줄 번호(0부터))로 나눈다. `Doc`의 frontmatter 규칙과 같다:
/// `frontmatter::split`이 찾은 블록이 YAML처럼 보일 때만 frontmatter다. 맨 앞 `---`가 가로줄이고 뒤에 `---`가
/// 또 있는 문서는 frontmatter 없음 `(None, text, 0)`이다.
pub fn split_frontmatter(text: &str) -> (Option<&str>, &str, usize) {
    match crate::frontmatter::split(text) {
        (Some(fm), body, start) if looks_like_yaml(fm) => (Some(fm), body, start),
        _ => (None, text, 0),
    }
}

static YAML_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^["']?[A-Za-z_][A-Za-z0-9_.\-]*["']?:(?:\s|$)"#).unwrap());

/// frontmatter 후보 블록의 모든 줄이 YAML 모양인가: `key:`·`key: 값`, 들여쓴 이어지는 줄, `- ` 목록 항목, `#` 주석, 빈 줄.
fn looks_like_yaml(block: &str) -> bool {
    block.lines().all(|l| {
        l.trim().is_empty() || l.starts_with([' ', '\t']) || l == "-" || l.starts_with("- ") || l.starts_with('#') || YAML_KEY.is_match(l)
    })
}

/// Markdown 코드 울타리(```` ``` ````, `~~~`) 추적. CommonMark처럼 여는 울타리의 문자와 길이를 기억해,
/// 같은 문자가 그 길이 이상 이어지고 뒤에 다른 글자가 없는 줄에서만 닫는다.
/// 그래서 ```` ````md ```` 안에 든 ```` ```bash ```` 예시는 바깥 블록을 닫지 않는다.
///
/// `Doc::new`만 쓰는 내부 도구다. 다른 module은 줄 분류(`LineKind`)를 본다.
#[derive(Debug, Default)]
struct Fences {
    open: Option<(char, usize)>,
}

impl Fences {
    /// 이 줄을 보고 상태를 바꾼다. 울타리 줄(여는 줄·닫는 줄)이면 true.
    fn step(&mut self, line: &str) -> bool {
        let t = line.trim_start();
        let Some(ch) = t.chars().next().filter(|c| *c == '`' || *c == '~') else { return false };
        let run = t.chars().take_while(|c| *c == ch).count();
        match self.open {
            None if run >= 3 => {
                self.open = Some((ch, run));
                true
            }
            Some((open_ch, open_len)) if ch == open_ch && run >= open_len && t[run * ch.len_utf8()..].trim().is_empty() => {
                self.open = None;
                true
            }
            _ => false,
        }
    }

    /// 지금 코드 블록 안인가 (마지막으로 `step`한 줄 기준).
    fn inside(&self) -> bool {
        self.open.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use LineKind::*;

    /// 표의 각 행: (원문 줄, 기대 분류). 줄을 `\n`으로 이어 문서를 만든다.
    fn check(rows: &[(&str, LineKind)], eol: &str) {
        let text = rows.iter().map(|(l, _)| *l).collect::<Vec<_>>().join(eol);
        let doc = Doc::new(&text);
        let got: Vec<(usize, &str, LineKind)> = doc.lines().iter().map(|l| (l.no, l.text, l.kind)).collect();
        let want: Vec<(usize, &str, LineKind)> = rows.iter().enumerate().map(|(i, (l, k))| (i + 1, *l, *k)).collect();
        assert_eq!(got, want, "줄 끝 {eol:?}");
    }

    const TRICKY: &[(&str, LineKind)] = &[
        ("---", Frontmatter),
        ("paths: src/**", Frontmatter),
        ("---", Frontmatter),
        ("# 제목", Prose),
        ("````md", Fence),
        ("```bash", Code),
        ("<!-- 울타리 안 주석은 코드 -->", Code),
        ("```", Code),
        ("````", Fence),
        ("<!-- 한 줄 주석 -->", Comment),
        ("  <!-- 여러 줄", Comment),
        ("```", Comment),
        ("주석 끝 --> 뒤에 글", Comment),
        ("본문 <!-- 줄 중간 주석 --> 끝", Prose),
        ("", Prose),
        ("---", Prose),
        ("~~~", Fence),
        ("```", Code),
        ("~~~", Fence),
        ("```js", Fence),
        ("@docs/a.md", Code),
        ("닫히지 않은 울타리", Code),
    ];

    #[test]
    fn every_line_of_a_tricky_document_gets_its_expected_kind() {
        check(TRICKY, "\n");
        check(TRICKY, "\r\n");
    }

    #[test]
    fn document_without_frontmatter_or_with_unclosed_frontmatter_is_prose() {
        check(&[("본문", Prose), ("---", Prose), ("a: b", Prose), ("---", Prose)], "\n");
        check(&[("---", Prose), ("a: b", Prose), ("본문", Prose)], "\n");
        check(&[("<!--", Comment), ("닫히지 않은 주석", Comment), ("```", Comment)], "\n");
    }

    #[test]
    fn leading_block_is_frontmatter_only_when_it_looks_like_yaml() {
        // 메모·규칙 frontmatter: 키, 들여쓴 이어지는 줄, 목록 항목, 주석, 빈 줄
        let yaml = &[
            ("---", Frontmatter),
            ("name: 메모", Frontmatter),
            ("description: >", Frontmatter),
            ("  여러 줄 설명", Frontmatter),
            ("metadata:", Frontmatter),
            ("  type: project", Frontmatter),
            ("paths:", Frontmatter),
            ("- \"src/**\"", Frontmatter),
            ("# 주석", Frontmatter),
            ("", Frontmatter),
            ("---", Frontmatter),
            ("본문", Prose),
        ];
        check(yaml, "\n");
        check(yaml, "\r\n");
        // 맨 앞 `---` 가로줄 뒤의 본문과 import는 frontmatter가 아니다
        check(&[("---", Prose), ("@docs/a.md", Prose), ("---", Prose), ("본문", Prose)], "\n");
        check(&[("---", Prose), ("# 제목", Prose), ("주의: 키처럼 보이는 문장도 있다", Prose), ("그냥 문장", Prose), ("---", Prose)], "\r\n");
        check(&[("\u{feff}---", Frontmatter), ("name: a", Frontmatter), ("---", Frontmatter)], "\n");
    }

    #[test]
    fn frontmatter_delimiters_are_only_the_opening_and_closing_lines() {
        for eol in ["\n", "\r\n"] {
            let text = ["\u{feff}---", "name: a", "---", "본문", "---"].join(eol);
            let got: Vec<bool> = Doc::new(&text).lines().iter().map(|l| l.is_frontmatter_delimiter()).collect();
            assert_eq!(got, vec![true, false, true, false, false], "본문 중간 `---`는 구분선이 아니다 ({eol:?})");
        }
        let hr: Vec<bool> = Doc::new("---\n@a.md\n---\n").lines().iter().map(|l| l.is_frontmatter_delimiter()).collect();
        assert_eq!(hr, vec![false, false, false], "가로줄은 frontmatter 구분선이 아니다");
    }

    #[test]
    fn inline_code_spans_and_blanked_line_follow_commonmark_backtick_runs() {
        // (줄, 인라인 코드 조각, 인라인 코드를 지운 줄)
        let table: &[(&str, &[&str], &str)] = &[
            ("a `b` c", &["b"], "a     c"),
            ("``a ` b`` 뒤 @x.md", &["a ` b"], "          뒤 @x.md"),
            ("짝 없는 ` 백틱 @docs/a.md", &[], "짝 없는 ` 백틱 @docs/a.md"),
            ("`a`` b ``c`", &["a`` b ``c"], "           "),
            ("``` a `` b", &[], "``` a `` b"),
            ("`` `a` `` 와 ` b `", &["`a`", "b"], "          와      "),
            ("`  ` 공백만", &["  "], "     공백만"),
            ("\\`이스케이프\\` `코드`", &["코드"], "\\`이스케이프\\`         "),
            ("`C:\\`", &["C:\\"], "     "),
            ("`한글`끝", &["한글"], "        끝"),
        ];
        for (src, codes, blank) in table {
            let doc = Doc::new(src);
            let line = doc.lines()[0];
            let got: Vec<&str> = line.code_spans().iter().map(|s| s.code).collect();
            assert_eq!(&got, codes, "조각: {src}");
            assert_eq!(line.without_code(), *blank, "지운 줄: {src}");
            assert_eq!(line.without_code().len(), src.len(), "바이트 길이 유지: {src}");
        }
    }

    #[test]
    fn views_give_file_line_numbers_and_claude_text_drops_only_block_comments() {
        for eol in ["\n", "\r\n"] {
            let text = TRICKY.iter().map(|(l, _)| *l).collect::<Vec<_>>().join(eol);
            let doc = Doc::new(&text);
            let prose: Vec<usize> = doc.prose().map(|l| l.no).collect();
            assert_eq!(prose, vec![4, 14, 15, 16], "산문 줄: frontmatter·울타리·코드·주석 제외");
            let body: Vec<(usize, bool)> = doc.prose_and_code().map(|l| (l.no, l.kind == Code)).collect();
            assert_eq!(body, vec![(4, false), (6, true), (7, true), (8, true), (14, false), (15, false), (16, false), (18, true), (21, true), (22, true)]);
            let want = TRICKY.iter().filter(|(_, k)| *k != Comment).map(|(l, _)| *l).collect::<Vec<_>>().join("\n");
            assert_eq!(doc.claude_text(), want, "Claude가 받는 본문: 블록 주석 줄만 빠지고 frontmatter는 남는다");
        }
        assert_eq!(Doc::new("").claude_text(), "");
        assert_eq!(Doc::new("a\n<!-- x -->\nb\n").claude_text(), "a\nb");
    }

    #[test]
    fn links_are_found_outside_inline_code_only() {
        // (줄, (대상, 그림인가) 목록)
        let table: &[(&str, &[(&str, bool)])] = &[
            ("[가이드](docs/guide.md#설치) 와 ![그림](img/a.png)", &[("docs/guide.md#설치", false), ("img/a.png", true)]),
            ("`[코드 안](no.md)` 뒤 [밖](yes.md)", &[("yes.md", false)]),
            ("``a ` [안](no.md) ` b`` 끝", &[]),
            ("짝 없는 ` 뒤 [링크](yes.md)", &[("yes.md", false)]),
            ("[`src/foo.rs`](src/foo.rs)", &[("src/foo.rs", false)]),
            ("[대상이 코드](`no.md`)", &[]),
            ("[빈]() 와 [그냥 대괄호]", &[]),
            ("[a] · [x](x.md) · [y](y.md)", &[("x.md", false), ("y.md", false)]),
            ("[괄호](<a (1).md>) 뒤 [b](b.md)", &[("<a (1).md>", false), ("b.md", false)]),
            ("[제목 있음](b%20c.md \"제목\")", &[("b%20c.md \"제목\"", false)]),
            ("[꺾쇠 제목](<a b.md> \"제목\")", &[("<a b.md> \"제목\"", false)]),
            // `<…>` 대상이 닫히지 않으면 링크가 아니고, 다음 링크를 삼키지 않는다
            ("[a](<x.md) 와 [b](c>d)", &[("c>d", false)]),
            ("[a](<x.md>뒤) 와 [b](b.md)", &[("b.md", false)]),
        ];
        for (src, want) in table {
            let doc = Doc::new(src);
            let got: Vec<(&str, bool)> = doc.lines()[0].links().iter().map(|l| (l.target, l.image)).collect();
            assert_eq!(&got, want, "링크: {src}");
        }
    }

    #[test]
    fn link_text_starts_at_the_bracket_that_balances_its_closing_bracket() {
        // (줄, (글, 대상) 목록)
        let table: &[(&str, &[(&str, &str)])] = &[
            ("- [역할](user_role.md) — 백엔드", &[("역할", "user_role.md")]),
            ("[a] · [x](x.md)", &[("x", "x.md")]),
            ("[a] and more](x.md)", &[]),
            ("[a [b] c](x.md)", &[("a [b] c", "x.md")]),
            ("[[x]](y.md)", &[("[x]", "y.md")]),
            ("[x]](y.md) 뒤 [z](z.md)", &[("z", "z.md")]),
            ("[`a]`](a.md)", &[("`a]`", "a.md")]),
        ];
        for (src, want) in table {
            let doc = Doc::new(src);
            let got: Vec<(&str, &str)> = doc.lines()[0].links().iter().map(|l| (l.title, l.target)).collect();
            assert_eq!(&got, want, "링크: {src}");
        }
    }
}
