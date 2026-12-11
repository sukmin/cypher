//! 메모리 관리 항목의 본체: Claude Code의 메모리(CLAUDE.md 계층, 규칙, 자동 메모리)를 찾아 읽고 점검한 결과를 화면에 넘긴다.
//!
//! 찾기·읽기·점검은 `cypher-memory` 크레이트가 한다(Lorellin의 코어를 옮긴 것). 여기서는 그 결과를 화면이 읽는 값으로
//! 바꾸고, 메모리 폴더를 다른 곳으로 내보내거나 가져오는 일을 한다. 화면이 여는 파일은 분석에서 찾은 파일뿐이다.
//!
//! 자동 메모리는 `~/.claude/projects/<폴더 이름>/memory/`에 있다(`MEMORY.md` 색인 + 메모리 하나당 파일 하나).
//! `<폴더 이름>`은 git 저장소 기준이다: 같은 저장소의 하위 폴더나 워크트리에서 시작한 세션은 저장소 뿌리의
//! 메모리 폴더를 함께 쓴다. 저장소가 아니면 세션을 시작한 폴더 기준이다.
//!
//! 가져오기는 기존 메모리를 잃지 않게 한다: 먼저 통째로 백업하고, 색인은 합친다.

use cypher_memory::analysis::{self, Analysis, AnalyzeOptions};
use cypher_memory::audit::{self, Severity};
use cypher_memory::discover::{Entry, Kind, LoadMode, Snapshot};
use cypher_memory::locations::Locations;
use cypher_memory::memindex::{CutReason, Index};
use cypher_memory::settings::AUTO_MEMORY_ENV;
use cypher_memory::{fsutil, imports, markdown, paths, rules, search, usage};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

const INDEX: &str = "MEMORY.md";
const MAX_DEPTH: usize = 8;
/// 가져올 폴더에 메모리 파일(.md)이 이보다 많으면 메모리 폴더가 아니라고 본다(저장소 폴더를 잘못 골랐을 때).
const MAX_IMPORT_FILES: usize = 500;
/// 화면에 통째로 넘기는 파일의 최대 크기. 메모리 파일은 작다. 이보다 크면 앞부분만 넘긴다.
const MAX_VIEW_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Serialize)]
pub struct Transfer {
    copied: usize,
    /// 복사한 곳.
    target: String,
    /// 가져오기 전에 기존 메모리를 백업해 둔 곳(기존 메모리가 있었을 때만).
    backup: Option<String>,
    /// 내보낼 곳에 이미 있는 같은 이름의 파일 수. 0이 아니면 아무것도 복사하지 않은 것이다(덮어쓸지 물은 뒤 다시 부른다).
    clash: usize,
}

// ───────────────────────── 위치 ─────────────────────────

/// Claude Code와 Cypher의 저장 위치. Cypher의 다른 기능과 같이 환경 변수에서 읽는다
/// (`USERPROFILE`, `CLAUDE_CONFIG_DIR`, `APPDATA`). 메모리 관리의 데이터는 `%APPDATA%\cypher\memory`.
fn locations() -> Result<Locations, String> {
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from).ok_or("사용자 폴더를 찾지 못했습니다")?;
    Ok(Locations::from_raw(
        home,
        std::env::var_os("CLAUDE_CONFIG_DIR"),
        std::env::var_os("APPDATA").map(PathBuf::from),
        std::env::var(AUTO_MEMORY_ENV).ok(),
    ))
}

/// 그 폴더의 메모리 폴더. Claude Code는 저장소 뿌리(워크트리면 본 저장소)의 이름으로 폴더를 만든다.
/// 저장소 뿌리 쪽에는 없고 이 폴더 쪽에만 메모리가 쌓여 있으면 그것을 쓴다(있는 메모리를 못 찾는 일이 없게).
/// 폴더 이름은 링크를 푼 경로와 적힌 그대로의 경로를 모두 견준다(연결 폴더로 들어가 시작한 세션).
fn memory_dir(loc: &Locations, cwd: &str) -> PathBuf {
    // 끝에 붙은 구분자는 뗀다(폴더 이름에 `-`가 하나 더 붙지 않게). 드라이브 맨 위 폴더(`C:\`)는 그대로다.
    let given: PathBuf = Path::new(cwd).components().collect();
    let given = given.as_path();
    let work = paths::absolutize(given);
    let shared = loc.project_store(&work).memory_dir();
    let of = |folder: &Path| loc.projects_dir().join(paths::project_key(folder)).join("memory");
    let candidates = [
        shared.clone(),
        of(&paths::git_main_root(given).unwrap_or_else(|| given.to_path_buf())),
        of(&work),
        of(given),
    ];
    candidates.into_iter().find(|dir| !list_files(dir).is_empty()).unwrap_or(shared)
}

