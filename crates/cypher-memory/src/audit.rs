//! 지시 파일 낡음·충돌 점검 (`/doctor prompt-audit`에 해당하는 로컬 점검).
//!
//! 점검 항목 출처: 부록 A(200줄 권장, @import 4단계, MEMORY.md 200줄/25KB) 외에
//! 비슷한 도구들(ctxlint, instrlint, claude-config-auditor, mem-gui)에서 가져온 규칙 —
//! 비밀 값, 낡은 명령, 비슷한 메모, 디렉터리 트리, 제목 구조, 항상 로드되는 토큰 예산, 하위 폴더 메모 폴더.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, SystemTime};

use regex::Regex;

use crate::automem::MemType;
use crate::change::{Change, Writer};
use crate::discover::{Kind, LoadMode, LoadRow, Snapshot};
use crate::fsutil::{Text, Texts};
use crate::locations::{Locations, ProjectMemoryDir};
use crate::markdown::{Doc, LineKind};
use crate::memindex::{self, Index};
use crate::{frontmatter, fsutil, imports, memfolder, paths, rules, tooling, wording};

/// 부록 A: CLAUDE.md는 파일당 200줄 이내 권장.
pub const RECOMMENDED_MAX_LINES: usize = 200;
/// 세션마다 항상 로드되는 메모리의 추정 토큰 예산 (claude-config-auditor 기본값과 같음).
pub const ALWAYS_LOADED_TOKEN_BUDGET: usize = 5000;
/// 한 섹션(제목 아래)이 이보다 길면 나누기를 권한다.
pub const SECTION_MAX_LINES: usize = 80;
/// 이보다 오래 안 바뀐 메모는 아직 유효한지 확인을 권한다.
pub const OLD_MEMO_DAYS: u64 = 180;
/// 메모 본문의 글자 3-gram 자카드 유사도가 이 이상이면 비슷한 메모로 본다.
pub const SIMILAR_MEMO_THRESHOLD: f64 = 0.6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    Error,
    Warn,
    Info,
}

impl Severity {
    pub fn label(self) -> &'static str {
        match self {
            Severity::Error => "오류",
            Severity::Warn => "경고",
            Severity::Info => "참고",
        }
    }
}

/// 기계적으로 고칠 수 있는 문제의 수정 방법. 여러 건을 [`fix_change`]로 변경 하나로 만들어 실행한다.
#[derive(Debug, Clone, PartialEq)]
pub enum Fix {
    /// `line`번째 줄이 아직 `expect`일 때만 그 줄을 지운다.
    DeleteLine { path: PathBuf, line: usize, expect: String },
    /// 파일 끝에 한 줄 덧붙인다 (없으면 만든다).
    AppendLine { path: PathBuf, text: String },
    /// 메모 폴더의 색인(`index`)에 한 줄 덧붙인다 ([`memfolder::plan_append_index`]).
    IndexLine { index: PathBuf, text: String },
    /// 파일 맨 앞에 텍스트를 넣는다.
    Prepend { path: PathBuf, text: String },
}

impl Fix {
    pub fn label(&self) -> &'static str {
        match self {
            Fix::DeleteLine { .. } => "이 줄 삭제",
            Fix::AppendLine { .. } | Fix::IndexLine { .. } => "한 줄 추가",
            Fix::Prepend { .. } => "frontmatter 넣기",
        }
    }

    pub fn target(&self) -> &Path {
        match self {
            Fix::DeleteLine { path, .. } | Fix::AppendLine { path, .. } | Fix::Prepend { path, .. } => path,
            Fix::IndexLine { index, .. } => index,
        }
    }

    pub fn preview(&self) -> String {
        match self {
            Fix::DeleteLine { expect, .. } => format!("- {expect}"),
            Fix::AppendLine { text, .. } | Fix::IndexLine { text, .. } => format!("+ {text}"),
            Fix::Prepend { text, .. } => text.lines().map(|l| format!("+ {l}")).collect::<Vec<_>>().join("\n"),
        }
    }

    /// 이 수정이 바꿀 경로 (변경에 알릴 경로).
    fn paths(&self) -> Vec<PathBuf> {
        match self {
            Fix::IndexLine { index, text } => index_plan(index, text).paths().to_vec(),
            _ => vec![self.target().to_path_buf()],
        }
    }

    /// 수정 하나를 손잡이로 적용한다. 적용하는 순간 파일이 점검 때와 다르면("그사이 바뀜") 오류다.
    pub fn apply(&self, w: &mut Writer) -> io::Result<()> {
        match self {
            Fix::DeleteLine { path, line, expect } => {
                if !path.is_file() {
                    return Err(io::Error::other("파일이 그사이 바뀌었습니다. 다시 점검하세요."));
                }
                let text = fsutil::read_text_for_edit(path)?;
                let lines: Vec<&str> = text.split_inclusive('\n').collect();
                let cur = lines.get(line.wrapping_sub(1)).map(|l| l.trim_end_matches(['\r', '\n']));
                if cur != Some(expect.as_str()) {
                    return Err(io::Error::other("파일이 그사이 바뀌었습니다. 다시 점검하세요."));
                }
                let kept: String = lines.iter().enumerate().filter(|(i, _)| i + 1 != *line).map(|(_, l)| *l).collect();
                w.write_text(path, &kept)
            }
            Fix::AppendLine { path, text } => {
                let (cur, _) = fsutil::appended(&fsutil::read_text_for_edit(path)?, text);
                w.write_text(path, &cur)
            }
            Fix::IndexLine { index, text } => index_plan(index, text).apply(w).map(drop),
            Fix::Prepend { path, text } => {
                let cur = fsutil::read_text_for_edit(path)?;
                w.write_text(path, &format!("{text}{cur}"))
            }
        }
    }
}

/// 색인 줄 덧붙이기는 메모 폴더의 계획과 같다 (색인 파일 이름 규칙도 같다).
fn index_plan(index: &Path, text: &str) -> memfolder::Plan {
    memfolder::plan_append_index(index.parent().unwrap_or(Path::new(".")), &[text.to_string()])
}

/// 빠른 수정 여러 건을 변경 하나로: 하나라도 실패하면 아무 수정도 적용되지 않고, 오류는 어느 파일의 수정이 왜
/// 실패했는지 말한다. 같은 파일의 줄 삭제는 아래 줄부터 해서 줄 번호가 밀리지 않게 한다.
pub fn fix_change(mut fixes: Vec<Fix>) -> Change<'static, ()> {
    fixes.sort_by(|a, b| {
        let rank = |f: &Fix| match f {
            Fix::DeleteLine { line, .. } => (0, usize::MAX - line),
            Fix::AppendLine { .. } | Fix::IndexLine { .. } => (1, 0),
            Fix::Prepend { .. } => (2, 0),
        };
        a.target().cmp(b.target()).then(rank(a).cmp(&rank(b)))
    });
    let op = match fixes.as_slice() {
        [one] => format!("빠른 수정: {}", one.label()),
        _ => format!("빠른 수정 {}건", fixes.len()),
    };
    let paths: Vec<PathBuf> = fixes.iter().flat_map(Fix::paths).collect();
    Change::new(op, paths, move |w| {
        for f in &fixes {
            f.apply(w).map_err(fsutil::at(f.target()))?;
        }
        Ok(())
    })
}

#[derive(Debug, Clone)]
pub struct Finding {
    pub severity: Severity,
    /// 규칙 이름 (무시 목록·보고서에 쓰임)
    pub code: &'static str,
    pub path: PathBuf,
    /// 1부터 세는 줄 번호
    pub line: Option<usize>,
    pub message: String,
    pub fix: Option<Fix>,
}

impl Finding {
    /// 무시 목록 키. 줄 번호는 넣지 않아 줄이 밀려도 유지된다.
    /// 메시지의 백틱 밖 숫자("200일", "5,120토큰", "98%")는 시간이 지나거나 편집하면 바뀌므로 `#`로 바꿔 둔다.
    pub fn ignore_key(&self) -> String {
        format!("{}|{}|{}", self.code, self.path.display(), stable_message(&self.message))
    }

    /// "한 번에 고치기"에 넣어도 되는 빠른 수정인가.
    /// 죽은 규칙 지우기는 "설정이 같다면"이라는 판단이 필요하므로 항목마다 직접 확인하고 고치게 한다.
    pub fn bulk_fixable(&self) -> bool {
        self.fix.is_some() && self.code != "dead-rule"
    }

    pub(crate) fn with_fix(mut self, fix: Fix) -> Finding {
        self.fix = Some(fix);
        self
    }
}

/// 백틱(`…`) 밖의 숫자 덩어리(쉼표·소수점 포함)를 `#` 하나로. 백틱 안의 이름(`notes-2.md`)은 그대로 둔다.
fn stable_message(msg: &str) -> String {
    let mut out = String::with_capacity(msg.len());
    for (i, part) in msg.split('`').enumerate() {
        if i > 0 {
            out.push('`');
        }
        if i % 2 == 1 {
            out.push_str(part);
            continue;
        }
        let mut in_num = false;
        for c in part.chars() {
            let numeric = c.is_ascii_digit() || (in_num && matches!(c, ',' | '.'));
            if numeric {
                if !in_num {
                    out.push('#');
                }
            } else {
                out.push(c);
            }
            in_num = numeric;
        }
    }
    out
}

/// 예전 형식(메시지 원문)으로 저장된 무시 키를 지금 형식으로. 세 번째 `|` 뒤가 메시지다.
pub fn migrate_ignore_key(key: &str) -> String {
    let mut parts = key.splitn(3, '|');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(code), Some(path), Some(msg)) if code != "repeat" => format!("{code}|{path}|{}", stable_message(msg)),
        _ => key.to_string(),
    }
}

