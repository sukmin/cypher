//! 작업 폴더 하나를 기준으로 Claude Code가 읽는 메모리 파일 전체를 찾는다 (`/memory`, `/context all`에 해당).

use std::path::{Path, PathBuf};

use crate::automem::Topic;
use crate::fsutil::Texts;
use crate::locations::Locations;
use crate::markdown::Doc;
use crate::memindex::{CutReason, Index};
use crate::{fsutil, imports, memfolder, paths, rules};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// 조직 관리 정책 CLAUDE.md
    Managed,
    /// `~/.claude/CLAUDE.md`
    User,
    /// `~/.claude/rules/**/*.md`
    UserRule,
    /// 작업 폴더의 상위 폴더에 있는 CLAUDE.md / CLAUDE.local.md
    Ancestor,
    /// `./CLAUDE.md`
    Project,
    /// `./.claude/CLAUDE.md`
    ProjectDotClaude,
    /// `./CLAUDE.local.md`
    Local,
    /// `./.claude/rules/**/*.md`
    ProjectRule,
    /// 작업 폴더 아래 하위 폴더의 CLAUDE.md — 그 폴더 파일을 다룰 때 로드
    Subdir,
    /// 자동 메모리 `MEMORY.md`
    AutoIndex,
    /// 자동 메모리 주제 파일
    AutoTopic,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Managed => "관리 정책 (조직)",
            Kind::User => "사용자 (모든 프로젝트)",
            Kind::UserRule => "사용자 규칙",
            Kind::Ancestor => "상위 폴더",
            Kind::Project => "프로젝트 (팀 공유)",
            Kind::ProjectDotClaude => "프로젝트 (.claude/)",
            Kind::Local => "로컬 (나만)",
            Kind::ProjectRule => "프로젝트 규칙",
            Kind::Subdir => "하위 폴더",
            Kind::AutoIndex => "자동 메모리 색인",
            Kind::AutoTopic => "자동 메모리",
        }
    }

    pub fn is_instruction(self) -> bool {
        !matches!(self, Kind::AutoIndex | Kind::AutoTopic)
    }

    pub fn is_auto(self) -> bool {
        matches!(self, Kind::AutoIndex | Kind::AutoTopic)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadMode {
    /// 세션 시작 시 전체 로드
    Startup,
    /// 세션 시작 시 일부만 (MEMORY.md 200줄/25KB)
    StartupPartial,
    /// 관련 파일을 다룰 때·필요할 때 로드
    OnDemand,
    /// 자동 메모리가 꺼져 있어 읽히지 않음 (MEMORY.md·메모)
    Off,
    /// 파일이 없음
    Missing,
}

impl LoadMode {
    pub fn label(self) -> &'static str {
        match self {
            LoadMode::Startup => "시작 시 로드",
            LoadMode::StartupPartial => "시작 시 일부",
            LoadMode::OnDemand => "필요할 때",
            LoadMode::Off => "꺼짐",
            LoadMode::Missing => "없음",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub kind: Kind,
    pub path: PathBuf,
    pub exists: bool,
    pub load: LoadMode,
    /// 조건부 규칙의 `paths:` 패턴
    pub rule_patterns: Vec<String>,
    /// 자동 메모리 주제의 frontmatter
    pub topic: Option<Topic>,
    pub lines: usize,
    pub bytes: usize,
    pub mtime: Option<std::time::SystemTime>,
}

impl Entry {
    fn new(kind: Kind, path: PathBuf, default_load: LoadMode, texts: &Texts) -> Entry {
        let path = paths::clean(&path);
        let (exists, lines, bytes) = match texts.get(&path) {
            Some(t) if path.is_file() => (true, fsutil::line_count(&t), t.len()),
            _ => (false, 0, 0),
        };
        let mtime = fsutil::mtime(&path);
        Entry {
            mtime,
            kind,
            path,
            exists,
            load: if exists { default_load } else { LoadMode::Missing },
            rule_patterns: Vec::new(),
            topic: None,
            lines,
            bytes,
        }
    }

    pub fn file_name(&self) -> String {
        self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    /// Claude Code를 실행하는 폴더
    pub work_dir: PathBuf,
    pub git_root: Option<PathBuf>,
    pub auto_dir: PathBuf,
    /// 계산된 기본 자동 메모리 폴더와 다른 폴더를 직접 고른 경우
    pub auto_dir_overridden: bool,
    pub entries: Vec<Entry>,
    /// 이 결과를 찾을 때 쓴 저장 위치. Snapshot을 받는 쪽이 위치를 물을 때 쓴다.
    pub locations: Locations,
}

impl Snapshot {
    pub fn find(&self, path: &Path) -> Option<&Entry> {
        self.entries.iter().find(|e| e.path == path)
    }

    pub fn of_kind(&self, kind: Kind) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(move |e| e.kind == kind)
    }

    /// 세션 시작 시 로드되는 순서대로 (없는 파일 제외).
    pub fn startup_entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries
            .iter()
            .filter(|e| matches!(e.load, LoadMode::Startup | LoadMode::StartupPartial))
    }
}

const SUBDIR_SCAN_DEPTH: usize = 8;
const SUBDIR_SCAN_LIMIT: usize = 200;

/// `loc`의 저장 위치 기준으로 작업 폴더의 메모리 파일을 찾는다. 결과 Snapshot은 `loc`을 보관한다.
/// 테스트만 쓴다. GUI와 명령줄 도구는 `analysis::analyze`로 찾는다.
#[cfg(test)]
pub fn discover(loc: &Locations, work_dir: &Path, auto_dir_override: Option<&Path>) -> Snapshot {
    let auto_on = crate::settings::auto_memory_status(loc, Some(&paths::absolutize(work_dir))).effective;
    discover_with(loc, work_dir, auto_dir_override, auto_on, &Texts::default())
}

/// `discover`와 같되, 자동 메모리가 켜져 있는가(`auto_on`)를 부르는 쪽이 정한다.
/// 분석이 자동 메모리 상태를 한 번만 계산해 로드 모드와 결과에 같은 값을 쓰게 한다.
/// 파일 본문은 `texts`로 읽어 두므로, 분석의 나머지 계산이 같은 본문을 이어받는다.
pub(crate) fn discover_with(loc: &Locations, work_dir: &Path, auto_dir_override: Option<&Path>, auto_on: bool, texts: &Texts) -> Snapshot {
    let work_dir = paths::absolutize(work_dir);
    let git_root = paths::git_main_root(&work_dir).map(|p| paths::clean(&p));
    let computed_auto = loc.project_store(&work_dir).memory_dir();
    let auto_dir = auto_dir_override.map(Path::to_path_buf).unwrap_or_else(|| computed_auto.clone());
    let mut entries = Vec::new();

    // 1. 관리 정책 → 2. 사용자 → 사용자 규칙
    entries.push(Entry::new(Kind::Managed, loc.managed_claude_md(), LoadMode::Startup, texts));
    entries.push(Entry::new(Kind::User, loc.user_claude_md(), LoadMode::Startup, texts));
    push_rules(&mut entries, Kind::UserRule, &loc.user_rules_dir(), texts);

    // 3. 상위 폴더 (먼 곳부터), 존재하는 것만. 홈의 ~/.claude 는 이미 위에서 다룸.
    // Claude Code는 파일 시스템 최상위(`/`, `C:\`) 바로 앞에서 멈춘다 (최상위 폴더 자체는 읽지 않음).
    // 위치에 탐색 한계가 있으면(테스트의 임시 뿌리) 그 안의 상위 폴더만 본다.
    let ceiling = loc.ancestor_ceiling().map(paths::absolutize);
    let mut ancestors: Vec<&Path> = work_dir
        .ancestors()
        .skip(1)
        .filter(|d| d.parent().is_some() && ceiling.as_ref().is_none_or(|c| d.starts_with(c)))
        .collect();
    ancestors.reverse();
    // 폴더마다 Claude Code와 같은 순서: CLAUDE.md → .claude/CLAUDE.md → .claude/rules → CLAUDE.local.md
    // 어떤 `.claude` 폴더가 사용자 설정 폴더인지: 그 안의 CLAUDE.md가 사용자 CLAUDE.md와 같은가
    let user_md = paths::absolutize(&loc.user_claude_md());
    let is_user_dir = |dot_claude: &Path| paths::absolutize(&dot_claude.join("CLAUDE.md")) == user_md;
    for dir in ancestors {
        let push = |entries: &mut Vec<Entry>, p: PathBuf| {
            let e = Entry::new(Kind::Ancestor, p, LoadMode::Startup, texts);
            if e.exists {
                entries.push(e);
            }
        };
        push(&mut entries, dir.join("CLAUDE.md"));
        // 홈 폴더의 .claude는 사용자 설정 폴더라 위에서 이미 다뤘다
        let dot_claude = dir.join(".claude");
        if !is_user_dir(&dot_claude) {
            push(&mut entries, dot_claude.join("CLAUDE.md"));
            push_rules(&mut entries, Kind::Ancestor, &dot_claude.join("rules"), texts);
        }
        push(&mut entries, dir.join("CLAUDE.local.md"));
    }

    // 4. 프로젝트 → 로컬 (없어도 표시해서 만들 수 있게)
    entries.push(Entry::new(Kind::Project, work_dir.join("CLAUDE.md"), LoadMode::Startup, texts));
    // 홈 폴더를 프로젝트로 열었으면 그 .claude는 사용자 설정 폴더라 위에서 이미 넣었다
    let project_dot = work_dir.join(".claude");
    let dot_is_user = is_user_dir(&project_dot);
    let dot = Entry::new(Kind::ProjectDotClaude, project_dot.join("CLAUDE.md"), LoadMode::Startup, texts);
    if dot.exists && !dot_is_user {
        entries.push(dot);
    }
    entries.push(Entry::new(Kind::Local, work_dir.join("CLAUDE.local.md"), LoadMode::Startup, texts));
    if !dot_is_user {
        push_rules(&mut entries, Kind::ProjectRule, &project_dot.join("rules"), texts);
    }

    // 5. 하위 폴더 CLAUDE.md (필요할 때 로드)
    for p in scan_subdirs(&work_dir) {
        entries.push(Entry::new(Kind::Subdir, p, LoadMode::OnDemand, texts));
    }

    // 6. 자동 메모리
    entries.push(Entry::new(Kind::AutoIndex, auto_dir.join(memfolder::INDEX_FILE), LoadMode::StartupPartial, texts));
    if let Some(e) = entries.last_mut()
        && e.exists
            && let Some(t) = texts.get(&e.path)
                && Index::new(&t).cutoff().is_none() {
                    e.load = LoadMode::Startup;
                }
    // 자동 메모리가 꺼져 있으면 Claude Code는 MEMORY.md도 메모도 읽지 않는다 (토큰 예산에 넣지 않음)
    if !auto_on && let Some(e) = entries.last_mut() {
        e.load = LoadMode::Off;
    }
    for p in memfolder::topic_files(&auto_dir) {
        let topic = Topic::from_text(&p, texts.get(&p).as_deref().unwrap_or_default());
        let mut e = Entry::new(Kind::AutoTopic, p, if auto_on { LoadMode::OnDemand } else { LoadMode::Off }, texts);
        e.topic = Some(topic);
        entries.push(e);
    }

    Snapshot {
        auto_dir_overridden: auto_dir != computed_auto,
        work_dir,
        git_root,
        auto_dir: paths::clean(&auto_dir),
        entries,
        locations: loc.clone(),
    }
}

fn push_rules(entries: &mut Vec<Entry>, kind: Kind, dir: &Path, texts: &Texts) {
    for p in rules::list_rule_files(dir) {
        let rule = rules::from_text(&p, texts.get(&p).as_deref().unwrap_or_default());
        let load = if rule.is_conditional() { LoadMode::OnDemand } else { LoadMode::Startup };
        let mut e = Entry::new(kind, p, load, texts);
        e.rule_patterns = rule.patterns;
        entries.push(e);
    }
}

fn scan_subdirs(work_dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let walker = ignore::WalkBuilder::new(work_dir)
        .max_depth(Some(SUBDIR_SCAN_DEPTH))
        .hidden(true)
        .filter_entry(|e| {
            let n = e.file_name();
            n != "node_modules" && n != "target" && n != ".git"
        })
        .build();
    // .gitignore를 따르는 걷기로 무시된 폴더(빌드 결과물 등)는 건너뛰되, 파일은 폴더마다 직접 확인한다.
    // CLAUDE.local.md는 보통 .gitignore에 들어 있어 걷기 결과에는 나오지 않지만 Claude Code는 읽는다.
    'walk: for entry in walker.flatten() {
        if entry.depth() < 1 || !entry.file_type().is_some_and(|t| t.is_dir()) {
            continue;
        }
        for name in ["CLAUDE.md", "CLAUDE.local.md"] {
            let p = entry.path().join(name);
            if p.is_file() {
                out.push(p);
                if out.len() >= SUBDIR_SCAN_LIMIT {
                    break 'walk;
                }
            }
        }
    }
    out.sort();
    out
}