/// 폴더 안의 일반 파일 전체(상대 경로). 바로가기·연결 파일은 따라가지 않는다.
fn list_files(root: &Path) -> Vec<PathBuf> {
    fn walk(root: &Path, dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else { continue };
            if meta.is_file() {
                if let Ok(relative) = path.strip_prefix(root) {
                    out.push(relative.to_path_buf());
                }
            } else if meta.is_dir() && depth < MAX_DEPTH {
                walk(root, &path, depth + 1, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, 0, &mut out);
    out.sort();
    out
}

// ───────────────────────── 분석 ─────────────────────────

/// 폴더마다 마지막으로 분석한 결과. 파일 열기·찾기·보고서는 이 결과에 든 파일만 다룬다.
static ANALYSES: LazyLock<Mutex<HashMap<String, Arc<Analysis>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
/// 들고 있는 분석 결과의 수(폴더 수) 한도.
const MAX_ANALYSES: usize = 16;

fn analyze(cwd: &str) -> Result<Arc<Analysis>, String> {
    if !Path::new(cwd).is_dir() {
        return Err(format!("폴더가 없습니다: {cwd}"));
    }
    let loc = locations()?;
    let dir = memory_dir(&loc, cwd);
    let found = Arc::new(analysis::analyze(&loc, Path::new(cwd), &AnalyzeOptions { memory_dir: Some(dir), ..Default::default() }));
    let mut kept = ANALYSES.lock().map_err(|_| "분석 결과를 보관하지 못했습니다")?;
    // 폴더를 여러 번 바꿔 봐도 끝없이 쌓이지 않게 한다(없는 것은 다음에 다시 분석하면 된다).
    if kept.len() >= MAX_ANALYSES && !kept.contains_key(cwd) {
        kept.clear();
    }
    kept.insert(cwd.to_string(), found.clone());
    Ok(found)
}

/// 마지막 분석 결과. 아직 분석하지 않은 폴더면 지금 분석한다.
fn analyzed(cwd: &str) -> Result<Arc<Analysis>, String> {
    let kept = ANALYSES.lock().ok().and_then(|map| map.get(cwd).cloned());
    match kept {
        Some(found) => Ok(found),
        None => analyze(cwd),
    }
}

fn kind_id(kind: Kind) -> &'static str {
    match kind {
        Kind::Managed => "managed",
        Kind::User => "user",
        Kind::UserRule => "user-rule",
        Kind::Ancestor => "ancestor",
        Kind::Project => "project",
        Kind::ProjectDotClaude => "project-dot",
        Kind::Local => "local",
        Kind::ProjectRule => "project-rule",
        Kind::Subdir => "subdir",
        Kind::AutoIndex => "index",
        Kind::AutoTopic => "memory",
    }
}

fn load_id(mode: LoadMode) -> &'static str {
    match mode {
        LoadMode::Startup => "startup",
        LoadMode::StartupPartial => "partial",
        LoadMode::OnDemand => "demand",
        LoadMode::Off => "off",
        LoadMode::Missing => "missing",
    }
}

fn severity_id(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "error",
        Severity::Warn => "warn",
        Severity::Info => "info",
    }
}

fn file_stem(path: &Path) -> String {
    path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// 목록에 보일 이름. 경로 대신 "프로젝트 지시 (팀 공유)"처럼 무엇인지로 부른다.
fn title_of(entry: &Entry, snap: &Snapshot) -> String {
    match entry.kind {
        Kind::Managed => "조직 정책".into(),
        Kind::User => "내 지시 (모든 프로젝트)".into(),
        Kind::UserRule | Kind::ProjectRule => file_stem(&entry.path),
        Kind::Ancestor => {
            // `<폴더>\.claude\rules\x.md`도 그 폴더의 이름으로 부른다(".claude"나 "rules"가 아니라).
            let dir = entry.path.ancestors().skip(1).find(|d| !d.components().any(|c| c.as_os_str() == ".claude")).unwrap_or(&entry.path);
            let folder = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let rule = entry.path.components().any(|c| c.as_os_str() == "rules");
            let local = entry.file_name().eq_ignore_ascii_case("CLAUDE.local.md");
            format!("{folder}{}", if rule { format!(" · 규칙 {}", file_stem(&entry.path)) } else if local { " · 로컬".into() } else { String::new() })
        }
        Kind::Project => "프로젝트 지시 (팀 공유)".into(),
        Kind::ProjectDotClaude => "프로젝트 지시 (.claude 폴더)".into(),
        Kind::Local => "내 로컬 지시 (나만)".into(),
        Kind::Subdir => {
            let dir = entry.path.parent().and_then(|d| d.strip_prefix(&snap.work_dir).ok()).map(|r| r.display().to_string()).unwrap_or_default();
            format!("{dir}{}", if entry.file_name().eq_ignore_ascii_case("CLAUDE.local.md") { " · 로컬" } else { "" })
        }
        Kind::AutoIndex => "색인 (MEMORY.md)".into(),
        Kind::AutoTopic => entry.topic.as_ref().and_then(|t| t.name.clone()).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| entry.file_name()),
    }
}

/// 이 파일이 무엇인지 한 줄 설명.
fn help_of(kind: Kind) -> &'static str {
    match kind {
        Kind::Managed => "조직이 배포한 지시입니다. 모든 프로젝트에 가장 먼저 적용됩니다.",
        Kind::User => "내가 쓰는, 모든 프로젝트에 공통인 지시입니다.",
        Kind::UserRule => "모든 프로젝트에 쓰는 규칙 파일입니다.",
        Kind::Ancestor => "작업 폴더의 상위 폴더에 있어 함께 읽히는 지시입니다.",
        Kind::Project => "팀과 공유하는 이 프로젝트의 지시입니다. git에 커밋합니다.",
        Kind::ProjectDotClaude => "팀과 공유하는 이 프로젝트의 지시입니다(.claude 폴더 안).",
        Kind::Local => "이 프로젝트에서 나만 쓰는 지시입니다. 커밋하지 않습니다.",
        Kind::ProjectRule => "이 프로젝트의 규칙 파일입니다.",
        Kind::Subdir => "그 폴더의 파일을 다룰 때만 읽히는 지시입니다.",
        Kind::AutoIndex => "Claude가 남긴 메모리의 목록입니다. 세션을 시작할 때 앞부분(200줄·25KB)만 읽힙니다.",
        Kind::AutoTopic => "Claude가 대화에서 배워 남긴 메모리입니다. 필요할 때 읽힙니다.",
    }
}