pub fn code_label(code: &str) -> &'static str {
    match code {
        "encoding" => "인코딩",
        "max-lines" => "길이",
        "import-missing" | "import-cycle" | "import-depth" => "@import",
        "rule-glob" => "규칙 paths",
        "stale-path" => "없는 경로",
        "stale-command" => "없는 명령",
        "tool-mismatch" => "도구 불일치",
        "contradiction" => "상충",
        "dead-rule" => "불필요한 규칙",
        "local-not-ignored" => ".gitignore",
        "duplicate-line" => "중복 지시",
        "secret" => "비밀 값",
        "dir-tree" => "디렉터리 트리",
        "heading-duplicate" | "heading-skip" | "section-long" => "구조",
        "token-budget" => "토큰 예산",
        "index-overflow" | "index-dangling" | "index-beyond-cutoff" | "index-missing" | "memo-unindexed" => "색인",
        "memo-frontmatter" | "memo-name" | "memo-description" | "memo-type" => "frontmatter",
        "memo-similar" => "비슷한 메모리",
        "memo-old" => "오래된 메모리",
        "nested-store" => "별도 메모리 폴더",
        "vague-rule" => "모호한 지시",
        "emphasis-heavy" => "강조 과다",
        "placeholder" => "자리표시자",
        "personal-path" => "개인 경로",
        "link-missing" | "link-anchor" => "링크",
        "index-prose" => "색인",
        _ => "기타",
    }
}

pub(crate) fn finding(severity: Severity, code: &'static str, path: &Path, line: Option<usize>, message: impl Into<String>) -> Finding {
    Finding { severity, code, path: path.to_path_buf(), line, message: message.into(), fix: None }
}

use finding as f;

pub struct AuditOptions {
    /// `~/.claude/projects/*/memory` 목록 (흩어진 메모 폴더 점검용)
    pub project_dirs: Vec<ProjectMemoryDir>,
    pub now: SystemTime,
}

/// Snapshot 하나를 점검한다. 로드 계획을 여기서 만든다 — 분석(`analysis::analyze`)은 이미 만든 로드 계획으로 점검한다.
/// 규칙별 단위 테스트만 쓴다. GUI와 명령줄 도구는 `analyze` 결과의 점검 결과를 쓴다.
#[cfg(test)]
pub fn audit_with(snap: &Snapshot, opts: &AuditOptions) -> Vec<Finding> {
    let texts = Texts::default();
    audit_planned(snap, opts, &crate::discover::load_plan_with(snap, &texts), &texts)
}

/// 이미 계산한 로드 계획(`plan`)으로 점검한다. 토큰 예산 점검이 이 계획의 합계를 쓰므로 홈의 토큰 합계와 같다.
/// 파일 본문은 `texts`에서 얻는다 — 분석에서는 찾기 단계에서 읽어 둔 본문이다.
pub(crate) fn audit_planned(snap: &Snapshot, opts: &AuditOptions, plan: &[LoadRow], texts: &Texts) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut entry_texts: HashMap<PathBuf, Text> = HashMap::new();
    for e in snap.entries.iter().filter(|e| e.exists) {
        if let Some(t) = texts.get(&e.path) {
            if t.lossy {
                out.push(f(Severity::Warn, "encoding", &e.path, None, "UTF-8이 아닌 바이트가 있습니다. 해당 문자는 대체 문자(�)로 읽힙니다."));
            }
            entry_texts.insert(e.path.clone(), t);
        }
    }
    let facts = tooling::ProjectFacts::load(&snap.work_dir);

    for e in snap.entries.iter().filter(|e| e.exists) {
        let Some(text) = entry_texts.get(&e.path) else { continue };
        check_secrets(&e.path, text, &mut out);
        match e.kind {
            Kind::AutoTopic => wording::check_links(&e.path, text, texts, &mut out),
            Kind::AutoIndex => wording::check_index_prose(&e.path, text, &mut out),
            _ => {}
        }
        if !e.kind.is_instruction() {
            continue;
        }
        let shared = is_shared_kind(e.kind);
        wording::check_instruction(&e.path, text, shared, texts, &mut out);
        if e.lines > RECOMMENDED_MAX_LINES {
            out.push(f(
                Severity::Warn,
                "max-lines",
                &e.path,
                Some(RECOMMENDED_MAX_LINES + 1),
                format!(
                    "{}줄 — 권장 {}줄을 넘습니다. 길수록 컨텍스트를 더 쓰고 지시 준수율이 떨어집니다. `@경로`나 `.claude/rules/`로 나누세요.",
                    e.lines, RECOMMENDED_MAX_LINES
                ),
            ));
        }
        check_imports(&snap.locations, &e.path, text, texts, &mut out);
        check_structure(&e.path, text, &mut out);
        check_dir_tree(&e.path, text, &mut out);
        if matches!(e.kind, Kind::ProjectRule | Kind::UserRule) {
            for err in rules::from_text(&e.path, text).errors {
                out.push(f(Severity::Error, "rule-glob", &e.path, None, format!("잘못된 paths 패턴 {err}")));
            }
        }
        if matches!(e.kind, Kind::Project | Kind::ProjectDotClaude | Kind::Local | Kind::Subdir | Kind::ProjectRule) {
            check_stale_paths(&e.path, text, snap, &mut out);
            // 모노레포: `packages/web/CLAUDE.md`는 그 패키지의 package.json·Makefile을 기준으로 본다
            let sub_facts = (e.kind == Kind::Subdir)
                .then(|| e.path.parent().map(|d| tooling::ProjectFacts::load_nearest(d, &snap.work_dir)))
                .flatten();
            let facts = sub_facts.as_ref().unwrap_or(&facts);
            tooling::check_stale_commands(&e.path, text, facts, &mut out);
            tooling::check_tool_mismatch(&e.path, text, facts, &mut out);
            tooling::check_dead_rules(&e.path, text, facts, &mut out);
        }
        if e.kind == Kind::Local {
            check_local_ignored(&e.path, snap, &mut out);
        }
    }

    check_duplicates(snap, &entry_texts, &mut out);
    let startup: Vec<(PathBuf, &str)> = snap
        .entries
        .iter()
        .filter(|e| e.kind.is_instruction() && e.load == LoadMode::Startup)
        .filter_map(|e| entry_texts.get(&e.path).map(|t| (e.path.clone(), &**t)))
        .collect();
    tooling::check_contradictions(&startup, &facts, &mut out);
    check_auto_memory(snap, &entry_texts, opts, &mut out);
    check_token_budget(snap, plan, &mut out);
    check_nested_stores(snap, &opts.project_dirs, &mut out);

    out.sort_by(|a, b| a.severity.cmp(&b.severity).then(a.path.cmp(&b.path)).then(a.line.cmp(&b.line)));
    out
}

// ───────────────────────── 지시 파일 ─────────────────────────

fn check_imports(loc: &Locations, path: &Path, text: &str, texts: &Texts, out: &mut Vec<Finding>) {
    let mut flat = Vec::new();
    let tree = imports::tree_with(loc, path, text, texts);
    for t in &tree {
        t.walk(&mut flat);
    }
    for i in flat {
        // 직접 import만 원본 파일의 줄 번호가 의미 있다.
        let line = (i.depth == 1).then_some(i.line);
        if !i.exists {
            out.push(f(Severity::Error, "import-missing", path, line, format!("`@{}` — 가져올 파일이 없습니다", i.raw)));
        } else if i.cycle {
            out.push(f(Severity::Warn, "import-cycle", path, line, format!("`@{}` — 순환 참조입니다", i.raw)));
        } else if i.truncated {
            out.push(f(
                Severity::Warn,
                "import-depth",
                path,
                line,
                format!("`@{}` — 최대 {}단계를 넘어 그 안의 import는 읽히지 않습니다", i.raw, imports::MAX_IMPORT_DEPTH),
            ));
        }
    }
}

/// 인라인 코드 안의 상대 경로(`src/foo.rs` 같은)가 실제로 없으면 낡은 지시일 수 있다.
/// 산문 줄만 본다 (frontmatter·코드 블록·블록 주석 제외). 줄 번호는 파일 기준이다.
fn check_stale_paths(path: &Path, text: &str, snap: &Snapshot, out: &mut Vec<Finding>) {
    let mut bases: Vec<&Path> = vec![&snap.work_dir];
    if let Some(r) = &snap.git_root {
        bases.push(r);
    }
    if let Some(p) = path.parent() {
        bases.push(p);
    }
    for line in Doc::new(text).prose() {
        for span in line.code_spans() {
            let s = span.code.trim();
            if !looks_like_relative_path(s) {
                continue;
            }
            let clean = s.trim_start_matches("./");
            if !bases.iter().any(|b| b.join(clean).exists()) {
                out.push(f(Severity::Info, "stale-path", path, Some(line.no), format!("`{s}` — 이 경로가 없습니다. 지시가 오래되었을 수 있습니다.")));
            }
        }
    }
}

fn looks_like_relative_path(s: &str) -> bool {
    // `github.com/org/repo`처럼 첫 조각이 도메인이면 파일 경로가 아니다
    let first = s.split('/').next().unwrap_or("");
    let host_like = first.contains('.')
        && first.split('.').count() >= 2
        && first.split('.').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        && first.rsplit('.').next().is_some_and(|tld| {
            // 흔한 최상위 도메인만 (`src.old/x.rs` 같은 폴더 이름과 헷갈리지 않게)
            const TLDS: &[&str] = &[
                "com", "org", "net", "io", "dev", "rs", "co", "app", "ai", "me", "sh", "so", "gg", "xyz", "info", "tech", "cloud", "edu", "gov",
                "kr", "jp", "cn", "uk", "de", "fr", "eu", "us", "ca", "au", "in",
            ];
            TLDS.contains(&tld.to_ascii_lowercase().as_str())
        });
    if host_like {
        return false;
    }
    !s.is_empty()
        && s.contains('/')
        && !s.contains(char::is_whitespace)
        && !s.contains(['*', '?', '{', '<', '>', '$', '|', '(', '=', '@', ':'])
        && !s.starts_with(['/', '~', '-', '.'])
        || s.starts_with("./") && !s.contains(char::is_whitespace) && !s.contains(['*', '?', '{', '<', '>', '$'])
}

