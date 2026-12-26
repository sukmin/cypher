//! 색인 값: `MEMORY.md` 본문을 한 번 해석한 순수 값.
//!
//! 파일을 읽지 않는다. 본문 문자열을 받아 빌려 쓴다. 색인 항목은 문서 module([`Doc`])이 산문으로 분류한 줄의
//! 인라인 코드 밖 링크만이다: 코드 울타리·블록 주석·frontmatter·인라인 코드 안의 링크는 항목이 아니다.
//! 외부 URL(`://`)과 문서 안 앵커(`#…`)도 항목이 아니다. 대상 비교는 [`same_name`]으로 한다.

use crate::markdown::{Doc, percent_decode};
use crate::memfolder::same_name;

/// 색인 항목 하나: 색인 줄 안의 메모 링크.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry<'a> {
    /// 1부터 세는 줄 번호
    pub line: usize,
    /// 링크 글 (`[…]` 안)
    pub title: &'a str,
    /// 정리된 대상: 꺾쇠·링크 제목·앵커를 떼고 `%20` 같은 퍼센트 인코딩을 푼 경로
    pub target: String,
    /// 링크의 바이트 범위 (`[`, 그림이면 `!`부터 `)`까지, 줄 기준)
    pub start: usize,
    pub end: usize,
}

/// 링크 대상 원문 → 메모 경로: `<my note.md>`의 꺾쇠, `x.md "제목"`의 제목, `#앵커`를 떼고 퍼센트 인코딩을 푼다.
fn clean_target(raw: &str) -> String {
    let t = raw.trim();
    let t = match t.strip_prefix('<') {
        Some(r) => r.split('>').next().unwrap_or(r),
        None => t.split_whitespace().next().unwrap_or(""),
    };
    percent_decode(t.split('#').next().unwrap_or(t))
}

/// 해석한 색인.
#[derive(Debug, Clone)]
pub struct Index<'a> {
    text: &'a str,
    entries: Vec<Entry<'a>>,
}