/// 언제 읽히는지.
fn load_label(entry: &Entry) -> &'static str {
    match entry.load {
        LoadMode::Startup => "매 세션 읽힘",
        LoadMode::StartupPartial => "매 세션 앞부분만 읽힘",
        LoadMode::OnDemand if !entry.rule_patterns.is_empty() => "해당 파일을 다룰 때만",
        LoadMode::OnDemand => "필요할 때 읽힘",
        LoadMode::Off => "자동 메모리 꺼짐 — 읽히지 않음",
        LoadMode::Missing => "아직 없음",
    }
}

fn millis(time: Option<SystemTime>) -> Option<u64> {
    time.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64)
}

fn text_of(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// 분석 결과를 화면이 읽는 값으로.
fn view(a: &Analysis) -> Value {
    let snap = &a.snapshot;
    let counts = audit::count_by_path(&a.findings);
    let entries: Vec<Value> = snap
        .entries
        .iter()
        .map(|e| {
            let issue = counts.get(&e.path);
            json!({
                "path": text_of(&e.path),
                "shown": paths::display(&e.path),
                "file": e.file_name(),
                "title": title_of(e, snap),
                "help": help_of(e.kind),
                "kind": kind_id(e.kind),
                "exists": e.exists,
                "load": load_id(e.load),
                "loadLabel": load_label(e),
                "lines": e.lines,
                "bytes": e.bytes,
                "tokens": a.tokens(&e.path),
                "modified": millis(e.mtime),
                "patterns": e.rule_patterns,
                "topic": e.topic.as_ref().map(|t| json!({
                    "name": t.name,
                    "description": t.description,
                    "type": t.mem_type().map(|m| m.as_str()),
                    "typeRaw": t.type_raw,
                    "frontmatter": t.has_frontmatter,
                })),
                "issues": issue.map(|(count, _)| *count).unwrap_or(0),
                "worst": issue.map(|(_, severity)| severity_id(*severity)),
            })
        })
        .collect();
    let plan: Vec<Value> = a
        .load_plan
        .iter()
        .map(|row| {
            let entry = snap.find(&row.path);
            json!({
                "order": row.order,
                "kind": kind_id(row.kind),
                "path": text_of(&row.path),
                "shown": paths::display(&row.path),
                // import로 끌려온 파일은 파일 이름으로, 그 밖에는 목록의 이름으로 부른다.
                "title": match entry {
                    Some(e) if row.depth == 0 => title_of(e, snap),
                    _ => row.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                },
                "depth": row.depth,
                "mode": load_id(row.mode),
                "lines": row.lines,
                "bytes": row.bytes,
                "tokens": row.tokens,
                "note": row.note,
            })
        })
        .collect();
    let findings: Vec<Value> = a
        .findings
        .iter()
        .map(|f| {
            let whole = f.path == snap.work_dir;
            json!({
                "severity": severity_id(f.severity),
                "code": f.code,
                "label": audit::code_label(f.code),
                "path": text_of(&f.path),
                "shown": paths::display(&f.path),
                "name": if whole { "프로젝트 전체".to_string() } else { snap.find(&f.path).map(|e| title_of(e, snap)).unwrap_or_else(|| f.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()) },
                // 분석에서 찾은 파일만 화면에서 열 수 있다(프로젝트 전체, 다른 메모리 폴더를 가리키는 문제는 열 것이 없다).
                "opens": snap.find(&f.path).is_some_and(|e| e.exists),
                "line": f.line,
                "message": f.message,
            })
        })
        .collect();
    let auto = &a.auto_memory;
    let layers: Vec<Value> = auto
        .layers
        .iter()
        .map(|layer| {
            json!({
                "scope": layer.scope.label(),
                "path": layer.path.as_deref().map(paths::display),
                "file": layer.path.as_deref().map(text_of),
                "exists": layer.exists,
                "value": layer.value,
                "error": layer.error,
                "env": layer.env_value,
            })
        })
        .collect();
    json!({
        "workDir": text_of(&snap.work_dir),
        "gitRoot": snap.git_root.as_deref().map(text_of),
        "memoryDir": text_of(&snap.auto_dir),
        "memoryDirShown": paths::display(&snap.auto_dir),
        // Claude Code가 이 폴더에서 쓰는 기본 메모리 폴더가 비어 있어, 메모리가 쌓여 있는 다른 폴더를 보고 있다.
        "memoryDirOther": snap.auto_dir_overridden,
        "auto": { "on": auto.effective, "source": auto.source, "env": auto.env_raw, "layers": layers },
        "budget": audit::ALWAYS_LOADED_TOKEN_BUDGET,
        "startupTokens": a.load_plan.iter().map(|row| row.tokens).sum::<usize>(),
        "startupFiles": a.load_plan.iter().filter(|row| row.depth == 0).count(),
        "oldDays": audit::OLD_MEMO_DAYS,
        "entries": entries,
        "plan": plan,
        "findings": findings,
    })
}

/// 그 폴더에서 Claude Code가 읽는 메모리를 찾아 점검한다.
#[tauri::command]
pub async fn memory_analyze(cwd: String) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || analyze(&cwd).map(|a| view(&a))).await.map_err(|e| e.to_string())?
}