static SECRETS: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    [
        ("개인 키", r"-----BEGIN [A-Z ]*PRIVATE KEY-----"),
        ("Anthropic API 키", r"\bsk-ant-[A-Za-z0-9_\-]{20,}"),
        ("OpenAI API 키", r"\bsk-(?:proj-)?[A-Za-z0-9]{20,}"),
        ("AWS 액세스 키", r"\bAKIA[0-9A-Z]{16}\b"),
        ("GitHub 토큰", r"\b(?:gh[pousr]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{22,})"),
        ("Slack 토큰", r"\bxox[abprs]-[A-Za-z0-9\-]{10,}"),
        ("Google API 키", r"\bAIza[0-9A-Za-z_\-]{35}\b"),
        ("Stripe 키", r"\b[rs]k_live_[0-9A-Za-z]{20,}"),
        ("npm 토큰", r"\bnpm_[A-Za-z0-9]{36}\b"),
    ]
    .into_iter()
    .map(|(n, p)| (n, Regex::new(p).unwrap()))
    .collect()
});

/// 메모리 파일은 매 세션 컨텍스트에 들어가므로 비밀 값이 있으면 안 된다. 앞 6자만 보여 준다.
fn check_secrets(path: &Path, text: &str, out: &mut Vec<Finding>) {
    for (idx, line) in text.lines().enumerate() {
        for (name, re) in SECRETS.iter() {
            if let Some(m) = re.find(line) {
                let prefix: String = m.as_str().chars().take(6).collect();
                out.push(f(
                    Severity::Error,
                    "secret",
                    path,
                    Some(idx + 1),
                    format!("{name}로 보이는 값 (`{prefix}…`) — 메모리 파일은 매 세션 Claude에게 전달됩니다. 삭제하고 키를 교체하세요."),
                ));
                break; // 한 줄에 하나만
            }
        }
    }
}

/// `├──` 같은 디렉터리 트리는 Claude가 직접 볼 수 있고 금방 낡는다.
/// 트리는 대개 코드 블록 안에 있으므로 산문 줄과 코드 줄을 본다 (frontmatter·블록 주석 제외).
fn check_dir_tree(path: &Path, text: &str, out: &mut Vec<Finding>) {
    let tree_lines: Vec<usize> = Doc::new(text)
        .prose_and_code()
        .filter(|l| ["├──", "└──", "|-- ", "`-- "].iter().any(|m| l.text.contains(m)))
        .map(|l| l.no)
        .collect();
    if tree_lines.len() >= 3 {
        out.push(f(
            Severity::Info,
            "dir-tree",
            path,
            tree_lines.first().copied(),
            format!("디렉터리 트리 {}줄 — Claude는 파일 구조를 직접 볼 수 있어 토큰 낭비가 되기 쉽고 금방 실제와 달라집니다. 핵심 폴더만 한 줄씩 설명하세요.", tree_lines.len()),
        ));
    }
}

/// 제목 중복, 제목 단계 건너뛰기, 너무 긴 섹션. 섹션 길이에 블록 주석 줄은 넣지 않는다.
fn check_structure(path: &Path, text: &str, out: &mut Vec<Finding>) {
    let doc = Doc::new(text);
    let mut headings: Vec<(usize, usize, String)> = Vec::new(); // (줄, 단계, 제목)
    for l in doc.prose() {
        let hashes = l.text.chars().take_while(|c| *c == '#').count();
        if (1..=6).contains(&hashes) && l.text[hashes..].starts_with(' ') {
            headings.push((l.no, hashes, l.text[hashes..].trim().to_string()));
        }
    }
    let mut seen: HashMap<(usize, String), usize> = HashMap::new();
    let mut prev_level: Option<usize> = None;
    for (n, level, title) in &headings {
        let key = (*level, title.to_lowercase());
        if let Some(first) = seen.get(&key) {
            out.push(f(Severity::Info, "heading-duplicate", path, Some(*n), format!("제목 `{title}`이(가) {first}번째 줄에도 있습니다 — 한 섹션으로 합치세요")));
        } else {
            seen.insert(key, *n);
        }
        if let Some(p) = prev_level
            && *level > p + 1 {
                out.push(f(Severity::Info, "heading-skip", path, Some(*n), format!("제목 단계가 {p}단계에서 {level}단계로 건너뜁니다")));
            }
        prev_level = Some(*level);
    }
    let total = doc.lines().len();
    for (i, (n, _, title)) in headings.iter().enumerate() {
        let end = headings.get(i + 1).map(|h| h.0).unwrap_or(total + 1);
        // 제목 다음 줄부터 다음 제목 앞까지 (줄 번호 n은 1부터이므로 인덱스 n이 다음 줄)
        let len = doc.lines()[*n..end - 1].iter().filter(|l| l.kind != LineKind::Comment).count();
        if len > SECTION_MAX_LINES {
            out.push(f(
                Severity::Info,
                "section-long",
                path,
                Some(*n),
                format!("섹션 `{title}`이(가) {len}줄입니다 (권장 {SECTION_MAX_LINES}줄 이하) — 별도 파일로 분리하고 `@경로`로 가져오거나 `.claude/rules/`로 옮기세요"),
            ));
        }
    }
}

fn check_local_ignored(path: &Path, _snap: &Snapshot, out: &mut Vec<Finding>) {
    // 워크트리라도 그 작업 트리 자신의 맨 위 폴더를 기준으로 본다 (주 저장소 루트를 쓰면 경로가 어긋난다).
    let Some(top) = path.parent().and_then(paths::git_top) else { return };
    let Ok(rel) = path.strip_prefix(&top) else { return };
    let (global, _) = ignore::gitignore::Gitignore::global();
    if git_ignored(&top, rel, Some(&global)) {
        return;
    }
    let entry = rel.to_string_lossy().replace('\\', "/");
    out.push(
        f(Severity::Warn, "local-not-ignored", path, None, "CLAUDE.local.md가 .gitignore에 없습니다. 나만 쓰는 파일이 커밋될 수 있습니다.")
            .with_fix(Fix::AppendLine { path: top.join(".gitignore"), text: entry }),
    );
}

/// git이 `rel`(작업 트리 `top` 기준 상대 경로)을 무시하는가.
/// 우선순위: 가까운 폴더의 .gitignore → 바깥 .gitignore → .git/info/exclude → 전역 excludesFile.
fn git_ignored(top: &Path, rel: &Path, global: Option<&ignore::gitignore::Gitignore>) -> bool {
    use ignore::Match;
    let decide = |m: Match<&ignore::gitignore::Glob>| match m {
        Match::Ignore(_) => Some(true),
        Match::Whitelist(_) => Some(false),
        Match::None => None,
    };
    if rel.has_root() {
        return false;
    }
    for d in rel.parent().map(Path::ancestors).into_iter().flatten() {
        let dir = top.join(d);
        let (m, _) = ignore::gitignore::Gitignore::new(dir.join(".gitignore"));
        let Ok(sub) = rel.strip_prefix(d) else { continue };
        if let Some(v) = decide(m.matched_path_or_any_parents(sub, false)) {
            return v;
        }
    }
    if let Some(common) = paths::git_common_dir(top) {
        let mut b = ignore::gitignore::GitignoreBuilder::new(top);
        b.add(common.join("info").join("exclude"));
        if let Ok(m) = b.build()
            && let Some(v) = decide(m.matched_path_or_any_parents(rel, false))
        {
            return v;
        }
    }
    global.and_then(|g| decide(g.matched_path_or_any_parents(rel, false))).unwrap_or(false)
}

fn normalize_line(l: &str) -> Option<String> {
    let t = l.trim().trim_start_matches(['-', '*', '+', '>']).trim();
    // 표의 줄(`| a | b |`)·구분선·HTML 태그는 지시가 아니라 모양이다. 지우면 표가 깨진다.
    let structural = t.starts_with('|') || t.starts_with('<') || !t.chars().any(char::is_alphanumeric);
    // 산문 줄만 들어오지만, 목록·인용 안의 울타리(`- ```bash`)는 문서 module이 울타리로 보지 않으므로 여기서 거른다
    if structural || t.chars().count() < 12 || t.starts_with('#') || t.starts_with("```") || t.starts_with('@') {
        return None;
    }
    Some(t.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase())
}