impl<'a> Index<'a> {
    pub fn new(text: &'a str) -> Index<'a> {
        let doc = Doc::new(text);
        let mut entries = Vec::new();
        for l in doc.prose() {
            for k in l.links() {
                let raw = k.target.trim();
                if raw.contains("://") || raw.starts_with('#') {
                    continue;
                }
                let target = clean_target(raw);
                if !target.is_empty() {
                    entries.push(Entry { line: l.no, title: k.title, target, start: k.start, end: k.end });
                }
            }
        }
        Index { text, entries }
    }

    /// 모든 항목 (줄 순서, 줄 안에서는 왼쪽부터).
    pub fn entries(&self) -> &[Entry<'a>] {
        &self.entries
    }

    /// 이 메모를 가리키는 항목들 ([`same_name`] 기준).
    pub fn entries_for<'s>(&'s self, file_name: &'s str) -> impl Iterator<Item = &'s Entry<'a>> + 's {
        self.entries.iter().filter(move |e| same_name(&e.target, file_name))
    }

    /// 이 줄(1부터)에 항목이 있고 모두 이 메모를 가리키는가. 그런 줄은 메모를 지울 때 통째로 지워도 된다.
    pub fn only_points_at(&self, line: usize, file_name: &str) -> bool {
        let mut on_line = self.entries.iter().filter(|e| e.line == line).peekable();
        on_line.peek().is_some() && on_line.all(|e| same_name(&e.target, file_name))
    }

    /// 메모를 옮기거나 보관할 때 함께 가져갈 색인 줄. 이 메모의 첫 항목이 있는 줄이 이 메모만 가리키면 줄 그대로(설명 포함),
    /// 다른 메모 링크도 섞여 있으면 이 메모의 링크만으로 새 줄을 만든다. 항목이 없으면 `None`.
    pub fn carried_line(&self, file_name: &str) -> Option<String> {
        let e = self.entries_for(file_name).next()?;
        if self.only_points_at(e.line, file_name) {
            self.line(e.line).map(str::to_string)
        } else {
            Some(entry_line(e.title, file_name, ""))
        }
    }

    /// 이 메모 링크를 끊은 새 본문과 통째로 지운 줄 수. 이 메모만 가리키는 줄은 통째로 지우고,
    /// 다른 메모 링크도 있는 줄은 이 메모의 링크만 글로 바꾼다(지운 줄 수에 넣지 않는다). 나머지 줄과 줄 끝 문자는 그대로다.
    pub fn unlink(&self, file_name: &str) -> (String, usize) {
        let mut out = String::with_capacity(self.text.len());
        let mut removed = 0;
        for (i, chunk) in self.text.split_inclusive('\n').enumerate() {
            let no = i + 1;
            let hits: Vec<&Entry> = self.entries_for(file_name).filter(|e| e.line == no).collect();
            if hits.is_empty() {
                out.push_str(chunk);
            } else if self.only_points_at(no, file_name) {
                removed += 1;
            } else {
                let mut at = 0;
                for e in hits {
                    out.push_str(&chunk[at..e.start]);
                    out.push_str(e.title);
                    at = e.end;
                }
                out.push_str(&chunk[at..]);
            }
        }
        (out, removed)
    }

    /// 줄 여러 개를 끝에 덧붙인 새 본문. 본문이 줄바꿈 없이 끝나면 먼저 줄을 바꾼다. 덧붙일 줄이 없으면 본문 그대로다.
    pub fn with_lines<S: AsRef<str>>(&self, lines: &[S]) -> String {
        let mut out = self.text.to_string();
        if lines.is_empty() {
            return out;
        }
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        for l in lines {
            out.push_str(l.as_ref());
            out.push('\n');
        }
        out
    }

    /// 줄(1부터)의 원문 (줄 끝 문자 제외).
    pub fn line(&self, no: usize) -> Option<&'a str> {
        self.text.lines().nth(no.checked_sub(1)?)
    }

    /// 이 메모를 가리키는 항목이 있는가.
    pub fn has(&self, file_name: &str) -> bool {
        self.entries_for(file_name).next().is_some()
    }

    /// 세션 시작 시 읽히는 한계를 넘는다면 잘리는 첫 줄과 이유.
    pub fn cutoff(&self) -> Option<Cutoff> {
        let mut bytes = 0usize;
        for (idx, line) in self.text.split_inclusive('\n').enumerate() {
            let n = idx + 1;
            if n > MAX_LINES {
                return Some(Cutoff { first_cut_line: n, reason: CutReason::Lines });
            }
            bytes += line.len();
            if bytes > MAX_BYTES {
                return Some(Cutoff { first_cut_line: n, reason: CutReason::Bytes });
            }
        }
        None
    }

    /// 세션 시작 시 실제로 읽히는 앞부분.
    pub fn loaded_part(&self) -> &'a str {
        let Some(c) = self.cutoff() else { return self.text };
        let end: usize = self.text.split_inclusive('\n').take(c.first_cut_line - 1).map(str::len).sum();
        &self.text[..end]
    }
}

/// 세션 시작 시 MEMORY.md는 앞 200줄 또는 25KB까지만 읽힌다.
pub const MAX_LINES: usize = 200;
pub const MAX_BYTES: usize = 25 * 1024;