/// 분석에서 찾은 파일 하나의 내용과, 그 파일을 Claude가 어떻게 읽는지(잘리는 줄, 읽지 않는 주석 줄, import).
/// 분석에 없는 경로는 열지 않는다.
#[tauri::command]
pub async fn memory_file(cwd: String, path: String) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let a = analyzed(&cwd)?;
        let target = PathBuf::from(&path);
        let entry = a.snapshot.find(&target);
        if entry.is_none() && !a.load_plan.iter().any(|row| row.path == target) {
            return Err("분석에서 찾은 메모리 파일이 아닙니다. 다시 읽어 주세요.".into());
        }
        let (mut text, lossy) = fsutil::read_text(&target).map_err(|e| format!("{}: {e}", paths::display(&target)))?;
        let clipped = text.len() > MAX_VIEW_BYTES;
        if clipped {
            let mut end = MAX_VIEW_BYTES;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
        }
        let kind = entry.map(|e| e.kind);
        // Claude가 지우고 읽는 블록 주석 줄(1부터).
        let comments: Vec<usize> = markdown::Doc::new(&text).lines().iter().filter(|l| l.kind == markdown::LineKind::Comment).map(|l| l.no).collect();
        // 색인이 잘리는 줄: 그 줄부터는 세션을 시작할 때 읽히지 않는다.
        let cut = (kind == Some(Kind::AutoIndex)).then(|| Index::new(&text).cutoff()).flatten().map(|c| {
            json!({ "line": c.first_cut_line, "reason": match c.reason { CutReason::Lines => "200줄 초과", CutReason::Bytes => "25KB 초과" } })
        });
        let mut flat = Vec::new();
        let tree = if kind.is_some_and(Kind::is_instruction) { imports::tree(&a.snapshot.locations, &target, &text) } else { Vec::new() };
        for import in &tree {
            import.walk(&mut flat);
        }
        let imported: Vec<Value> = flat
            .iter()
            .map(|i| {
                json!({
                    "line": i.line,
                    "raw": i.raw,
                    "path": text_of(&i.resolved),
                    "shown": paths::display(&i.resolved),
                    "exists": i.exists,
                    "depth": i.depth,
                    "cycle": i.cycle,
                    "truncated": i.truncated,
                    // 분석에 든 파일(세션을 시작할 때 읽히는 import)만 화면에서 연다.
                    "opens": i.exists && !i.cycle && (a.snapshot.find(&i.resolved).is_some() || a.load_plan.iter().any(|row| row.path == i.resolved)),
                })
            })
            .collect();
        let rule = matches!(kind, Some(Kind::UserRule | Kind::ProjectRule)).then(|| rules::from_text(&target, &text)).map(|r| json!({ "patterns": r.patterns, "errors": r.errors }));
        Ok(json!({
            "path": path,
            "text": text,
            "lossy": lossy,
            "clipped": clipped,
            "kind": kind.map(kind_id),
            "tokens": a.tokens(&target),
            "comments": comments,
            "cut": cut,
            "imports": imported,
            "rule": rule,
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 조건부 규칙(paths 지정)이 그 파일에 적용되는지. `target`은 프로젝트 폴더 기준 상대 경로.
#[tauri::command]
pub async fn memory_rule_applies(cwd: String, path: String, target: String) -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(move || rule_applies(&cwd, &path, &target)).await.map_err(|e| e.to_string())?
}

fn rule_applies(cwd: &str, path: &str, target: &str) -> Result<bool, String> {
    let a = analyzed(cwd)?;
    let rule = PathBuf::from(path);
    if !a.snapshot.find(&rule).is_some_and(|e| matches!(e.kind, Kind::UserRule | Kind::ProjectRule) && e.exists) {
        return Err("분석에서 찾은 규칙 파일이 아닙니다. 다시 읽어 주세요.".into());
    }
    Ok(rules::load(&rule).applies_to(&relative_target(&a.snapshot.work_dir, target)))
}

/// 사람이 적은 경로를 프로젝트 폴더 기준 상대 경로로 바꾼다.
/// 전체 경로면 프로젝트 폴더 부분을 떼고(대소문자 무시), 앞에 붙은 구분자를 뗀다. 있는 파일이면 디스크에 적힌
/// 대소문자로 맞춘다(Windows는 대소문자를 가리지 않지만 규칙의 패턴은 가린다).
fn relative_target(work_dir: &Path, target: &str) -> String {
    let typed = target.trim().replace('/', "\\");
    let base = work_dir.to_string_lossy().replace('/', "\\");
    let base = base.trim_end_matches('\\');
    let under = typed.len() > base.len()
        && typed.is_char_boundary(base.len())
        && typed[..base.len()].eq_ignore_ascii_case(base)
        && typed[base.len()..].starts_with('\\');
    let relative = if under { &typed[base.len()..] } else { typed.as_str() };
    let relative = relative.trim_start_matches('\\').to_string();
    // 디스크에 있는 파일이면 실제 이름의 대소문자로.
    let real = fs::canonicalize(work_dir).ok().zip(fs::canonicalize(work_dir.join(&relative)).ok());
    match real {
        Some((root, file)) => file.strip_prefix(&root).map(|p| p.to_string_lossy().into_owned()).unwrap_or(relative),
        None => relative,
    }
}

/// 메모리 파일의 이름과 내용에서 찾는다(공백으로 나눈 단어가 모두 든 줄).
#[tauri::command]
pub async fn memory_search(cwd: String, query: String, case_sensitive: bool) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let a = analyzed(&cwd)?;
        let hits = search::search(&a.snapshot, &query, case_sensitive);
        let full = hits.len() >= search::MAX_HITS;
        let hits: Vec<Value> = hits
            .iter()
            .map(|hit| {
                // 화면은 UTF-16으로 세므로 맞은 자리를 글자 수로 바꿔 준다.
                let units = |bytes: usize| hit.text.get(..bytes).map(|s| s.encode_utf16().count()).unwrap_or(0);
                json!({
                    "path": text_of(&hit.path),
                    "kind": kind_id(hit.kind),
                    "title": a.snapshot.find(&hit.path).map(|e| title_of(e, &a.snapshot)).unwrap_or_default(),
                    "line": hit.line,
                    "text": hit.text,
                    "from": units(hit.span.0),
                    "to": units(hit.span.1),
                })
            })
            .collect();
        Ok(json!({ "hits": hits, "full": full }))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 이 폴더의 Claude Code 세션 기록에서 메모리를 읽고 고친 횟수, 여러 대화에서 되풀이해 입력한 문장을 센다.
/// 이 컴퓨터의 파일만 읽는다. 기록이 크면 오래 걸린다.
#[tauri::command]
pub async fn memory_usage(cwd: String) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let a = analyzed(&cwd)?;
        let snap = &a.snapshot;
        let report = usage::scan_project(&snap.locations, &snap.work_dir, &snap.auto_dir);
        let files: serde_json::Map<String, Value> = report
            .by_file
            .iter()
            .map(|(name, u)| (name.clone(), json!({ "reads": u.reads, "writes": u.writes, "lastRead": u.last_read, "lastWrite": u.last_write })))
            .collect();
        // 이미 지시에 적혀 있는 문장은 뺀다.
        let repeated: Vec<Value> = report
            .repeated
            .iter()
            .filter(|r| !a.known_instructions.contains(&usage::normalize(&r.text)))
            .map(|r| json!({ "text": r.text, "sessions": r.sessions, "last": r.last }))
            .collect();
        Ok(json!({ "sessions": report.sessions, "first": report.first, "last": report.last, "files": files, "repeated": repeated }))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 점검 결과를 Markdown 표로(붙여 넣을 수 있게). `skip`은 화면에서 숨긴 수준("info" 등).
#[tauri::command]
pub async fn memory_report(cwd: String, skip: Vec<String>) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let a = analyzed(&cwd)?;
        let shown: Vec<&audit::Finding> = a.findings.iter().filter(|f| !skip.iter().any(|s| s == severity_id(f.severity))).collect();
        Ok(audit::to_markdown(&shown, &a.snapshot.work_dir))
    })
    .await
    .map_err(|e| e.to_string())?
}