/// 세션 시작 시 함께 읽히는 지시 파일들 사이에 같은 줄이 반복되는지. 이어 붙여 읽히므로 중복·충돌을 정리해야 한다.
fn check_duplicates(snap: &Snapshot, entry_texts: &HashMap<PathBuf, Text>, out: &mut Vec<Finding>) {
    // 키 → (처음 나온 파일, 줄 번호, 줄 원문, 종류)
    let mut seen: HashMap<String, (PathBuf, usize, String, Kind)> = HashMap::new();
    let mut reported_first: std::collections::HashSet<(PathBuf, usize)> = std::collections::HashSet::new();
    for e in snap.entries.iter().filter(|e| e.kind.is_instruction() && e.load == LoadMode::Startup) {
        let Some(text) = entry_texts.get(&e.path) else { continue };
        for line in Doc::new(text).prose() {
            let Some(key) = normalize_line(line.text) else { continue };
            match seen.get(&key) {
                Some((p, l, first_line, first_kind)) if p != &e.path || *l != line.no => {
                    let where_ = |p: &Path, l: usize| if p == e.path { format!("같은 파일 {l}번째 줄") } else { format!("{}:{l}", paths::display(p)) };
                    // 상위 폴더 CLAUDE.md(모노레포의 루트 파일 등)와 관리 정책도 내가 함부로 지우면 안 되는 파일로 본다
                    let later_protected = is_shared_kind(e.kind) || matches!(e.kind, Kind::Ancestor | Kind::Managed);
                    if later_protected && !is_shared_kind(*first_kind) {
                        // 나중 것을 지우면 팀원이 지시를 잃는다. 내 개인 파일 쪽 줄을 지우게 하고,
                        // 앞의 것도 고칠 수 없는 파일(관리 정책·상위 폴더)이면 알리기만 한다.
                        // 개인 줄 하나가 공유 파일 여러 곳과 겹쳐도 한 번만 알린다 (같은 수정이 두 번 잡히지 않게).
                        if !reported_first.insert((p.clone(), *l)) {
                            continue;
                        }
                        // 지워도 되는 건 이 프로젝트에만 쓰는 개인 파일(CLAUDE.local.md)뿐이다.
                        // ~/.claude/CLAUDE.md·~/.claude/rules는 모든 프로젝트에 적용되므로 여기서 지우면 다른 프로젝트가 지시를 잃는다.
                        let personal = matches!(first_kind, Kind::Local);
                        let msg = if matches!(first_kind, Kind::User | Kind::UserRule) {
                            format!("중복 지시 — 이 프로젝트의 {}에도 같은 내용이 있습니다. 어느 쪽에 둘지 정하세요", where_(&e.path, line.no))
                        } else {
                            format!("중복 지시 — {}에도 같은 내용이 있습니다", where_(&e.path, line.no))
                        };
                        let mut finding = f(Severity::Warn, "duplicate-line", p, Some(*l), msg);
                        if personal {
                            finding = finding.with_fix(Fix::DeleteLine { path: p.clone(), line: *l, expect: first_line.clone() });
                        }
                        out.push(finding);
                    } else if matches!(e.kind, Kind::Ancestor | Kind::Managed)
                        || matches!(e.kind, Kind::User | Kind::UserRule) && !matches!(first_kind, Kind::User | Kind::UserRule)
                    {
                        // 관리 정책과 겹치는 ~/.claude/CLAUDE.md 줄도 지우지 않는다: 그 정책이 없는 다른 PC에서는 지시가 사라진다
                        out.push(f(Severity::Warn, "duplicate-line", &e.path, Some(line.no), format!("중복 지시 — {}에도 같은 내용이 있습니다", where_(p, *l))));
                    } else {
                        out.push(
                            f(Severity::Warn, "duplicate-line", &e.path, Some(line.no), format!("중복 지시 — {}에도 같은 내용이 있습니다", where_(p, *l)))
                                .with_fix(Fix::DeleteLine { path: e.path.clone(), line: line.no, expect: line.text.to_string() }),
                        );
                    }
                }
                Some(_) => {}
                None => {
                    seen.insert(key, (e.path.clone(), line.no, line.text.to_string(), e.kind));
                }
            }
        }
    }
}

/// git에 커밋되어 팀원과 함께 쓰는 지시 파일인가.
fn is_shared_kind(k: Kind) -> bool {
    matches!(k, Kind::Project | Kind::ProjectDotClaude | Kind::ProjectRule | Kind::Subdir)
}

/// 세션마다 항상 로드되는 분량이 예산을 넘는지.
fn check_token_budget(snap: &Snapshot, rows: &[LoadRow], out: &mut Vec<Finding>) {
    let total: usize = rows.iter().map(|r| r.tokens).sum();
    if total <= ALWAYS_LOADED_TOKEN_BUDGET {
        return;
    }
    let mut biggest: Vec<_> = rows.iter().filter(|r| r.tokens > 0).collect();
    biggest.sort_by_key(|r| std::cmp::Reverse(r.tokens));
    let top: Vec<String> = biggest
        .iter()
        .take(3)
        .map(|r| format!("{} {}", r.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), r.tokens))
        .collect();
    out.push(f(
        Severity::Warn,
        "token-budget",
        &snap.work_dir,
        None,
        format!(
            "매 세션 읽히는 지시와 색인이 약 {total} 토큰으로 권장량 {ALWAYS_LOADED_TOKEN_BUDGET}을 넘습니다. 큰 파일: {} — 필요할 때만 읽히는 `.claude/rules/`(paths 지정)나 하위 폴더 CLAUDE.md로 옮기세요.",
            top.join(", ")
        ),
    ));
}

// ───────────────────────── 자동 메모리 ─────────────────────────

fn check_auto_memory(snap: &Snapshot, entry_texts: &HashMap<PathBuf, Text>, opts: &AuditOptions, out: &mut Vec<Finding>) {
    let index_path = snap.auto_dir.join(memfolder::INDEX_FILE);
    let topics: Vec<_> = snap.of_kind(Kind::AutoTopic).filter_map(|e| e.topic.as_ref()).collect();
    let index_text = entry_texts.get(&index_path);

    if let Some(text) = index_text {
        let index = Index::new(text);
        let cutoff = index.cutoff();
        if let Some(c) = &cutoff {
            let reason = match c.reason {
                memindex::CutReason::Lines => format!("{}줄", memindex::MAX_LINES),
                memindex::CutReason::Bytes => format!("{}KB", memindex::MAX_BYTES / 1024),
            };
            out.push(f(
                Severity::Warn,
                "index-overflow",
                &index_path,
                Some(c.first_cut_line),
                format!("MEMORY.md가 {reason} 한도를 넘어 {}번째 줄부터는 세션을 시작할 때 읽히지 않습니다. 색인을 한 줄 요약으로 줄이세요.", c.first_cut_line),
            ));
        }
        // 줄 지우기 수정은 줄마다 하나만 (같은 메모를 두 번 가리키는 줄도)
        let mut fixed_lines = Vec::new();
        for en in index.entries() {
            // en.target은 꺾쇠·제목·앵커·%20을 정리한 경로다
            let target = snap.auto_dir.join(&en.target);
            if !target.is_file() {
                let mut finding = f(Severity::Error, "index-dangling", &index_path, Some(en.line), format!("색인 항목 `{}`이(가) 가리키는 파일이 없습니다", en.target));
                // 줄을 통째로 지우는 빠른 수정은 그 줄이 이 항목의 메모만 가리킬 때만 (메모 지우기와 같은 규칙)
                if !fixed_lines.contains(&en.line) && index.only_points_at(en.line, &en.target) {
                    fixed_lines.push(en.line);
                    let expect = index.line(en.line).unwrap_or_default().to_string();
                    finding = finding.with_fix(Fix::DeleteLine { path: index_path.clone(), line: en.line, expect });
                }
                out.push(finding);
            } else if cutoff.as_ref().is_some_and(|c| en.line >= c.first_cut_line) {
                out.push(f(Severity::Info, "index-beyond-cutoff", &index_path, Some(en.line), format!("`{}` — 한도 밖이라 세션을 시작할 때 보이지 않는 메모리입니다", en.target)));
            }
        }
        for t in &topics {
            if !index.has(&t.file_name) {
                let line = memfolder::index_line_of(t);
                out.push(
                    f(Severity::Warn, "memo-unindexed", &t.path, None, "MEMORY.md 색인에 없는 메모리입니다. Claude가 이 메모리가 있는지 알기 어렵습니다.")
                        .with_fix(Fix::IndexLine { index: index_path.clone(), text: line }),
                );
            }
        }
    } else if !topics.is_empty() {
        out.push(f(Severity::Warn, "index-missing", &index_path, None, "메모리 파일은 있는데 MEMORY.md 색인이 없습니다."));
    }

    for t in &topics {
        let text = entry_texts.get(&t.path).map(|t| &**t).unwrap_or("");
        check_stale_paths(&t.path, text, snap, out);
        if let Some(mt) = fsutil::mtime(&t.path) {
            let age = opts.now.duration_since(mt).unwrap_or(Duration::ZERO);
            let days = age.as_secs() / 86_400;
            if days >= OLD_MEMO_DAYS {
                out.push(f(Severity::Info, "memo-old", &t.path, None, format!("{days}일 동안 바뀌지 않은 메모리입니다. 아직 맞는 내용인지 확인하세요.")));
            }
        }
        if !t.has_frontmatter {
            let name = t.file_name.trim_end_matches(".md");
            // 설명은 Claude가 읽는 첫 산문 줄에서 (블록 주석 줄과 가로줄은 건너뛴다)
            let desc: String = Doc::new(text).prose().map(|l| l.text.trim()).find(|l| !l.is_empty() && !is_thematic_break(l)).unwrap_or("").trim_start_matches('#').trim().chars().take(80).collect();
            let fm = format!("---\nname: {}\ndescription: {}\n---\n\n", frontmatter::yaml_scalar(name), frontmatter::yaml_scalar(&desc));
            out.push(
                f(Severity::Warn, "memo-frontmatter", &t.path, Some(1), "frontmatter(---)가 없습니다. name·description·type을 추가하세요.")
                    .with_fix(Fix::Prepend { path: t.path.clone(), text: fm }),
            );
            continue;
        }
        if t.name.is_none() {
            out.push(f(Severity::Info, "memo-name", &t.path, None, "frontmatter에 name이 없습니다"));
        }
        if t.description.is_none() {
            out.push(f(Severity::Warn, "memo-description", &t.path, None, "frontmatter에 description이 없습니다. 관련성 판단에 쓰이는 한 줄 요약입니다."));
        }
        match (&t.type_raw, t.mem_type()) {
            (None, _) => out.push(f(Severity::Warn, "memo-type", &t.path, None, "frontmatter에 type이 없습니다 (user · feedback · project · reference)")),
            (Some(raw), None) => out.push(f(
                Severity::Warn,
                "memo-type",
                &t.path,
                None,
                format!(
                    "알 수 없는 type `{raw}` — {} 중 하나여야 합니다",
                    MemType::ALL.iter().map(|m| m.as_str()).collect::<Vec<_>>().join(" · ")
                ),
            )),
            _ => {}
        }
    }

    check_similar_memos(&topics.iter().map(|t| t.path.clone()).collect::<Vec<_>>(), entry_texts, out);
}

/// Markdown 가로줄 (`---`, `***`, `___`, 사이 공백 허용).
fn is_thematic_break(line: &str) -> bool {
    let marks: Vec<char> = line.chars().filter(|c| !c.is_whitespace()).collect();
    marks.len() >= 3 && matches!(marks[0], '-' | '*' | '_') && marks.iter().all(|c| *c == marks[0])
}

fn trigrams(s: &str) -> HashSet<[char; 3]> {
    let norm: Vec<char> = s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase().chars().collect();
    norm.windows(3).map(|w| [w[0], w[1], w[2]]).collect()
}

pub fn similarity(a: &str, b: &str) -> f64 {
    gram_similarity(&trigrams(a), &trigrams(b))
}