/// 세션 시작 시 읽히는 한계를 넘은 곳: 잘리는 첫 줄 번호(1부터)와 이유.
#[derive(Debug, Clone, PartialEq)]
pub struct Cutoff {
    pub first_cut_line: usize,
    pub reason: CutReason,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CutReason {
    Lines,
    Bytes,
}

/// 색인 줄 하나: `- [제목](파일) — 설명`. 색인은 한 줄에 하나이므로 제목·설명의 줄바꿈은 공백으로 바꾸고,
/// 파일 이름에 공백·괄호가 있으면 링크가 끊기지 않게 `<…>`로 감싼다.
pub fn entry_line(title: &str, file_name: &str, hook: &str) -> String {
    let one_line = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let (title, hook) = (one_line(title), one_line(hook));
    let dest = if file_name.contains(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '<' | '>')) {
        format!("<{file_name}>")
    } else {
        file_name.to_string()
    };
    if hook.is_empty() { format!("- [{title}]({dest})") } else { format!("- [{title}]({dest}) — {hook}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 기대 항목: (줄 번호, 제목, 대상)
    type Want = (usize, &'static str, &'static str);

    /// 표의 각 행: (본문, 기대 항목).
    #[test]
    fn entries_are_memo_links_in_prose_outside_inline_code() {
        let table: &[(&str, &[Want])] = &[
            ("# 메모\n- [역할](user_role.md) — 백엔드\n", &[(2, "역할", "user_role.md")]),
            ("- [a](a.md) · [b](b.md)", &[(1, "a", "a.md"), (1, "b", "b.md")]),
            ("- [x](x.md)\n- [x 다시](./x.md)\n", &[(1, "x", "x.md"), (2, "x 다시", "./x.md")]),
            ("- [a] · [x](x.md)", &[(1, "x", "x.md")]),
            ("- [내 메모](<my note.md>) — 설명", &[(1, "내 메모", "my note.md")]),
            ("- [괄호](<a (1).md>)", &[(1, "괄호", "a (1).md")]),
            ("- [닫히지 않음](<x.md) [b](b.md)", &[(1, "b", "b.md")]),
            ("- [a [b] c](x.md) [[y]](y.md) [d] 더](d.md)", &[(1, "a [b] c", "x.md"), (1, "[y]", "y.md")]),
            ("- [b](b%20c.md \"제목\") [c](./c.md#top) [d](%)", &[(1, "b", "b c.md"), (1, "c", "./c.md"), (1, "d", "%")]),
            ("- [외부](https://x.y) [앵커](#위) [빈]()", &[]),
            (r"- [w](.\w.md) [n](notes/x.md)", &[(1, "w", r".\w.md"), (1, "n", "notes/x.md")]),
            ("```md\n- [예](example.md)\n```\n- [진짜](real.md)", &[(4, "진짜", "real.md")]),
            ("<!--\n- [주석](hidden.md)\n-->\n- [a](a.md)", &[(4, "a", "a.md")]),
            ("- `[코드](no.md)` 뒤 [밖](yes.md)", &[(1, "밖", "yes.md")]),
            ("---\nname: 색인\nsee: \"[fm](fm.md)\"\n---\n- [a](a.md)", &[(5, "a", "a.md")]),
            ("- [a](a.md)\r\n- [b](b.md)\r\n", &[(1, "a", "a.md"), (2, "b", "b.md")]),
            ("- [a](a.md)", &[(1, "a", "a.md")]),
        ];
        for (text, want) in table {
            let index = Index::new(text);
            let got: Vec<(usize, &str, &str)> = index.entries().iter().map(|e| (e.line, e.title, e.target.as_str())).collect();
            assert_eq!(&got, want, "본문: {text:?}");
        }
    }

    /// Windows·macOS는 파일 이름의 대소문자를 구분하지 않는다
    const CASE_INSENSITIVE: bool = cfg!(any(windows, target_os = "macos"));

    #[test]
    fn entries_for_a_memo_and_lines_pointing_only_at_it() {
        let text = "- [old](archive/x.md)\n- [x](x.md) — 설명\n- [a](a.md) · [x](./x.md)\n- [두 번](x.md) [다시](<x.md>)\n```\n- [예](x.md)\n```\n- [대문자](X.MD)\n";
        let index = Index::new(text);
        let lines = |name: &str| index.entries_for(name).map(|e| e.line).collect::<Vec<_>>();
        let upper = if CASE_INSENSITIVE { vec![2, 3, 4, 4, 8] } else { vec![2, 3, 4, 4] };
        assert_eq!(lines("x.md"), upper, "하위 폴더·코드 블록 안 링크는 빼고, 대소문자는 OS 규칙");
        assert_eq!(lines(r".\x.md"), upper, "찾는 이름도 정리한다");
        assert_eq!(lines("archive/x.md"), vec![1]);
        assert!(lines("z.md").is_empty());

        // (줄, 메모, 이 줄이 이 메모만 가리키는가)
        let only: &[(usize, &str, bool)] = &[
            (1, "x.md", false),
            (1, "archive/x.md", true),
            (2, "x.md", true),
            (3, "x.md", false),
            (3, "a.md", false),
            (4, "x.md", true),
            (5, "x.md", false),
            (6, "x.md", false),
            (8, "x.md", CASE_INSENSITIVE),
            (99, "x.md", false),
        ];
        for (line, name, want) in only {
            assert_eq!(index.only_points_at(*line, name), *want, "{line}번 줄 ↔ {name}");
        }
    }

    #[test]
    fn unlinking_a_memo_drops_its_own_lines_and_keeps_other_links_as_text() {
        // (본문, 메모, 새 본문, 통째로 지운 줄 수)
        let table: &[(&str, &str, &str, usize)] = &[
            (
                "- [old](archive/x.md)\n- [x](x.md) — 설명\n- [a](a.md) · [x](./x.md)\n",
                "x.md",
                "- [old](archive/x.md)\n- [a](a.md) · x\n",
                1,
            ),
            ("- [a] · [x](x.md) · [y](y.md)", "x.md", "- [a] · x · [y](y.md)", 0),
            ("- [괄호](<a (1).md>) [b](b.md)", "a (1).md", "- 괄호 [b](b.md)", 0),
            ("- [x](x.md)\r\n- [a](a.md) [x](x.md)\r\n- [b](b.md)", "x.md", "- [a](a.md) x\r\n- [b](b.md)", 1),
            ("- [b](b.md)\n- [x](x.md)", "x.md", "- [b](b.md)\n", 1),
            ("```\n- [예](x.md)\n```\n<!-- [주석](x.md) -->\n- `[코드](x.md)`\n", "x.md", "```\n- [예](x.md)\n```\n<!-- [주석](x.md) -->\n- `[코드](x.md)`\n", 0),
            ("- [y](y.md)\n", "x.md", "- [y](y.md)\n", 0),
            ("", "x.md", "", 0),
        ];
        for (text, name, want, removed) in table {
            assert_eq!(Index::new(text).unlink(name), (want.to_string(), *removed), "본문: {text:?}");
        }
    }

    #[test]
    fn appending_lines_adds_them_at_the_end_in_one_text() {
        // (본문, 덧붙일 줄, 새 본문)
        let table: &[(&str, &[&str], &str)] = &[
            ("", &["- [a](a.md)"], "- [a](a.md)\n"),
            ("# 색인\n", &["- [a](a.md)", "- [b](b.md)"], "# 색인\n- [a](a.md)\n- [b](b.md)\n"),
            ("# 색인", &["- [a](a.md)"], "# 색인\n- [a](a.md)\n"),
            ("# 색인\r\n", &["- [a](a.md)"], "# 색인\r\n- [a](a.md)\n"),
            ("# 색인", &[], "# 색인"),
        ];
        for (text, lines, want) in table {
            assert_eq!(Index::new(text).with_lines(lines), *want, "본문: {text:?}");
        }
    }

    #[test]
    fn cutoff_and_loaded_part_follow_200_lines_or_25kb() {
        let short = "a\n".repeat(200);
        let index = Index::new(&short);
        assert_eq!(index.cutoff(), None);
        assert_eq!(index.loaded_part(), short);

        let long = format!("{}- [끝](end.md)\n", "a\n".repeat(200));
        let index = Index::new(&long);
        assert_eq!(index.cutoff(), Some(Cutoff { first_cut_line: 201, reason: CutReason::Lines }));
        assert_eq!(index.loaded_part(), "a\n".repeat(200));
        assert_eq!(index.entries()[0].line, 201, "잘린 뒤의 줄도 항목이다");

        let long_crlf = "a\r\n".repeat(201);
        assert_eq!(Index::new(&long_crlf).cutoff().map(|c| c.first_cut_line), Some(201));

        let wide = format!("{}\n", "x".repeat(20 * 1024)).repeat(2);
        let index = Index::new(&wide);
        assert_eq!(index.cutoff(), Some(Cutoff { first_cut_line: 2, reason: CutReason::Bytes }));
        assert_eq!(index.loaded_part(), format!("{}\n", "x".repeat(20 * 1024)));

        let no_eol = format!("{}{}", "x\n".repeat(10), "y".repeat(25 * 1024));
        let index = Index::new(&no_eol);
        assert_eq!(index.cutoff(), Some(Cutoff { first_cut_line: 11, reason: CutReason::Bytes }), "끝 줄 바꿈이 없어도 바이트를 센다");
        assert_eq!(index.loaded_part(), "x\n".repeat(10));
    }

    #[test]
    fn lines_and_memo_presence() {
        let index = Index::new("# 색인\r\n- [Deploy](Deploy.md) — 배포\r\n```\n- [예](ex.md)\n```");
        assert_eq!(index.line(2), Some("- [Deploy](Deploy.md) — 배포"));
        assert_eq!(index.line(5), Some("```"));
        assert_eq!(index.line(6), None);
        assert_eq!(index.line(0), None);
        assert!(index.has("Deploy.md"));
        assert_eq!(index.has("deploy.md"), CASE_INSENSITIVE);
        assert!(!index.has("ex.md"), "코드 블록 안 예시는 항목이 아니다");
    }

    #[test]
    fn carried_line_is_the_whole_line_or_a_new_line_with_just_this_link() {
        let text = "- [a](a.md) · [x](x.md)\r\n- [y](y.md) — 설명\r\n- [내 메모](<my note.md>) [괄호](<a (1).md>)\r\n";
        let index = Index::new(text);
        // (메모, 가져갈 줄)
        let table: &[(&str, Option<&str>)] = &[
            ("x.md", Some("- [x](x.md)")),
            ("y.md", Some("- [y](y.md) — 설명")),
            ("./y.md", Some("- [y](y.md) — 설명")),
            ("my note.md", Some("- [내 메모](<my note.md>)")),
            ("a (1).md", Some("- [괄호](<a (1).md>)")),
            ("z.md", None),
        ];
        for (name, want) in table {
            assert_eq!(index.carried_line(name).as_deref(), *want, "{name}");
        }
    }

    #[test]
    fn entry_line_is_one_line_and_reads_back_as_the_same_memo() {
        // (제목, 파일 이름, 설명, 색인 줄)
        let table: &[(&str, &str, &str, &str)] = &[
            ("역할", "user_role.md", "백엔드", "- [역할](user_role.md) — 백엔드"),
            ("두\n줄", "x.md", "설명\r\n둘째", "- [두 줄](x.md) — 설명 둘째"),
            ("x", "x.md", "", "- [x](x.md)"),
            ("내 메모", "my note.md", "설명", "- [내 메모](<my note.md>) — 설명"),
            ("괄호", "a (1).md", "", "- [괄호](<a (1).md>)"),
        ];
        for (title, file_name, hook, want) in table {
            let line = entry_line(title, file_name, hook);
            assert_eq!(line, *want);
            let index = Index::new(&line);
            assert_eq!(index.entries().iter().map(|e| e.target.as_str()).collect::<Vec<_>>(), [*file_name], "{line}");
        }
    }
}