// ───────────────────────── 내보내기·가져오기 ─────────────────────────

/// 색인 두 개를 합친다: 기존 줄은 그대로 두고, 들어온 것 중 없는 줄만 뒤에 붙인다.
///
/// 같은 메모리를 가리키는 줄은 글자가 아니라 링크 대상으로 가린다(설명만 달라진 줄을 또 붙이면 가져올 때마다 같은 메모리의
/// 줄이 늘어난다). 메모리 파일은 들어온 것으로 덮으므로, 그 메모리만 가리키는 줄끼리는 기존 줄을 들어온 줄로 바꿔 끼운다.
/// 기존 색인의 줄 끝(CRLF)은 그대로 둔다.
fn merge_index(existing: &str, incoming: &str) -> String {
    use cypher_memory::memfolder::same_name;
    let (have, theirs) = (Index::new(existing), Index::new(incoming));
    let known: std::collections::HashSet<&str> = existing.lines().map(str::trim).collect();
    let mut swapped: HashMap<usize, &str> = HashMap::new(); // 기존 줄 번호(1부터) → 바꿔 끼울 줄
    let mut added: Vec<&str> = Vec::new();
    let mut added_targets: Vec<&str> = Vec::new();
    for (i, line) in incoming.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || known.contains(trimmed) {
            continue;
        }
        let links: Vec<_> = theirs.entries().iter().filter(|e| e.line == i + 1).collect();
        let Some(first) = links.first() else {
            added.push(line); // 링크가 없는 줄(머리말, 설명 글)
            continue;
        };
        if theirs.only_points_at(i + 1, &first.target) {
            if let Some(old) = have.entries_for(&first.target).next() {
                if have.only_points_at(old.line, &first.target) {
                    swapped.insert(old.line, line);
                }
                continue;
            }
        }
        let listed = |target: &str| have.has(target) || added_targets.iter().any(|t| same_name(t, target));
        if links.iter().all(|e| listed(&e.target)) {
            continue;
        }
        added_targets.extend(links.iter().map(|e| e.target.as_str()));
        added.push(line);
    }
    let eol = if existing.contains("\r\n") { "\r\n" } else { "\n" };
    let mut text = String::with_capacity(existing.len() + incoming.len());
    for (i, chunk) in existing.split_inclusive('\n').enumerate() {
        match swapped.get(&(i + 1)) {
            Some(line) => {
                let body = chunk.trim_end_matches(['\r', '\n']);
                text.push_str(line);
                text.push_str(&chunk[body.len()..]);
            }
            None => text.push_str(chunk),
        }
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push_str(eol);
    }
    for line in added {
        text.push_str(line);
        text.push_str(eol);
    }
    text
}

/// 메모리 파일인지(.md).
fn is_markdown(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
}

/// `from`의 파일을 모두 `to`로 복사한다(같은 이름은 덮어쓴다).
/// `merge`가 참이면(가져오기) 메모리 파일(.md)만 복사하고, 색인 파일은 덮어쓰지 않고 합친다.
fn copy_tree(from: &Path, to: &Path, merge: bool) -> io::Result<usize> {
    let mut files = list_files(from);
    if merge {
        files.retain(|relative| is_markdown(relative));
    }
    for relative in &files {
        let (source, target) = (from.join(relative), to.join(relative));
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        // 이름은 대/소문자를 가리지 않고 견준다: 가져올 폴더의 색인이 `memory.md`여도 Windows에서는 같은 파일이라,
        // 합치지 않고 복사하면 기존 색인이 통째로 덮인다.
        if merge && relative.as_os_str().eq_ignore_ascii_case(INDEX) && target.is_file() {
            let merged = merge_index(&fs::read_to_string(&target)?, &fs::read_to_string(&source)?);
            fs::write(&target, merged)?;
        } else {
            fs::copy(&source, &target)?;
        }
    }
    Ok(files.len())
}