/// 미리 만든 3글자 묶음 집합끼리의 비슷한 정도(0~1).
fn gram_similarity(ta: &HashSet<[char; 3]>, tb: &HashSet<[char; 3]>) -> f64 {
    if ta.is_empty() || tb.is_empty() {
        return 0.0;
    }
    let (small, large) = if ta.len() <= tb.len() { (ta, tb) } else { (tb, ta) };
    let inter = small.iter().filter(|g| large.contains(*g)).count() as f64;
    let union = (ta.len() + tb.len()) as f64 - inter;
    inter / union
}

/// Claude가 받는 메모 본문: frontmatter와 블록 주석 줄을 뺀 나머지.
fn memo_body_for_claude(text: &str) -> String {
    let lines = Doc::new(text).lines().iter().filter(|l| !matches!(l.kind, LineKind::Frontmatter | LineKind::Comment)).map(|l| l.text).collect::<Vec<_>>();
    lines.join("\n").trim().to_string()
}

/// 본문이 거의 같은 메모 쌍 (나중 파일에 표시). Claude가 받는 본문끼리 비교한다.
fn check_similar_memos(topics: &[PathBuf], entry_texts: &HashMap<PathBuf, Text>, out: &mut Vec<Finding>) {
    // 3글자 묶음 집합은 메모마다 한 번만 만든다(쌍마다 다시 만들면 메모 수백 개에서 분석이 수십 초 걸린다).
    let bodies: Vec<(&PathBuf, HashSet<[char; 3]>)> = topics
        .iter()
        .filter_map(|p| entry_texts.get(p).map(|t| (p, memo_body_for_claude(t))))
        .filter(|(_, b)| b.chars().count() >= 40)
        .map(|(p, b)| (p, trigrams(&b)))
        .collect();
    for i in 0..bodies.len() {
        for j in 0..i {
            let s = gram_similarity(&bodies[i].1, &bodies[j].1);
            if s >= SIMILAR_MEMO_THRESHOLD {
                let other = bodies[j].0.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                out.push(f(
                    Severity::Warn,
                    "memo-similar",
                    bodies[i].0,
                    None,
                    format!("`{other}`와 내용이 {:.0}% 비슷합니다 — 하나로 합치고 나머지는 삭제하세요", s * 100.0),
                ));
            }
        }
    }
}

/// 저장소 하위 폴더에서 Claude Code를 실행하면 그 폴더 키로 별도 메모 폴더가 생긴다 (mem-gui의 "striped store").
/// 그 메모는 정확히 그 폴더에서 시작한 세션에만 로드되므로 대개 잘못 놓인 메모다.
pub fn nested_stores(snap: &Snapshot, dirs: &[ProjectMemoryDir]) -> Vec<(PathBuf, ProjectMemoryDir)> {
    let root = snap.git_root.clone().unwrap_or_else(|| snap.work_dir.clone());
    let wanted: HashMap<&str, &ProjectMemoryDir> = dirs
        .iter()
        .filter(|d| d.file_count > 0 && paths::absolutize(&d.memory_dir) != paths::absolutize(&snap.auto_dir))
        .map(|d| (d.key.as_str(), d))
        .collect();
    if wanted.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let walker = ignore::WalkBuilder::new(&root).max_depth(Some(6)).hidden(true).build();
    for e in walker.flatten() {
        if e.depth() == 0 || !e.file_type().is_some_and(|t| t.is_dir()) {
            continue;
        }
        let key = paths::project_key(e.path());
        if let Some(d) = wanted.get(key.as_str()) {
            out.push((e.path().to_path_buf(), (*d).clone()));
        }
    }
    out
}

fn check_nested_stores(snap: &Snapshot, dirs: &[ProjectMemoryDir], out: &mut Vec<Finding>) {
    for (sub, d) in nested_stores(snap, dirs) {
        let rel = sub.strip_prefix(snap.git_root.as_ref().unwrap_or(&snap.work_dir)).unwrap_or(&sub);
        out.push(f(
            Severity::Info,
            "nested-store",
            &d.memory_dir,
            None,
            format!(
                "하위 폴더 `{}`에서 Claude Code를 실행해 생긴 별도 메모리 폴더입니다 (메모리 {}개). 이 메모리는 그 폴더에서 시작한 세션에만 읽힙니다.",
                rel.display(),
                d.file_count
            ),
        ));
    }
}

pub fn count_by_path(findings: &[Finding]) -> HashMap<PathBuf, (usize, Severity)> {
    let mut m: HashMap<PathBuf, (usize, Severity)> = HashMap::new();
    for x in findings {
        let e = m.entry(x.path.clone()).or_insert((0, x.severity));
        e.0 += 1;
        if x.severity < e.1 {
            e.1 = x.severity;
        }
    }
    m
}