/// 로드 미리보기의 한 줄: 파일 또는 그 파일이 가져온 import.
#[derive(Debug, Clone)]
pub struct LoadRow {
    pub order: usize,
    pub kind: Kind,
    pub path: PathBuf,
    /// 0 = 파일 자체, 1.. = import 깊이
    pub depth: usize,
    pub mode: LoadMode,
    pub lines: usize,
    pub bytes: usize,
    pub tokens: usize,
    pub note: Option<String>,
}

/// 파일 하나가 세션에 들어갈 때의 추정 토큰 수 — 종류별 토큰 규칙은 여기 한 곳에만 둔다.
/// MEMORY.md는 실제로 읽히는 앞부분만, 나머지(지시 파일·메모·import로 가져온 파일, 종류를 모르는 파일)는
/// Claude가 받는 본문(블록 HTML 주석을 뺀 본문)으로 센다 (Claude Code가 주석을 지우고 읽으므로).
/// 분석의 파일별 토큰·로드 계획과 편집기가 모두 이 함수를 부른다.
pub fn tokens_of(kind: Option<Kind>, text: &str) -> usize {
    if kind == Some(Kind::AutoIndex) {
        fsutil::estimate_tokens(Index::new(text).loaded_part())
    } else {
        fsutil::estimate_tokens(&Doc::new(text).claude_text())
    }
}