/// 한쪽이 다른 쪽 안에 있으면(같은 폴더 포함) 복사하면 안 된다.
fn overlaps(a: &Path, b: &Path) -> bool {
    // 아직 없는 폴더도 비교할 수 있게, 실제로 있는 가장 가까운 윗폴더를 기준으로 정리한다.
    let (a, b) = (paths::absolutize(a), paths::absolutize(b));
    a.starts_with(&b) || b.starts_with(&a)
}

/// `overwrite`가 거짓이면 내보낼 곳에 같은 이름의 파일이 있을 때 복사하지 않고 그 수만 알린다
/// (다른 프로젝트의 메모리 폴더를 골랐을 때 그쪽 색인과 메모리가 말없이 덮이지 않게).
fn export(memory: &Path, dest: &Path, overwrite: bool) -> Result<Transfer, String> {
    let files = list_files(memory);
    if files.is_empty() {
        return Err("이 폴더에는 내보낼 메모리가 없습니다".into());
    }
    if overlaps(memory, dest) {
        return Err("메모리 폴더나 그 하위 폴더로는 내보낼 수 없습니다".into());
    }
    let target = dest.to_string_lossy().into_owned();
    if !overwrite {
        let clash = files.iter().filter(|relative| dest.join(relative).exists()).count();
        if clash > 0 {
            return Ok(Transfer { copied: 0, target, backup: None, clash });
        }
    }
    fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    let copied = copy_tree(memory, dest, false).map_err(|e| e.to_string())?;
    Ok(Transfer { copied, target, backup: None, clash: 0 })
}

fn import(memory: &Path, source: &Path) -> Result<Transfer, String> {
    // 메모리 파일(.md)만 가져온다. 저장소 폴더처럼 엉뚱한 폴더를 골랐을 때 그 안의 모든 파일이 메모리 폴더로 들어가지 않게 한다.
    let markdown = list_files(source).iter().filter(|p| is_markdown(p)).count();
    if markdown == 0 {
        return Err("메모리 파일(.md)이 없는 폴더입니다".into());
    }
    if markdown > MAX_IMPORT_FILES {
        return Err(format!("메모리 폴더로 보이지 않습니다(.md 파일 {markdown}개). 내보낸 메모리가 든 폴더를 선택해 주세요"));
    }
    if overlaps(memory, source) {
        return Err("메모리 폴더 자체에서는 가져올 수 없습니다".into());
    }
    // 기존 메모리가 있으면 통째로 백업해 둔다.
    let mut backup = None;
    if !list_files(memory).is_empty() {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let dir = memory.with_file_name(format!("memory.backup-{stamp}"));
        copy_tree(memory, &dir, false).map_err(|e| format!("백업 실패: {e}"))?;
        backup = Some(dir.to_string_lossy().into_owned());
    }
    fs::create_dir_all(memory).map_err(|e| e.to_string())?;
    // 복사하다 멈추면 앞의 파일은 이미 들어와 있다. 그 사실과 백업해 둔 곳을 함께 알린다.
    let copied = copy_tree(source, memory, true).map_err(|e| {
        let kept = backup.as_ref().map(|dir| format!(" 가져오기 전의 메모리: {dir}")).unwrap_or_default();
        format!("{e} (일부 파일은 이미 복사되었을 수 있습니다.{kept})")
    })?;
    Ok(Transfer { copied, target: memory.to_string_lossy().into_owned(), backup, clash: 0 })
}

/// 이 폴더의 메모리를 `dest`로 복사한다.
#[tauri::command]
pub async fn memory_export(cwd: String, dest: String, overwrite: Option<bool>) -> Result<Transfer, String> {
    export(&memory_dir(&locations()?, &cwd), Path::new(&dest), overwrite.unwrap_or(false))
}

/// `source`의 메모리를 이 폴더의 메모리로 들여온다.
#[tauri::command]
pub async fn memory_import(cwd: String, source: String) -> Result<Transfer, String> {
    import(&memory_dir(&locations()?, &cwd), Path::new(&source))
}

