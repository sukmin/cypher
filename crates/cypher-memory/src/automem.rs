//! 자동 메모리 폴더 (`~/.claude/projects/<project>/memory/`): `MEMORY.md` 색인과 주제별 메모 파일.
//!
//! 색인 해석(항목·잘림·줄 고치기)은 [`crate::memindex`], 메모 파일 이름 규칙과 폴더를 바꾸는 동작은
//! [`crate::memfolder`]가 맡는다. 이 module은 메모 한 개의 frontmatter·본문과 새 메모의 슬러그·내용을 다룬다.

use std::fmt;
use std::path::{Path, PathBuf};

use crate::frontmatter::{self, yaml_scalar};
use crate::{fsutil, markdown};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MemType {
    User,
    Feedback,
    Project,
    Reference,
}

impl MemType {
    pub const ALL: [MemType; 4] = [MemType::User, MemType::Feedback, MemType::Project, MemType::Reference];

    pub fn as_str(self) -> &'static str {
        match self {
            MemType::User => "user",
            MemType::Feedback => "feedback",
            MemType::Project => "project",
            MemType::Reference => "reference",
        }
    }

    pub fn parse(s: &str) -> Option<MemType> {
        MemType::ALL.into_iter().find(|t| t.as_str().eq_ignore_ascii_case(s.trim()))
    }

    pub fn description(self) -> &'static str {
        match self {
            MemType::User => "나에 대한 것 — 역할, 전문 분야, 선호",
            MemType::Feedback => "일하는 방식에 대한 지적·확인 (이유 포함)",
            MemType::Project => "진행 중인 일·목표·제약 (코드에 없는 것)",
            MemType::Reference => "외부 자원 위치 — URL, 대시보드, 티켓",
        }
    }
}

impl fmt::Display for MemType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone)]
pub struct Topic {
    pub path: PathBuf,
    pub file_name: String,
    pub name: Option<String>,
    pub description: Option<String>,
    /// frontmatter의 type 원문 (`type:` 또는 `metadata.type:`)
    pub type_raw: Option<String>,
    pub has_frontmatter: bool,
}

impl Topic {
    pub fn mem_type(&self) -> Option<MemType> {
        self.type_raw.as_deref().and_then(MemType::parse)
    }

    pub fn from_text(path: &Path, text: &str) -> Topic {
        // 문서 module과 같은 규칙: 맨 앞 `---` 블록이 YAML처럼 보일 때만 frontmatter다
        let fm = markdown::split_frontmatter(text).0.map(frontmatter::parse_block);
        let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let get = |k: &str| fm.as_ref().and_then(|f| f.get_str(k)).filter(|s| !s.is_empty()).map(str::to_string);
        let type_raw = fm
            .as_ref()
            .and_then(|f| f.get_str("type").or_else(|| f.get_str_path(&["metadata", "type"])))
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        Topic {
            path: path.to_path_buf(),
            file_name,
            name: get("name"),
            description: get("description"),
            type_raw,
            has_frontmatter: fm.is_some(),
        }
    }

    pub fn load(path: &Path) -> Topic {
        let text = fsutil::read_text(path).map(|(t, _)| t).unwrap_or_default();
        Topic::from_text(path, &text)
    }
}

/// 이름을 파일 이름으로 쓸 수 있는 kebab-case 슬러그로. 한글 등은 그대로 둔다.
pub fn slugify(name: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in name.trim().chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() { "memo".into() } else { out }
}

#[derive(Debug, Clone)]
pub struct NewTopic {
    pub name: String,
    pub description: String,
    pub mem_type: MemType,
    pub body: String,
    /// 색인에 쓸 제목 (비우면 name)
    pub title: String,
}

pub fn render_topic(t: &NewTopic) -> String {
    let slug = slugify(&t.name);
    let mut s = String::new();
    s.push_str("---\n");
    s.push_str(&format!("name: {}\n", yaml_scalar(&slug)));
    s.push_str(&format!("description: {}\n", yaml_scalar(t.description.trim())));
    s.push_str("metadata:\n");
    s.push_str(&format!("  type: {}\n", t.mem_type.as_str()));
    s.push_str("---\n\n");
    s.push_str(t.body.trim());
    s.push('\n');
    s
}