/// 점검 결과를 Markdown 보고서로 (PR 댓글·이슈에 붙여 넣기용).
pub fn to_markdown(findings: &[&Finding], work_dir: &Path) -> String {
    let mut s = format!("## 메모리 점검 결과 — {}\n\n", paths::display(work_dir));
    let count = |sev: Severity| findings.iter().filter(|f| f.severity == sev).count();
    s.push_str(&format!(
        "오류 {} · 경고 {} · 참고 {}\n\n| 수준 | 규칙 | 파일 | 줄 | 내용 |\n| --- | --- | --- | --- | --- |\n",
        count(Severity::Error),
        count(Severity::Warn),
        count(Severity::Info)
    ));
    for x in findings {
        let file = x.path.strip_prefix(work_dir).map(|p| p.display().to_string()).unwrap_or_else(|_| paths::display(&x.path));
        s.push_str(&format!(
            "| {} | {} | `{}` | {} | {} |\n",
            x.severity.label(),
            code_label(x.code),
            if file.is_empty() { ".".into() } else { file },
            x.line.map(|l| l.to_string()).unwrap_or_default(),
            x.message.replace('|', "\\|")
        ));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discover::discover;
    use std::fs;

    fn opts() -> AuditOptions {
        AuditOptions { project_dirs: Vec::new(), now: SystemTime::now() }
    }

    fn tmpdir(name: &str) -> PathBuf {
        let t = paths::absolutize(&std::env::temp_dir()).join(format!("lorellin-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        fs::create_dir_all(&t).unwrap();
        t
    }

    #[test]
    fn local_ignore_in_worktree_and_exclude() {
        let tmp = tmpdir("local-ignore");
        let (main, wt) = (tmp.join("main"), tmp.join("wt"));
        fs::create_dir_all(main.join(".git/worktrees/wt")).unwrap();
        fs::create_dir_all(main.join(".git/info")).unwrap();
        fs::write(main.join(".git/worktrees/wt/commondir"), "../..\n").unwrap();
        fs::write(main.join(".gitignore"), "target/\n").unwrap();
        fs::create_dir_all(&wt).unwrap();
        fs::write(wt.join(".git"), "gitdir: ../main/.git/worktrees/wt\n").unwrap();
        fs::write(wt.join("CLAUDE.local.md"), "- 나만\n").unwrap();

        // 워크트리가 주 저장소 바깥에 있어도 터지지 않고, 고치기는 워크트리의 .gitignore를 가리킨다
        let s = discover(&Locations::at(&tmp.join("loc")), &wt, Some(&tmp.join("mem")));
        let mut out = Vec::new();
        check_local_ignored(&wt.join("CLAUDE.local.md"), &s, &mut out);
        if let Some(Fix::AppendLine { path, text }) = out.first().and_then(|x| x.fix.clone()) {
            assert_eq!(path, wt.join(".gitignore"));
            assert_eq!(text, "CLAUDE.local.md");
        }
        let rel = Path::new("CLAUDE.local.md");
        assert!(!git_ignored(&wt, rel, None));
        // 공용 git 폴더의 info/exclude에 있으면 무시된 것으로 본다
        fs::write(main.join(".git/info/exclude"), "CLAUDE.local.md\n").unwrap();
        assert!(git_ignored(&wt, rel, None));
        // 하위 폴더 .gitignore의 ! 예외가 이긴다
        fs::create_dir_all(wt.join("sub")).unwrap();
        fs::write(wt.join("sub/.gitignore"), "!CLAUDE.local.md\n").unwrap();
        assert!(!git_ignored(&wt, Path::new("sub/CLAUDE.local.md"), None));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn duplicate_never_deletes_from_shared_file() {
        let tmp = tmpdir("dup-shared");
        let proj = tmp.join("proj");
        fs::create_dir_all(&proj).unwrap();
        let user = tmp.join("user-CLAUDE.md");
        fs::write(&user, "- PR 전에 항상 cargo clippy를 돌린다
").unwrap();
        fs::write(proj.join("CLAUDE.md"), "# 팀
- PR 전에 항상 cargo clippy를 돌린다
").unwrap();
        let mut snap = discover(&Locations::at(&tmp.join("loc")), &proj, Some(&tmp.join("mem")));
        let e = crate::discover::Entry { kind: Kind::User, path: user.clone(), exists: true, load: LoadMode::Startup, rule_patterns: Vec::new(), topic: None, lines: 1, bytes: 10, mtime: None };
        snap.entries.insert(0, e);
        // 같은 줄이 무조건 읽히는 공유 규칙에도 있음 → 개인 줄 수정은 한 번만
        fs::create_dir_all(proj.join(".claude/rules")).unwrap();
        fs::write(proj.join(".claude/rules/x.md"), "- PR 전에 항상 cargo clippy를 돌린다
").unwrap();
        let rule = crate::discover::Entry { kind: Kind::ProjectRule, path: proj.join(".claude/rules/x.md"), exists: true, load: LoadMode::Startup, rule_patterns: Vec::new(), topic: None, lines: 1, bytes: 10, mtime: None };
        snap.entries.push(rule);
        // 상위 폴더 파일(모노레포 루트)과 겹쳐도 그쪽은 지우지 않는다
        let anc = tmp.join("ANCESTOR.md");
        fs::write(&anc, "- PR 전에 항상 cargo clippy를 돌린다
").unwrap();
        snap.entries.insert(1, crate::discover::Entry { kind: Kind::Ancestor, path: anc.clone(), exists: true, load: LoadMode::Startup, rule_patterns: Vec::new(), topic: None, lines: 1, bytes: 10, mtime: None });
        let found = audit_with(&snap, &opts());
        let dup: Vec<_> = found.iter().filter(|x| x.code == "duplicate-line").collect();
        assert_eq!(dup.len(), 1);
        assert_eq!(dup[0].path, user, "모든 프로젝트용 파일에 알리되");
        assert!(dup[0].fix.is_none(), "모든 프로젝트용 파일도 자동으로 지우지 않는다");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn stale_path_in_memo_points_at_file_line() {
        let tmp = tmpdir("memo-line");
        let (proj, mem) = (tmp.join("proj"), tmp.join("mem"));
        fs::create_dir_all(&proj).unwrap();
        fs::create_dir_all(&mem).unwrap();
        fs::write(mem.join("MEMORY.md"), "- [n](n.md)
").unwrap();
        fs::write(mem.join("n.md"), "---
name: n
description: d
type: project
---

`src/gone.rs` 참고
").unwrap();
        let found = audit_with(&discover(&Locations::at(&tmp.join("loc")), &proj, Some(&mem)), &opts());
        let hit = found.iter().find(|x| x.code == "stale-path").expect("stale-path");
        assert_eq!(hit.line, Some(7));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn stale_path_in_inline_code_after_unpaired_backtick() {
        let tmp = tmpdir("stale-unpaired");
        let proj = tmp.join("proj");
        fs::create_dir_all(&proj).unwrap();
        fs::write(proj.join("CLAUDE.md"), "# 개요\n짝 없는 백틱 ``` 묶음이 있어도 `src/gone.rs` 경로를 본다\n").unwrap();
        let found = audit_with(&discover(&Locations::at(&tmp.join("loc")), &proj, Some(&tmp.join("mem"))), &opts());
        let hits: Vec<_> = found.iter().filter(|x| x.code == "stale-path").collect();
        assert_eq!(hits.len(), 1, "짝 없는 백틱이 있어도 인라인 코드 경로를 찾아야 한다: {hits:?}");
        assert_eq!(hits[0].line, Some(2));
        assert!(hits[0].message.contains("`src/gone.rs`"), "{}", hits[0].message);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn rule_frontmatter_is_not_checked_for_stale_paths() {
        let tmp = tmpdir("rule-fm");
        let proj = tmp.join("proj");
        fs::create_dir_all(proj.join(".claude/rules")).unwrap();
        fs::write(
            proj.join(".claude/rules/api.md"),
            "---\ndescription: `src/old-api/` 아래 규칙\npaths:\n  - \"src/old-api/**\"\n---\n\n`src/gone.rs`를 고칠 때는 테스트를 먼저 쓴다\n",
        )
        .unwrap();
        let found = audit_with(&discover(&Locations::at(&tmp.join("loc")), &proj, Some(&tmp.join("mem"))), &opts());
        let lines: Vec<_> = found.iter().filter(|x| x.code == "stale-path").map(|x| x.line).collect();
        assert_eq!(lines, vec![Some(7)], "frontmatter 줄은 점검하지 않고, 본문 줄 번호는 파일 기준이다");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn block_comment_skips_stale_paths_but_not_secrets() {
        let tmp = tmpdir("comment-secret");
        let proj = tmp.join("proj");
        fs::create_dir_all(&proj).unwrap();
        let fake_key = format!("sk-ant-{}", "b".repeat(30));
        fs::write(proj.join("CLAUDE.md"), format!("# 개요\n<!--\n나중에 `src/gone.rs` 정리\n키: {fake_key}\n-->\n`src/also-gone.rs` 참고\n")).unwrap();
        let found = audit_with(&discover(&Locations::at(&tmp.join("loc")), &proj, Some(&tmp.join("mem"))), &opts());
        let at = |code: &str| found.iter().filter(|x| x.code == code).map(|x| x.line).collect::<Vec<_>>();
        assert_eq!(at("stale-path"), vec![Some(6)], "블록 주석 안 경로는 점검하지 않고, 주석 밖 경로는 점검한다");
        assert_eq!(at("secret"), vec![Some(4)], "블록 주석 안의 비밀값도 경고한다");
        let _ = fs::remove_dir_all(&tmp);
    }

    /// 임시 폴더에 작업 폴더(`files`)와 메모 폴더(`memos`)를 만들고 점검한다.
    fn audit_files(name: &str, files: &[(&str, &str)], memos: &[(&str, &str)]) -> Vec<Finding> {
        let tmp = tmpdir(name);
        let (proj, mem) = (tmp.join("proj"), tmp.join("mem"));
        for (dir, list) in [(&proj, files), (&mem, memos)] {
            fs::create_dir_all(dir).unwrap();
            for (p, text) in list {
                fs::write(dir.join(p), text).unwrap();
            }
        }
        let found = audit_with(&discover(&Locations::at(&tmp.join("loc")), &proj, Some(&mem)), &opts());
        let _ = fs::remove_dir_all(&tmp);
        found
    }

    fn lines_of(found: &[Finding], code: &str) -> Vec<Option<usize>> {
        found.iter().filter(|x| x.code == code).map(|x| x.line).collect()
    }

    #[test]
    fn block_comment_lines_skip_tool_rival_and_tree_checks_but_same_lines_outside_are_checked() {
        let inner = "- 설치: `pnpm install`\n- 테스트는 Jest로 작성한다\nsrc/\n├── a\n├── b\n└── c\n";
        let run = |name: &str, claude: &str| {
            let files = [("package-lock.json", "{}"), ("package.json", r#"{"devDependencies":{"vitest":"1"}}"#), ("CLAUDE.md", claude)];
            audit_files(name, &files, &[])
        };
        let inside = run("comment-tools-in", &format!("# 개요\n<!--\n{inner}-->\n- 테스트: `vitest run`\n"));
        for code in ["tool-mismatch", "contradiction", "dir-tree"] {
            assert_eq!(lines_of(&inside, code), vec![], "블록 주석 안 줄에는 {code}가 없다");
        }
        let outside = run("comment-tools-out", &format!("# 개요\n{inner}- 테스트: `vitest run`\n"));
        assert_eq!(lines_of(&outside, "tool-mismatch"), vec![Some(2), Some(3)], "pnpm·jest 줄");
        assert_eq!(lines_of(&outside, "contradiction"), vec![Some(8)], "나중에 나오는 vitest 줄");
        assert_eq!(lines_of(&outside, "dir-tree"), vec![Some(5)]);
    }

    #[test]
    fn section_length_does_not_count_block_comment_lines() {
        let many: String = (0..90).map(|i| format!("- 항목 {i}번\n")).collect();
        let inside = audit_files("section-in", &[("CLAUDE.md", &format!("# 긴 섹션\n<!--\n{many}-->\n- 끝\n"))], &[]);
        assert_eq!(lines_of(&inside, "section-long"), vec![], "주석 줄은 섹션 길이에 넣지 않는다");
        let outside = audit_files("section-out", &[("CLAUDE.md", &format!("# 긴 섹션\n{many}- 끝\n"))], &[]);
        assert_eq!(lines_of(&outside, "section-long"), vec![Some(1)]);
    }

    #[test]
    fn similar_memos_compare_the_text_claude_receives() {
        let shared = "배포 체크리스트: 마이그레이션을 먼저 돌리고, 캐시를 비우고, 헬스 체크가 초록색인지 본 뒤에 트래픽을 옮긴다. \
            스테이징에서 같은 순서로 한 번 연습하고, 실패하면 이전 이미지 태그로 되돌린다. 알림 채널에 시작과 끝을 남기고, \
            데이터베이스 백업이 끝났는지 확인한 다음에만 스키마를 바꾼다. 야간 작업은 두 사람이 함께 본다.";
        let memos = |comment: bool| {
            let wrap = |s: &str| if comment { format!("<!--\n{s}\n-->") } else { s.to_string() };
            let a = format!("---\nname: a\ndescription: d\ntype: project\n---\n{}\n금요일에는 배포하지 않는다. 롤백 절차를 먼저 확인한다.\n", wrap(shared));
            let b = format!("---\nname: b\ndescription: d\ntype: project\n---\n{}\n프론트엔드 테스트는 Playwright로 돌린다. 스냅숏은 커밋하지 않는다.\n", wrap(shared));
            [("MEMORY.md".to_string(), "- [a](a.md)\n- [b](b.md)\n".to_string()), ("a.md".to_string(), a), ("b.md".to_string(), b)]
        };
        let run = |name: &str, comment: bool| {
            let m = memos(comment);
            let list: Vec<(&str, &str)> = m.iter().map(|(p, t)| (p.as_str(), t.as_str())).collect();
            audit_files(name, &[], &list)
        };
        assert_eq!(lines_of(&run("similar-in", true), "memo-similar").len(), 0, "주석 안 공통 글은 비교하지 않는다");
        assert_eq!(lines_of(&run("similar-out", false), "memo-similar").len(), 1, "주석 밖이면 비슷하다");
    }

    #[test]
    fn memo_frontmatter_fix_takes_description_from_first_prose_line() {
        let desc = |memo: &str| {
            let found = audit_files("fm-desc", &[], &[("MEMORY.md", "- [o](o.md)\n"), ("o.md", memo)]);
            match found.iter().find(|x| x.code == "memo-frontmatter").and_then(|x| x.fix.clone()) {
                Some(Fix::Prepend { text, .. }) => text.lines().find_map(|l| l.strip_prefix("description: ").map(str::to_string)).unwrap(),
                other => panic!("frontmatter 넣기 고치기가 있어야 한다: {other:?}"),
            }
        };
        assert_eq!(desc("<!-- 작성 규칙 메모 -->\n\n# 배포 순서\n마이그레이션 먼저\n"), "배포 순서", "블록 주석 줄은 건너뛴다");
        assert_eq!(desc("작성 규칙 메모\n# 배포 순서\n"), "작성 규칙 메모");
    }

    #[test]
    fn memo_starting_with_horizontal_rule_has_no_frontmatter() {
        let tmp = tmpdir("fm-hr");
        let (proj, mem) = (tmp.join("proj"), tmp.join("mem"));
        fs::create_dir_all(&proj).unwrap();
        fs::create_dir_all(&mem).unwrap();
        fs::write(mem.join("MEMORY.md"), "- [hr](hr.md)\n- [ok](ok.md)\n").unwrap();
        fs::write(mem.join("hr.md"), "---\n배포는 금요일에 하지 않는다\n---\n이유: 주말 대응\n").unwrap();
        fs::write(mem.join("ok.md"), "---\nname: ok\ndescription: 정상 메모\ntype: user\n---\n본문\n").unwrap();
        let found = audit_with(&discover(&Locations::at(&tmp), &proj, Some(&mem)), &opts());
        let _ = fs::remove_dir_all(&tmp);

        let of = |file: &str| found.iter().filter(|x| x.path.file_name().is_some_and(|n| n == file)).map(|x| x.code).collect::<Vec<_>>();
        assert!(of("hr.md").contains(&"memo-frontmatter"), "가로줄 사이가 YAML이 아니면 frontmatter가 없다: {:?}", of("hr.md"));
        assert!(!of("ok.md").iter().any(|c| c.starts_with("memo-") && *c != "memo-old"), "정상 frontmatter는 그대로 읽힌다: {:?}", of("ok.md"));
        let fix = found.iter().find(|x| x.code == "memo-frontmatter").and_then(|x| x.fix.clone());
        match fix {
            Some(Fix::Prepend { text, .. }) => assert!(text.contains("description: 배포는 금요일에 하지 않는다"), "설명은 가로줄이 아닌 첫 산문 줄에서: {text}"),
            other => panic!("frontmatter 넣기 고치기가 있어야 한다: {other:?}"),
        }
    }

    #[test]
    fn ignore_key_survives_changing_numbers() {
        let a = f(Severity::Info, "memo-old", Path::new("/m/x.md"), None, "200일 동안 바뀌지 않은 메모입니다 (5,120토큰)");
        let b = f(Severity::Info, "memo-old", Path::new("/m/x.md"), None, "201일 동안 바뀌지 않은 메모입니다 (5,300토큰)");
        assert_eq!(a.ignore_key(), b.ignore_key());
        let c = f(Severity::Warn, "memo-similar", Path::new("/m/x.md"), None, "`notes-2.md`와 내용이 98% 비슷합니다");
        let d = f(Severity::Warn, "memo-similar", Path::new("/m/x.md"), None, "`notes-3.md`와 내용이 98% 비슷합니다");
        assert_ne!(c.ignore_key(), d.ignore_key(), "백틱 안 이름은 구분");
        let legacy = format!("memo-old|{}|200일 동안 바뀌지 않은 메모입니다 (5,120토큰)", Path::new("/m/x.md").display());
        assert_eq!(migrate_ignore_key(&legacy), b.ignore_key());
        assert_eq!(migrate_ignore_key("repeat|커밋 3번"), "repeat|커밋 3번");
    }

    #[test]
    fn domains_are_not_paths_and_managed_duplicates_keep_user_file() {
        assert!(!looks_like_relative_path("github.com/org/repo"));
        assert!(!looks_like_relative_path("docs.rs/serde"));
        assert!(looks_like_relative_path("src/main.rs"));
        assert!(looks_like_relative_path("src.old/x.rs"), "흔한 도메인 끝이 아니면 폴더 이름으로 본다");

        let tmp = tmpdir("dup-managed");
        let (managed, user) = (tmp.join("managed.md"), tmp.join("user.md"));
        fs::write(&managed, "- 커밋 메시지는 한국어로 작성한다\n").unwrap();
        fs::write(&user, "- 커밋 메시지는 한국어로 작성한다\n").unwrap();
        let mut snap = discover(&Locations::at(&tmp.join("loc")), &tmp.join("proj"), Some(&tmp.join("mem")));
        let mk = |kind, path: &PathBuf| crate::discover::Entry { kind, path: path.clone(), exists: true, load: LoadMode::Startup, rule_patterns: Vec::new(), topic: None, lines: 1, bytes: 10, mtime: None };
        snap.entries.insert(0, mk(Kind::Managed, &managed));
        snap.entries.insert(1, mk(Kind::User, &user));
        let found = audit_with(&snap, &opts());
        let dup: Vec<_> = found.iter().filter(|x| x.code == "duplicate-line").collect();
        assert_eq!(dup.len(), 1);
        assert!(dup[0].fix.is_none(), "관리 정책과 겹쳐도 ~/.claude/CLAUDE.md는 자동으로 지우지 않는다");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn finds_typical_problems() {
        let tmp = tmpdir("audit");
        let proj = tmp.join("proj");
        fs::create_dir_all(proj.join("src")).unwrap();
        fs::write(proj.join("src/main.rs"), "").unwrap();
        let long: String = (0..205).map(|i| format!("- line {i}\n")).collect();
        fs::write(
            proj.join("CLAUDE.md"),
            format!("@nope.md\n- 테스트는 반드시 실제 DB로 돌린다\n`src/main.rs` and `src/old.rs`\n{long}"),
        )
        .unwrap();
        fs::write(proj.join("CLAUDE.local.md"), "- 테스트는 반드시   실제 DB로 돌린다\n").unwrap();
        let mem = tmp.join("mem");
        fs::create_dir_all(&mem).unwrap();
        fs::write(mem.join("MEMORY.md"), "- [a](a.md)\n- [gone](gone.md)\n").unwrap();
        fs::write(mem.join("a.md"), "---\nname: a\ntype: whatever\n---\n").unwrap();
        fs::write(mem.join("orphan.md"), "no frontmatter").unwrap();

        let s = discover(&Locations::at(&tmp.join("loc")), &proj, Some(&mem));
        let found = audit_with(&s, &opts());
        let has = |code: &str, needle: &str| found.iter().any(|x| x.code == code && x.message.contains(needle));
        assert!(has("import-missing", "가져올 파일이 없습니다"));
        assert!(has("max-lines", "권장 200줄"));
        assert!(has("stale-path", "`src/old.rs`"));
        assert!(!has("stale-path", "`src/main.rs`"));
        assert!(has("duplicate-line", "중복 지시"));
        assert!(has("index-dangling", "`gone.md`"));
        assert!(has("memo-type", "알 수 없는 type"));
        assert!(has("memo-unindexed", "색인에 없는 메모"));
        assert!(has("memo-frontmatter", "frontmatter(---)가 없습니다"));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn quick_fixes_apply_and_guard_against_drift() {
        let tmp = tmpdir("fix");
        let proj = tmp.join("proj");
        fs::create_dir_all(&proj).unwrap();
        let mem = tmp.join("mem");
        fs::create_dir_all(&mem).unwrap();
        fs::write(mem.join("MEMORY.md"), "# 색인\n- [gone](gone.md)\n").unwrap();
        fs::write(mem.join("orphan.md"), "# 배포 순서\n마이그레이션 먼저").unwrap();

        let s = discover(&Locations::at(&tmp.join("loc")), &proj, Some(&mem));
        let found = audit_with(&s, &opts());
        let fix_of = |code: &str| found.iter().find(|x| x.code == code).and_then(|x| x.fix.clone()).unwrap();

        let dangling = fix_of("index-dangling");
        let unindexed = fix_of("memo-unindexed");
        let fm = fix_of("memo-frontmatter");
        let apply = |fixes: Vec<Fix>| crate::change::run_unrecorded(fix_change(fixes));
        apply(vec![dangling.clone()]).unwrap();
        assert!(apply(vec![dangling]).is_err(), "second apply sees drift and refuses");
        apply(vec![unindexed, fm]).unwrap();

        assert_eq!(fs::read_to_string(mem.join("MEMORY.md")).unwrap(), "# 색인\n- [orphan](orphan.md)\n");
        let memo = fs::read_to_string(mem.join("orphan.md")).unwrap();
        assert!(memo.starts_with("---\nname: orphan\ndescription: 배포 순서\n---\n\n# 배포 순서"));

        let after = audit_with(&discover(&Locations::at(&tmp.join("loc")), &proj, Some(&mem)), &opts());
        assert!(!after.iter().any(|x| matches!(x.code, "index-dangling" | "memo-unindexed" | "memo-frontmatter")));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn one_drifted_fix_leaves_every_target_as_it_was() {
        use crate::backup::BackupStore;
        use crate::change::{Outcome, run};
        let tmp = tmpdir("fix-all-or-nothing");
        let work = tmp.join("work");
        let mem = work.join("mem");
        fs::create_dir_all(&mem).unwrap();
        let store = BackupStore::new(tmp.join("store"));
        let (a, b, index, z) = (work.join("a.md"), work.join("b.md"), mem.join(memfolder::INDEX_FILE), work.join("z.md"));
        fs::write(&a, "# A\n지울 줄\n").unwrap();
        fs::write(&b, "# B\n").unwrap();
        fs::write(&index, "# 색인\n").unwrap();
        fs::write(&z, "# Z\n이미 고친 줄\n").unwrap();
        let fixes = vec![
            // 마지막(z.md) 수정만 그사이 바뀌어 실패한다: 앞의 수정은 이미 적용된 뒤다
            Fix::DeleteLine { path: z.clone(), line: 2, expect: "지울 줄".into() },
            Fix::DeleteLine { path: a.clone(), line: 2, expect: "지울 줄".into() },
            Fix::AppendLine { path: b.clone(), text: "- 덧붙임".into() },
            Fix::IndexLine { index: index.clone(), text: "- [x](x.md)".into() },
            Fix::Prepend { path: b.clone(), text: "---\nname: b\n---\n".into() },
        ];
        let before: Vec<Vec<u8>> = [&a, &b, &index, &z].iter().map(|p| fs::read(p).unwrap()).collect();

        let Outcome::RolledBack { error, .. } = run(Some(&store), fix_change(fixes)) else { panic!("실패하고 원래대로 돌아가야 함") };
        let msg = error.to_string();
        assert!(msg.contains("z.md") && msg.contains("그사이 바뀌었습니다"), "어느 수정이 왜 실패했는지: {msg}");
        let after: Vec<Vec<u8>> = [&a, &b, &index, &z].iter().map(|p| fs::read(p).unwrap()).collect();
        assert_eq!(after, before, "모든 대상 파일이 직전 상태");
        assert!(store.groups().is_empty(), "실패한 동작은 기록에 남지 않음");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn several_fixes_are_one_recorded_operation() {
        use crate::backup::BackupStore;
        use crate::change::{Outcome, run};
        let tmp = tmpdir("fix-one-op");
        let work = tmp.join("work");
        fs::create_dir_all(&work).unwrap();
        let store = BackupStore::new(tmp.join("store"));
        let a = work.join("a.md");
        fs::write(&a, "1\n지울 줄 1\n2\n지울 줄 2\n").unwrap();
        let fixes = vec![
            Fix::DeleteLine { path: a.clone(), line: 2, expect: "지울 줄 1".into() },
            Fix::DeleteLine { path: a.clone(), line: 4, expect: "지울 줄 2".into() },
        ];
        let change = fix_change(fixes);
        assert_eq!(change.op(), "빠른 수정 2건");
        let Outcome::Done(_) = run(Some(&store), change) else { panic!("성공해야 함") };
        assert_eq!(fs::read_to_string(&a).unwrap(), "1\n2\n", "같은 파일의 줄 삭제는 아래 줄부터");
        let groups = store.groups();
        assert_eq!((groups.len(), groups[0].records.len()), (1, 1), "동작 하나, 파일 하나");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn unindexed_fix_move_and_restore_write_the_same_index_line() {
        let tmp = tmpdir("same-line");
        let proj = tmp.join("proj");
        fs::create_dir_all(&proj).unwrap();
        let (mem, other, store) = (tmp.join("mem"), tmp.join("other"), tmp.join("store"));
        fs::create_dir_all(&mem).unwrap();
        fs::write(mem.join("MEMORY.md"), "# 색인\n").unwrap();
        let memo = "---\nname: 배포 순서\ndescription: 마이그레이션 먼저\n---\n본문\n";
        fs::write(mem.join("deploy.md"), memo).unwrap();
        let want = "- [배포 순서](deploy.md) — 마이그레이션 먼저";

        let found = audit_with(&discover(&Locations::at(&tmp.join("loc")), &proj, Some(&mem)), &opts());
        let fix = found.iter().find(|x| x.code == "memo-unindexed").and_then(|x| x.fix.clone());
        let Some(Fix::IndexLine { text, .. }) = fix else { panic!("색인 줄 덧붙이기 수정이 있어야 함: {fix:?}") };
        assert_eq!(text, want, "점검 수정");

        crate::change::run_unrecorded(memfolder::plan_move(&[mem.join("deploy.md")], &other).into_change()).unwrap();
        assert_eq!(fs::read_to_string(other.join("MEMORY.md")).unwrap(), format!("{want}\n"), "옮기기");

        fs::write(other.join("MEMORY.md"), "").unwrap();
        crate::change::run_unrecorded(memfolder::plan_archive(&[other.join("deploy.md")], &store).into_change()).unwrap();
        let archived = crate::archive::list(&store).remove(0);
        assert_eq!(archived.index_line, None, "색인 줄 없이 보관된 메모");
        crate::change::run_unrecorded(memfolder::plan_restore(&archived, &mem).unwrap().into_change()).unwrap();
        assert_eq!(fs::read_to_string(mem.join("MEMORY.md")).unwrap(), format!("# 색인\n{want}\n"), "되살리기");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn example_links_in_code_blocks_and_comments_are_not_index_entries() {
        let tmp = tmpdir("index-examples");
        let proj = tmp.join("proj");
        fs::create_dir_all(&proj).unwrap();
        let mem = tmp.join("mem");
        fs::create_dir_all(&mem).unwrap();
        fs::write(
            mem.join("MEMORY.md"),
            "# 색인\n```md\n- [예](example.md)\n```\n<!--\n- [주석](hidden.md)\n-->\n- `[코드](inline.md)`\n- [a](a.md)\n- [두 번](twice.md) [다시](./twice.md)\n- [섞임](mixed.md) · [a](a.md)\n",
        )
        .unwrap();
        fs::write(mem.join("a.md"), "---\nname: a\ndescription: d\ntype: user\n---\n").unwrap();

        let found = audit_with(&discover(&Locations::at(&tmp.join("loc")), &proj, Some(&mem)), &opts());
        let dangling: Vec<(String, bool)> = found
            .iter()
            .filter(|x| x.code == "index-dangling")
            .map(|x| (x.message.split('`').nth(1).unwrap_or("").to_string(), x.fix.is_some()))
            .collect();
        let want = [("twice.md", true), ("./twice.md", false), ("mixed.md", false)].map(|(t, fix)| (t.to_string(), fix));
        assert_eq!(dangling, want, "코드 블록·블록 주석·인라인 코드 안 예시 링크는 점검하지 않고, 줄 지우기 수정은 그 줄이 그 메모만 가리킬 때 줄마다 하나만");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn secrets_commands_tree_structure_and_similar_memos() {
        let tmp = tmpdir("audit2");
        let proj = tmp.join("proj");
        fs::create_dir_all(&proj).unwrap();
        fs::write(proj.join("package.json"), r#"{"scripts":{"test":"vitest","build":"tsc"}}"#).unwrap();
        fs::write(proj.join("Makefile"), "build:\n\tcargo build\nlint test: deps\n\techo\nVAR := 1\n").unwrap();
        let fake_key = format!("sk-ant-{}", "a".repeat(30));
        fs::write(
            proj.join("CLAUDE.md"),
            format!(
                "# 개요\n키: {fake_key}\n- `npm run test` 와 `pnpm run e2e`\n- `make build` 와 `make deploy`, make lint\n\n### 너무 깊은 제목\n# 개요\n```\nsrc/\n├── a\n├── b\n└── c\n```\n"
            ),
        )
        .unwrap();
        let mem = tmp.join("mem");
        fs::create_dir_all(&mem).unwrap();
        let body = "통합 테스트는 mock 대신 실제 Postgres DB를 쓴다. 지난 분기에 mock 때문에 마이그레이션 버그를 놓쳤다.";
        fs::write(mem.join("MEMORY.md"), "- [a](a.md)\n- [b](b.md)\n").unwrap();
        fs::write(mem.join("a.md"), format!("---\nname: a\ndescription: d\ntype: feedback\n---\n{body}")).unwrap();
        fs::write(mem.join("b.md"), format!("---\nname: b\ndescription: d\ntype: feedback\n---\n{body} 꼭!")).unwrap();

        let found = audit_with(&discover(&Locations::at(&tmp.join("loc")), &proj, Some(&mem)), &opts());
        let msgs = |code: &str| found.iter().filter(|x| x.code == code).map(|x| x.message.clone()).collect::<Vec<_>>();
        let secret = msgs("secret");
        assert_eq!(secret.len(), 1);
        assert!(secret[0].contains("`sk-ant…`") && !secret[0].contains(&fake_key));
        let cmds = msgs("stale-command");
        assert_eq!(cmds.len(), 2, "{cmds:?}");
        assert!(cmds.iter().any(|m| m.contains("e2e")) && cmds.iter().any(|m| m.contains("deploy")));
        assert_eq!(msgs("dir-tree").len(), 1);
        assert_eq!(msgs("heading-skip").len(), 1);
        assert_eq!(msgs("heading-duplicate").len(), 1);
        assert_eq!(msgs("memo-similar").len(), 1);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn detects_memory_store_of_a_subfolder_only() {
        let tmp = tmpdir("nested");
        let proj = tmp.join("proj");
        fs::create_dir_all(proj.join(".git")).unwrap();
        fs::create_dir_all(proj.join("pkg/api")).unwrap();
        fs::create_dir_all(tmp.join("proj-old")).unwrap(); // 형제 폴더: 키 접두사가 같아도 하위가 아님
        let mem = tmp.join("mem");
        fs::create_dir_all(&mem).unwrap();
        // 다른 프로젝트 메모 폴더는 임시 Claude 설정 폴더의 projects 아래에 만든다
        let loc = Locations::at(&tmp.join("loc"));
        let store = |p: &Path, memos: usize| {
            let dir = loc.projects_dir().join(paths::project_key(p)).join("memory");
            fs::create_dir_all(&dir).unwrap();
            for i in 0..memos {
                fs::write(dir.join(format!("m{i}.md")), "메모").unwrap();
            }
        };
        store(&proj.join("pkg/api"), 2);
        store(&tmp.join("proj-old"), 3);
        store(&proj.join("pkg"), 0);

        let s = discover(&loc, &proj, Some(&mem));
        let nested = nested_stores(&s, &loc.project_memory_dirs());
        assert_eq!(nested.len(), 1, "only the non-empty store of a real subfolder");
        assert!(nested[0].0.ends_with(Path::new("pkg").join("api")));
        // 분석도 같은 위치에서 다른 프로젝트 메모 폴더를 얻어 점검한다
        let opts = crate::analysis::AnalyzeOptions { memory_dir: Some(mem.clone()), ..Default::default() };
        let found = crate::analysis::analyze(&loc, &proj, &opts).findings;
        assert_eq!(found.iter().filter(|x| x.code == "nested-store").count(), 1);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn similarity_bounds() {
        assert!(similarity("abcdefgh", "abcdefgh") > 0.99);
        assert!(similarity("완전히 다른 내용입니다", "nothing in common here") < 0.05);
    }

    #[test]
    fn markdown_report() {
        let x = f(Severity::Warn, "stale-command", Path::new("/p/CLAUDE.md"), Some(3), "a | b");
        let md = to_markdown(&[&x], Path::new("/p"));
        assert!(md.contains("| 경고 | 없는 명령 | `CLAUDE.md` | 3 | a \\| b |"));
    }
}