/// 메모리 폴더를 탐색기로 연다. 없는 폴더를 만들지는 않는다(이 항목은 메모리를 읽기만 한다).
#[tauri::command]
pub async fn memory_open(cwd: String) -> Result<(), String> {
    let dir = memory_dir(&locations()?, &cwd);
    if !dir.is_dir() {
        return Err(format!("아직 메모리 폴더가 없습니다: {}", dir.display()));
    }
    Command::new("explorer.exe").arg(dir).spawn().map(drop).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cypher-memory-{name}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn 내보낸_것을_다른_곳에서_가져온다() {
        let root = fresh("roundtrip");
        let (a, out, b) = (root.join("a").join("memory"), root.join("out"), root.join("b").join("memory"));
        fs::create_dir_all(a.join("sub")).unwrap();
        fs::write(a.join(INDEX), "- [가](ga.md) — 첫째\n").unwrap();
        fs::write(a.join("ga.md"), "가").unwrap();
        fs::write(a.join("sub").join("na.md"), "나").unwrap();

        let exported = export(&a, &out, false).unwrap();
        assert_eq!(exported.copied, 3);
        assert_eq!(fs::read_to_string(out.join("sub").join("na.md")).unwrap(), "나");
        // 같은 곳에 다시 내보내면 덮어쓰기 전에 묻는다(아무것도 복사하지 않고 겹치는 수만 알린다).
        fs::write(out.join("ga.md"), "바뀜").unwrap();
        let again = export(&a, &out, false).unwrap();
        assert_eq!((again.copied, again.clash), (0, 3));
        assert_eq!(fs::read_to_string(out.join("ga.md")).unwrap(), "바뀜");
        assert_eq!(export(&a, &out, true).unwrap().copied, 3);
        assert_eq!(fs::read_to_string(out.join("ga.md")).unwrap(), "가");

        let imported = import(&b, &out).unwrap();
        assert_eq!((imported.copied, imported.backup.is_none()), (3, true));
        assert_eq!(fs::read_to_string(b.join("ga.md")).unwrap(), "가");
    }

    #[test]
    fn 색인을_합칠_때_같은_메모리의_줄은_하나만_둔다() {
        // 설명만 달라진 줄은 들어온 것으로 바꾸고, 새 메모리만 덧붙인다. 기존 줄 끝(CRLF)은 그대로 둔다.
        let existing = "# 메모리\r\n- [가](ga.md) — 옛 설명\r\n- [나](na.md) — 그대로\r\n";
        let incoming = "- [가](ga.md) — 새 설명\n- [나](na.md) — 그대로\n- [다](da.md) — 새 메모리\n";
        assert_eq!(
            merge_index(existing, incoming),
            "# 메모리\r\n- [가](ga.md) — 새 설명\r\n- [나](na.md) — 그대로\r\n- [다](da.md) — 새 메모리\r\n"
        );
        // 두 번 가져와도 늘지 않는다.
        let once = merge_index(existing, incoming);
        assert_eq!(merge_index(&once, incoming), once);
    }

    #[test]
    fn 가져올_때_기존_메모리를_백업하고_색인을_합친다() {
        let root = fresh("merge");
        let (memory, source) = (root.join("p").join("memory"), root.join("in"));
        fs::create_dir_all(&memory).unwrap();
        fs::create_dir_all(&source).unwrap();
        fs::write(memory.join(INDEX), "- [옛](old.md) — 옛 메모리\n- [공통](both.md) — 둘 다\n").unwrap();
        fs::write(memory.join("old.md"), "옛").unwrap();
        fs::write(memory.join("both.md"), "기존 내용").unwrap();
        fs::write(source.join(INDEX), "- [공통](both.md) — 둘 다\n- [새](new.md) — 새 메모리\n").unwrap();
        fs::write(source.join("new.md"), "새").unwrap();
        fs::write(source.join("both.md"), "들어온 내용").unwrap();

        let result = import(&memory, &source).unwrap();
        assert_eq!(result.copied, 3);
        // 색인은 합쳐지고, 기존 파일은 남고, 같은 이름은 들어온 것으로 바뀐다.
        assert_eq!(
            fs::read_to_string(memory.join(INDEX)).unwrap(),
            "- [옛](old.md) — 옛 메모리\n- [공통](both.md) — 둘 다\n- [새](new.md) — 새 메모리\n"
        );
        assert_eq!(fs::read_to_string(memory.join("old.md")).unwrap(), "옛");
        assert_eq!(fs::read_to_string(memory.join("both.md")).unwrap(), "들어온 내용");
        // 바뀌기 전 내용은 백업에 남아 있다.
        let backup = PathBuf::from(result.backup.unwrap());
        assert_eq!(fs::read_to_string(backup.join("both.md")).unwrap(), "기존 내용");
    }

    #[test]
    fn 잘못된_대상은_거절한다() {
        let root = fresh("reject");
        let memory = root.join("memory");
        fs::create_dir_all(&memory).unwrap();
        assert!(export(&memory, &root.join("out"), false).is_err()); // 내보낼 것이 없음
        fs::write(memory.join("a.md"), "x").unwrap();
        assert!(export(&memory, &memory.join("inside"), false).is_err()); // 자기 안으로
        assert!(import(&memory, &memory).is_err()); // 자기 자신에서
        let empty = root.join("empty");
        fs::create_dir_all(&empty).unwrap();
        fs::write(empty.join("note.txt"), "x").unwrap();
        assert!(import(&memory, &empty).is_err()); // .md 없음
    }

    #[test]
    fn 가져올_때는_메모리_파일만_복사한다() {
        let root = fresh("only-md");
        let (memory, source) = (root.join("p").join("memory"), root.join("repo"));
        fs::create_dir_all(source.join(".git")).unwrap();
        fs::write(source.join("README.MD"), "읽어 보기").unwrap();
        fs::write(source.join("main.rs"), "fn main() {}").unwrap();
        fs::write(source.join(".git").join("config"), "x").unwrap();
        let result = import(&memory, &source).unwrap();
        assert_eq!(result.copied, 1);
        assert!(memory.join("README.MD").is_file());
        assert!(!memory.join("main.rs").exists() && !memory.join(".git").exists());
    }

    /// 임시 폴더 안에 홈·Claude 설정 폴더·프로젝트를 차린다.
    fn sandbox(name: &str) -> (Locations, PathBuf) {
        let root = paths::absolutize(&fresh(name));
        let project = root.join("proj");
        fs::create_dir_all(project.join("sub")).unwrap();
        fs::create_dir_all(project.join(".git")).unwrap();
        (Locations::at(&root), project)
    }

    #[test]
    fn 하위_폴더에서도_저장소_뿌리의_메모리_폴더를_본다() {
        let (loc, project) = sandbox("dir-shared");
        let shared = loc.project_store(&project).memory_dir();
        fs::create_dir_all(&shared).unwrap();
        fs::write(shared.join("a.md"), "가").unwrap();
        assert_eq!(memory_dir(&loc, &project.join("sub").to_string_lossy()), shared);
        // 아직 메모리가 없어도 저장소 뿌리 쪽을 가리킨다.
        fs::remove_file(shared.join("a.md")).unwrap();
        assert_eq!(memory_dir(&loc, &project.join("sub").to_string_lossy()), shared);
    }

    #[test]
    fn 이_폴더에만_메모리가_있으면_그것을_본다() {
        let (loc, project) = sandbox("dir-here");
        let sub = project.join("sub");
        let here = loc.projects_dir().join(paths::project_key(&sub)).join("memory");
        fs::create_dir_all(&here).unwrap();
        fs::write(here.join("a.md"), "가").unwrap();
        assert_eq!(memory_dir(&loc, &sub.to_string_lossy()), here);
    }

    #[test]
    fn 분석_결과를_화면이_읽는_값으로_바꾼다() {
        let (loc, project) = sandbox("view");
        fs::write(project.join("CLAUDE.md"), "# 지시\n- 한국어로 답한다\n@docs/more.md\n").unwrap();
        fs::create_dir_all(project.join("docs")).unwrap();
        fs::write(project.join("docs").join("more.md"), "더 읽을 것\n").unwrap();
        let memory = loc.project_store(&project).memory_dir();
        fs::create_dir_all(&memory).unwrap();
        fs::write(memory.join(INDEX), "- [가](ga.md) — 첫째\n- [없음](gone.md) — 끊긴 줄\n").unwrap();
        fs::write(memory.join("ga.md"), "---\nname: 가 메모리\ndescription: 첫째\ntype: user\n---\n본문\n").unwrap();

        let a = analysis::analyze(&loc, &project, &AnalyzeOptions::default());
        let v = view(&a);
        let entries = v["entries"].as_array().unwrap();
        let by_kind = |kind: &str| entries.iter().filter(|e| e["kind"] == kind).collect::<Vec<_>>();
        assert_eq!(by_kind("project")[0]["title"], "프로젝트 지시 (팀 공유)");
        assert_eq!(by_kind("project")[0]["load"], "startup");
        assert_eq!(by_kind("local")[0]["exists"], false);
        let topic = by_kind("memory")[0];
        assert_eq!((topic["title"].as_str(), topic["topic"]["type"].as_str()), (Some("가 메모리"), Some("user")));
        assert_eq!(by_kind("index")[0]["worst"], "error", "끊긴 색인 줄은 오류다");
        // 세션을 시작할 때 읽는 것: 프로젝트 지시, 그 import, 색인.
        let plan: Vec<(&str, u64)> = v["plan"].as_array().unwrap().iter().map(|r| (r["title"].as_str().unwrap(), r["depth"].as_u64().unwrap())).collect();
        assert_eq!(plan, [("프로젝트 지시 (팀 공유)", 0), ("more.md", 1), ("색인 (MEMORY.md)", 0)]);
        assert_eq!(v["startupFiles"], 2);
        assert!(v["findings"].as_array().unwrap().iter().any(|f| f["code"] == "index-dangling" && f["opens"] == true && f["line"] == 2));
        assert_eq!(v["auto"]["on"], true);
    }

    #[test]
    fn 적은_경로를_프로젝트_기준_상대_경로로_바꾼다() {
        let (_, project) = sandbox("rule-target");
        fs::create_dir_all(project.join("src").join("api")).unwrap();
        fs::write(project.join("src").join("api").join("user.ts"), "x").unwrap();
        let want = Path::new("src").join("api").join("user.ts").to_string_lossy().into_owned();
        let whole = project.join("src").join("api").join("user.ts").to_string_lossy().into_owned();
        // 전체 경로, 대소문자만 다른 전체 경로, 대문자 상대 경로, 앞에 구분자가 붙은 경로, / 구분자.
        assert_eq!(relative_target(&project, &whole), want);
        assert_eq!(relative_target(&project, &whole.to_uppercase()), want);
        assert_eq!(relative_target(&project, "SRC\\API\\USER.TS"), want);
        assert_eq!(relative_target(&project, "\\src\\api\\user.ts"), want);
        assert_eq!(relative_target(&project, " src/api/user.ts "), want);
        // 없는 파일은 적은 그대로(구분자만 맞춰서).
        assert_eq!(relative_target(&project, "src/web/App.vue"), "src\\web\\App.vue");
        // 이름이 프로젝트 폴더로 시작할 뿐인 다른 폴더는 프로젝트 안으로 보지 않는다.
        let sibling = format!("{}-old\\src\\a.ts", project.to_string_lossy());
        assert_eq!(relative_target(&project, &sibling), sibling);
    }

    #[test]
    fn 하위_폴더에서_시작한_세션의_기록도_센다() {
        let (loc, project) = sandbox("usage-sub");
        let sub = project.join("sub");
        let memory = loc.project_store(&project).memory_dir();
        fs::create_dir_all(&memory).unwrap();
        fs::write(memory.join("a.md"), "가").unwrap();
        let read = |file: &str| {
            let path = memory.join(file).to_string_lossy().replace('\\', "\\\\");
            format!(r#"{{"type":"assistant","timestamp":"2026-12-01T00:00:00Z","message":{{"content":[{{"type":"tool_use","id":"t","name":"Read","input":{{"file_path":"{path}"}}}}]}}}}"#)
        };
        // 저장소 뿌리에서 시작한 세션 하나, 하위 폴더에서 시작한 세션 하나.
        let at_root = loc.project_store(&project).transcripts_dir();
        fs::write(at_root.join("s1.jsonl"), format!("{}\n", read("a.md"))).unwrap();
        let at_sub = loc.projects_dir().join(paths::project_key(&sub));
        fs::create_dir_all(&at_sub).unwrap();
        fs::write(at_sub.join("s2.jsonl"), format!("{}\n", read("a.md"))).unwrap();
        let from_sub = usage::scan_project(&loc, &sub, &memory);
        assert_eq!((from_sub.sessions, from_sub.by_file.get("a.md").map(|u| u.reads)), (2, Some(2)));
        // 저장소 뿌리에서 보면 그 폴더의 기록만(같은 폴더를 두 번 세지 않는다).
        let from_root = usage::scan_project(&loc, &project, &memory);
        assert_eq!((from_root.sessions, from_root.by_file.get("a.md").map(|u| u.reads)), (1, Some(1)));
    }
}