/// frontmatter의 type을 바꾼 새 텍스트. 원래 쓰던 형식(`type:` 또는 `metadata:\n  type:`)을 따르고,
/// 없으면 `metadata.type`을 넣는다. frontmatter가 아예 없으면 새로 만든다.
pub fn with_type(text: &str, t: MemType) -> String {
    let (fm, body, _) = markdown::split_frontmatter(text);
    let Some(fm) = fm else {
        let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
        return format!("---{nl}metadata:{nl}  type: {}{nl}---{nl}{nl}{}", t.as_str(), text);
    };
    let mut lines: Vec<String> = fm.lines().map(str::to_string).collect();
    let mut done = false;
    let mut in_meta = false;
    for l in lines.iter_mut() {
        let indent = l.len() - l.trim_start().len();
        let trimmed = l.trim_start();
        // 빈 줄과 주석 줄은 들여쓰기가 0이어도 `metadata:` 블록을 끝내지 않는다
        if indent == 0 && !trimmed.is_empty() && !trimmed.starts_with('#') {
            in_meta = trimmed.starts_with("metadata:");
        }
        let is_type = trimmed.starts_with("type:") && (indent == 0 || in_meta);
        // 맨 위 `type`과 `metadata.type`이 함께 있으면 둘 다 바꾼다 (읽을 때는 맨 위 것이 이긴다)
        if is_type {
            *l = format!("{}type: {}", &l[..indent], t.as_str());
            done = true;
        }
    }
    if !done {
        if let Some(i) = lines.iter().position(|l| l.trim_end() == "metadata:") {
            // 이미 있는 하위 키의 들여쓰기를 따른다 (다르면 YAML이 깨진다)
            let indent = lines[i + 1..]
                .iter()
                .find(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
                .map(|l| l.len() - l.trim_start().len())
                .filter(|n| *n > 0)
                .unwrap_or(2);
            lines.insert(i + 1, format!("{}type: {}", " ".repeat(indent), t.as_str()));
        } else {
            lines.push("metadata:".into());
            lines.push(format!("  type: {}", t.as_str()));
        }
    }
    let lead = &text[..text.find("---").unwrap_or(0)];
    // 원래 줄바꿈(CRLF/LF)을 따른다 (본문과 섞이지 않게)
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    format!("{lead}---{nl}{}{nl}---{nl}{body}", lines.join(nl))
}

/// 메모의 본문 (frontmatter 제외).
pub fn body_of(text: &str) -> &str {
    markdown::split_frontmatter(text).1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs() {
        assert_eq!(slugify("User Role: Backend!"), "user-role-backend");
        assert_eq!(slugify("테스트 방식"), "테스트-방식");
        assert_eq!(slugify("  ---  "), "memo");
    }

    #[test]
    fn with_type_keeps_style() {
        let nested = "---\nname: a\nmetadata:\n  type: user\n---\n\nbody\n";
        assert_eq!(with_type(nested, MemType::Project), "---\nname: a\nmetadata:\n  type: project\n---\n\nbody\n");
        let top = "---\nname: a\ntype: user\n---\nbody";
        assert_eq!(with_type(top, MemType::Feedback), "---\nname: a\ntype: feedback\n---\nbody");
        let none = "---\nname: a\n---\nbody";
        assert_eq!(with_type(none, MemType::Reference), "---\nname: a\nmetadata:\n  type: reference\n---\nbody");
        let bare = "just text\n";
        let t = with_type(bare, MemType::User);
        assert!(t.starts_with("---\nmetadata:\n  type: user\n---\n\njust text"));
        let both = "---\nmetadata:\n  type: user\ntype: user\n---\nbody";
        assert_eq!(with_type(both, MemType::Project), "---\nmetadata:\n  type: project\ntype: project\n---\nbody");
        // 가로줄 사이가 YAML이 아니면 frontmatter가 아니므로, 본문은 그대로 두고 새 frontmatter를 앞에 붙인다
        let hr = "---\n배포는 금요일에 하지 않는다\n---\n";
        assert_eq!(with_type(hr, MemType::User), "---\nmetadata:\n  type: user\n---\n\n---\n배포는 금요일에 하지 않는다\n---\n");
        assert_eq!(body_of(hr), hr, "가로줄 메모의 본문은 문서 전체다");
        assert_eq!(body_of(nested), "\nbody\n");
        for s in [nested, top, none, bare, both, hr] {
            let out = with_type(s, MemType::Project);
            assert_eq!(Topic::from_text(Path::new("x.md"), &out).mem_type(), Some(MemType::Project), "{out}");
        }
        // CRLF 파일은 CRLF 그대로
        let crlf = with_type("---\r\nname: a\r\ntype: user\r\n---\r\nbody\r\n", MemType::Project);
        assert_eq!(crlf, "---\r\nname: a\r\ntype: project\r\n---\r\nbody\r\n");
        // metadata 아래가 4칸 들여쓰기면 type도 4칸으로
        let four = with_type("---\nmetadata:\n    node_type: memory\n---\nb\n", MemType::User);
        assert!(four.contains("metadata:\n    type: user\n    node_type: memory"), "{four}");
        // metadata: 아래 빈 줄·주석이 있어도 기존 type을 바꾼다 (두 번째 type을 넣지 않음)
        let gap = "---
name: a
metadata:

# 종류
  type: user
---
body
";
        let out = with_type(gap, MemType::Project);
        assert_eq!(out.matches("type:").count(), 1, "{out}");
        assert!(out.contains("  type: project"));
    }

    #[test]
    fn a_rendered_memo_reads_back_its_frontmatter() {
        let t = NewTopic {
            name: "testing style".into(),
            description: "통합 테스트는 실제 DB: 지난 분기 사고".into(),
            mem_type: MemType::Feedback,
            body: "mock 대신 실제 DB를 쓴다.\n\n**Why:** 사고".into(),
            title: "테스트 방식".into(),
        };
        let text = render_topic(&t);
        let topic = Topic::from_text(Path::new("testing-style.md"), &text);
        assert_eq!(topic.name.as_deref(), Some("testing-style"), "이름은 슬러그");
        assert_eq!(topic.mem_type(), Some(MemType::Feedback));
        assert_eq!(topic.description.as_deref(), Some("통합 테스트는 실제 DB: 지난 분기 사고"), "콜론이 있어도 그대로 읽힌다");
        assert_eq!(body_of(&text).trim(), "mock 대신 실제 DB를 쓴다.\n\n**Why:** 사고");
    }
}