/// `/context all`의 Memory files 목록에 해당: 세션 시작 시 로드되는 파일과 import를 순서대로 펼친다.
/// 테스트만 쓴다. GUI와 명령줄 도구는 `analysis::analyze` 결과의 로드 계획을 쓴다.
#[cfg(test)]
pub fn load_plan(snap: &Snapshot) -> Vec<LoadRow> {
    load_plan_with(snap, &Texts::default())
}

/// `load_plan`과 같되, 파일 본문을 `texts`에서 얻는다 (분석은 찾기 단계에서 읽은 본문을 이어 쓴다).
pub(crate) fn load_plan_with(snap: &Snapshot, texts: &Texts) -> Vec<LoadRow> {
    let mut rows = Vec::new();
    for (idx, e) in snap.startup_entries().enumerate() {
        let order = idx + 1;
        let Some(text) = texts.get(&e.path) else { continue };
        if e.kind == Kind::AutoIndex {
            let index = Index::new(&text);
            let part = index.loaded_part();
            let note = index.cutoff().map(|c| {
                format!(
                    "{}줄부터 잘림 ({}), {}줄 중 {}줄만 로드",
                    c.first_cut_line,
                    match c.reason {
                        CutReason::Lines => "200줄 초과",
                        CutReason::Bytes => "25KB 초과",
                    },
                    fsutil::line_count(&text),
                    fsutil::line_count(part)
                )
            });
            rows.push(LoadRow {
                order,
                kind: e.kind,
                path: e.path.clone(),
                depth: 0,
                mode: e.load,
                lines: fsutil::line_count(part),
                bytes: part.len(),
                tokens: tokens_of(Some(e.kind), &text),
                note,
            });
            continue;
        }
        rows.push(LoadRow {
            order,
            kind: e.kind,
            path: e.path.clone(),
            depth: 0,
            mode: e.load,
            lines: e.lines,
            bytes: e.bytes,
            tokens: tokens_of(Some(e.kind), &text),
            note: None,
        });
        for imp in imports::tree_with(&snap.locations, &e.path, &text, texts) {
            let mut flat = Vec::new();
            imp.walk(&mut flat);
            for i in &flat {
                let (lines, bytes, tokens) = if i.exists && !i.cycle {
                    match texts.get(&i.resolved) {
                        Some(t) => (fsutil::line_count(&t), t.len(), tokens_of(None, &t)),
                        None => (0, 0, 0),
                    }
                } else {
                    (0, 0, 0)
                };
                let note = if !i.exists {
                    Some(format!("@{} — 파일 없음", i.raw))
                } else if i.cycle {
                    Some(format!("@{} — 순환 참조, 건너뜀", i.raw))
                } else if i.truncated {
                    Some(format!("최대 {}단계 — 이 파일의 import는 따라가지 않음", imports::MAX_IMPORT_DEPTH))
                } else {
                    None
                };
                rows.push(LoadRow {
                    order,
                    kind: e.kind,
                    path: i.resolved.clone(),
                    depth: i.depth,
                    mode: if i.exists && !i.cycle { LoadMode::Startup } else { LoadMode::Missing },
                    lines,
                    bytes,
                    tokens,
                    note,
                });
            }
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::locations::Locations;
    use std::fs;

    fn tmp(name: &str) -> PathBuf {
        let t = paths::absolutize(&std::env::temp_dir()).join(format!("lorellin-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        t
    }

    #[test]
    fn managed_policy_in_managed_folder_is_found_as_organization_policy() {
        let t = tmp("managed");
        let loc = Locations::at(&t.join("root"));
        fs::create_dir_all(t.join("root/managed")).unwrap();
        fs::write(t.join("root/managed/CLAUDE.md"), "- 회사 규칙").unwrap();
        fs::create_dir_all(t.join("proj")).unwrap();

        let s = discover(&loc, &t.join("proj"), None);
        let managed = s.of_kind(Kind::Managed).next().unwrap();
        assert_eq!(managed.path, t.join("root/managed/CLAUDE.md"));
        assert!(managed.exists);
        assert_eq!(managed.load, LoadMode::Startup);
        assert_eq!(managed.kind.label(), "관리 정책 (조직)");
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn user_instructions_and_rules_come_from_the_claude_config_folder() {
        let t = tmp("userfiles");
        let loc = Locations::at(&t.join("root"));
        let claude = t.join("root/home/.claude");
        fs::create_dir_all(claude.join("rules/lang")).unwrap();
        fs::write(claude.join("CLAUDE.md"), "- 한국어로 답한다").unwrap();
        fs::write(claude.join("rules/style.md"), "- 공백 2칸").unwrap();
        fs::write(claude.join("rules/lang/rust.md"), "---\npaths: \"**/*.rs\"\n---\n- clippy").unwrap();
        fs::create_dir_all(t.join("proj")).unwrap();

        let s = discover(&loc, &t.join("proj"), None);
        let user = s.of_kind(Kind::User).next().unwrap();
        assert_eq!(user.path, claude.join("CLAUDE.md"));
        assert!(user.exists);
        let rules: Vec<(PathBuf, LoadMode)> = s.of_kind(Kind::UserRule).map(|e| (e.path.clone(), e.load)).collect();
        assert_eq!(
            rules,
            vec![
                (claude.join("rules").join("lang").join("rust.md"), LoadMode::OnDemand),
                (claude.join("rules").join("style.md"), LoadMode::Startup),
            ]
        );
        // 자동 메모리 폴더도 같은 Claude 설정 폴더의 프로젝트 저장소 아래, 그리고 결과가 들고 다니는 위치도 같은 폴더를 가리킨다
        assert!(s.auto_dir.starts_with(claude.join("projects")));
        assert!(!s.auto_dir_overridden);
        assert_eq!(s.locations.user_claude_md(), claude.join("CLAUDE.md"));
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn home_imports_resolve_under_the_home_of_locations_and_count_in_the_load_plan() {
        let t = tmp("homeimport");
        let loc = Locations::at(&t.join("root"));
        let notes = t.join("root/home/lorellin-notes");
        fs::create_dir_all(&notes).unwrap();
        fs::write(notes.join("extra.md"), "가져온 지시 한 줄\n둘째 줄\n").unwrap();
        fs::create_dir_all(t.join("proj")).unwrap();
        fs::write(t.join("proj/CLAUDE.md"), "- 프로젝트\n@~/lorellin-notes/extra.md\n").unwrap();

        let rows = load_plan(&discover(&loc, &t.join("proj"), None));
        let imported = rows.iter().find(|r| r.depth == 1).expect("가져온 파일 줄");
        assert_eq!(imported.path, notes.join("extra.md"));
        assert_eq!(imported.mode, LoadMode::Startup);
        assert_eq!(imported.lines, 2);
        assert!(imported.tokens > 0);
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn subfolder_local_files_are_found_even_when_gitignored() {
        let proj = std::env::temp_dir().join(format!("lorellin-sublocal-{}", std::process::id()));
        let _ = fs::remove_dir_all(&proj);
        fs::create_dir_all(proj.join(".git")).unwrap();
        fs::create_dir_all(proj.join("pkg/api")).unwrap();
        fs::create_dir_all(proj.join("build/out")).unwrap();
        fs::write(proj.join(".gitignore"), "CLAUDE.local.md\nbuild/\n").unwrap();
        fs::write(proj.join("pkg/api/CLAUDE.local.md"), "나만").unwrap();
        fs::write(proj.join("build/out/CLAUDE.md"), "생성물").unwrap();
        let found = scan_subdirs(&proj);
        assert_eq!(found, vec![proj.join("pkg/api/CLAUDE.local.md")], "무시된 build/는 건너뜀");
        let _ = fs::remove_dir_all(&proj);
    }

    #[test]
    fn home_folder_as_project_does_not_list_user_files_twice() {
        let t = tmp("homeproj");
        let loc = Locations::at(&t);
        let home = t.join("home");
        fs::create_dir_all(home.join(".claude/rules")).unwrap();
        fs::write(home.join(".claude/CLAUDE.md"), "- 한국어로 답한다").unwrap();
        fs::write(home.join(".claude/rules/style.md"), "- 공백 2칸").unwrap();
        let s = discover(&loc, &home, Some(&home.join("mem")));
        let kinds: Vec<Kind> = s.entries.iter().filter(|e| e.exists && e.path.starts_with(home.join(".claude"))).map(|e| e.kind).collect();
        assert_eq!(kinds, vec![Kind::User, Kind::UserRule], "~/.claude 파일은 사용자 파일로 한 번만");
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn memory_is_not_loaded_when_auto_memory_is_off() {
        let proj = std::env::temp_dir().join(format!("lorellin-amoff-{}", std::process::id()));
        let _ = fs::remove_dir_all(&proj);
        fs::create_dir_all(proj.join(".claude")).unwrap();
        fs::create_dir_all(proj.join("mem")).unwrap();
        fs::write(proj.join(".claude/settings.local.json"), r#"{"autoMemoryEnabled": false}"#).unwrap();
        fs::write(proj.join("mem/MEMORY.md"), "- [a](a.md)\n").unwrap();
        fs::write(proj.join("mem/a.md"), "---\nname: a\n---\nx").unwrap();
        let s = discover(&Locations::at(&proj.join("loc")), &proj, Some(&proj.join("mem")));
        assert_eq!(s.of_kind(Kind::AutoIndex).next().unwrap().load, LoadMode::Off);
        assert!(s.of_kind(Kind::AutoTopic).all(|e| e.load == LoadMode::Off));
        assert!(load_plan(&s).iter().all(|r| r.kind != Kind::AutoIndex), "토큰 예산에 넣지 않음");
        let _ = fs::remove_dir_all(&proj);
    }

    #[test]
    fn parent_folders_dot_claude_files_and_rules_are_loaded() {
        let root = paths::absolutize(&std::env::temp_dir()).join(format!("lorellin-anc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join(".claude/rules")).unwrap();
        fs::create_dir_all(root.join("pkg/web")).unwrap();
        fs::write(root.join("CLAUDE.md"), "루트").unwrap();
        fs::write(root.join(".claude/CLAUDE.md"), "루트 .claude").unwrap();
        fs::write(root.join(".claude/rules/style.md"), "- 공백 2칸").unwrap();
        fs::write(root.join(".claude/rules/api.md"), "---\npaths: src/api/**\n---\nAPI").unwrap();
        fs::write(root.join("CLAUDE.local.md"), "나만").unwrap();
        let s = discover(&Locations::at(&root), &root.join("pkg/web"), Some(&root.join("mem")));
        let ups: Vec<(String, LoadMode)> = s
            .of_kind(Kind::Ancestor)
            .filter_map(|e| e.path.strip_prefix(&root).ok().map(|r| (r.to_string_lossy().replace('\\', "/"), e.load)))
            .collect();
        assert_eq!(
            ups,
            vec![
                ("CLAUDE.md".into(), LoadMode::Startup),
                (".claude/CLAUDE.md".into(), LoadMode::Startup),
                (".claude/rules/api.md".into(), LoadMode::OnDemand),
                (".claude/rules/style.md".into(), LoadMode::Startup),
                ("CLAUDE.local.md".into(), LoadMode::Startup),
            ]
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn parent_folders_outside_the_locations_root_are_not_read() {
        let t = tmp("ceiling");
        let root = t.join("root");
        fs::create_dir_all(root.join("a/proj")).unwrap();
        fs::create_dir_all(t.join("other/proj")).unwrap();
        fs::write(t.join("CLAUDE.md"), "뿌리 밖").unwrap();
        fs::write(t.join("other/CLAUDE.md"), "뿌리 밖 형제").unwrap();
        fs::write(root.join("CLAUDE.md"), "뿌리").unwrap();
        fs::write(root.join("a/CLAUDE.md"), "뿌리 안").unwrap();
        let loc = Locations::at(&root);

        let s = discover(&loc, &root.join("a/proj"), None);
        let ups: Vec<PathBuf> = s.of_kind(Kind::Ancestor).map(|e| e.path.clone()).collect();
        assert_eq!(ups, vec![root.join("CLAUDE.md"), root.join("a").join("CLAUDE.md")], "뿌리 안의 상위 폴더만");

        // 작업 폴더가 뿌리 밖이면 상위 폴더를 하나도 보지 않는다
        let s = discover(&loc, &t.join("other/proj"), None);
        assert_eq!(s.of_kind(Kind::Ancestor).count(), 0, "뿌리 밖 작업 폴더의 상위 폴더는 읽지 않음");
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn discovers_project_files_rules_and_subdirs() {
        let tmp = paths::absolutize(&std::env::temp_dir()).join(format!("lorellin-disc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let proj = tmp.join("proj");
        fs::create_dir_all(proj.join(".claude/rules")).unwrap();
        fs::create_dir_all(proj.join("pkg/api")).unwrap();
        fs::write(proj.join("CLAUDE.md"), "# 지침\n@docs.md\n").unwrap();
        fs::write(proj.join("docs.md"), "doc").unwrap();
        fs::write(proj.join(".claude/rules/style.md"), "- 공백 2칸").unwrap();
        fs::write(proj.join(".claude/rules/api.md"), "---\npaths: pkg/api/**\n---\nAPI").unwrap();
        fs::write(proj.join("pkg/api/CLAUDE.md"), "sub").unwrap();
        let mem = tmp.join("mem");
        fs::create_dir_all(&mem).unwrap();
        fs::write(mem.join("MEMORY.md"), "- [a](a.md)\n").unwrap();
        fs::write(mem.join("a.md"), "---\nname: a\ntype: user\n---\nx").unwrap();

        let s = discover(&Locations::at(&tmp.join("loc")), &proj, Some(&mem));
        assert!(s.of_kind(Kind::Project).next().unwrap().exists);
        assert!(!s.of_kind(Kind::Local).next().unwrap().exists);
        let rules: Vec<_> = s.of_kind(Kind::ProjectRule).collect();
        assert_eq!(rules.len(), 2);
        assert_eq!(rules.iter().find(|r| r.file_name() == "api.md").unwrap().load, LoadMode::OnDemand);
        assert_eq!(rules.iter().find(|r| r.file_name() == "style.md").unwrap().load, LoadMode::Startup);
        assert_eq!(s.of_kind(Kind::Subdir).count(), 1);
        assert_eq!(s.of_kind(Kind::AutoTopic).count(), 1);
        assert_eq!(s.of_kind(Kind::AutoIndex).next().unwrap().load, LoadMode::Startup);

        let plan = load_plan(&s);
        let proj_rows: Vec<_> = plan.iter().filter(|r| r.kind == Kind::Project).collect();
        assert_eq!(proj_rows.len(), 2, "CLAUDE.md + its @docs.md import");
        assert_eq!(proj_rows[1].depth, 1);
        assert!(plan.iter().all(|r| r.kind != Kind::Subdir));
        let _ = fs::remove_dir_all(&tmp);
    }
}
