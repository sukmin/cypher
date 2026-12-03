//! 작업 폴더 하나를 분석한 결과(Analysis): Claude Code가 무엇을 읽는지 한 시점에 계산한다.
//!
//! GUI와 명령줄 도구는 프로젝트 파일 찾기·자동 메모리 상태·로드 계획·점검을 따로 엮지 않고
//! `analyze` 하나를 불러 결과를 통째로 쓴다. 그래서 조각끼리 서로 다른 때의 상태를 보지 않는다.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::audit::{self, AuditOptions, Finding};
use crate::discover::{self, LoadMode, LoadRow, Snapshot};
use crate::locations::{Locations, ProjectMemoryDir};
use crate::fsutil::Texts;
use crate::{paths, usage};
use crate::settings::{self, AutoMemoryStatus};

/// 분석 옵션.
#[derive(Debug, Clone)]
pub struct AnalyzeOptions {
    /// 직접 고른 자동 메모리 폴더. `None`이면 작업 폴더에서 계산한 기본 폴더.
    pub memory_dir: Option<PathBuf>,
    /// 시간 관련 점검(오래된 메모 등)의 기준 시각. 기본값은 지금.
    pub now: SystemTime,
}

impl Default for AnalyzeOptions {
    fn default() -> AnalyzeOptions {
        AnalyzeOptions { memory_dir: None, now: SystemTime::now() }
    }
}

/// 작업 폴더 하나에 대해 Claude Code가 무엇을 읽는지 한 시점에 계산한 결과.
/// 백그라운드 스레드에서 만들어 화면 스레드로 넘길 수 있다.
#[derive(Debug, Clone)]
pub struct Analysis {
    /// 프로젝트 파일 목록
    pub snapshot: Snapshot,
    /// 자동 메모리 상태. MEMORY.md·메모의 로드 모드("꺼짐")도 이 값으로 정했다.
    pub auto_memory: AutoMemoryStatus,
    /// 세션 시작 때 읽는 파일·import와 토큰
    pub load_plan: Vec<LoadRow>,
    /// 점검 결과 (무시 목록을 거르기 전). 토큰 예산 점검은 위 로드 계획의 합계를 쓴다.
    pub findings: Vec<Finding>,
    /// `~/.claude/projects/*/memory` 목록 — 다른 프로젝트 메모 폴더
    pub project_dirs: Vec<ProjectMemoryDir>,
    /// 지시 파일 본문을 파일마다 한 줄로 정규화해 이어 붙인 것.
    /// 사용 기록 스캔이 이미 지시에 적힌 '매번 하는 말'을 가려내는 데 쓴다.
    pub known_instructions: String,
    /// 파일별 추정 토큰 수 — 로드 계획과 같은 규칙
    tokens: HashMap<PathBuf, usize>,
}

impl Analysis {
    /// 이 파일이 세션에 들어갈 때의 추정 토큰 수. 로드 계획과 같은 규칙이다:
    /// 지시 파일·메모·import로 가져온 파일은 블록 HTML 주석을 뺀 본문, MEMORY.md는 실제로 읽히는 앞부분.
    /// 이 분석에서 찾지 못했거나 읽지 못한 파일이면 `None`.
    pub fn tokens(&self, path: &Path) -> Option<usize> {
        self.tokens.get(path).copied()
    }
}

/// `loc`의 저장 위치 기준으로 작업 폴더를 분석한다.
pub fn analyze(loc: &Locations, work_dir: &Path, opts: &AnalyzeOptions) -> Analysis {
    let work_dir = paths::absolutize(work_dir);
    // 자동 메모리 상태는 여기서 한 번만 계산해 로드 모드와 결과에 함께 쓴다
    let auto_memory = settings::auto_memory_status(loc, Some(&work_dir));
    // 찾기 단계에서 읽은 본문을 로드 계획·점검·토큰·지시 본문이 이어받는다 (파일마다 한 번만 읽는다)
    let texts = Texts::default();
    let snapshot = discover::discover_with(loc, &work_dir, opts.memory_dir.as_deref(), auto_memory.effective, &texts);
    let load_plan = discover::load_plan_with(&snapshot, &texts);
    let project_dirs = loc.project_memory_dirs();
    let audit_opts = AuditOptions { project_dirs: project_dirs.clone(), now: opts.now };
    let findings = audit::audit_planned(&snapshot, &audit_opts, &load_plan, &texts);
    let mut tokens: HashMap<PathBuf, usize> = snapshot
        .entries
        .iter()
        .filter(|e| e.exists)
        .filter_map(|e| texts.get(&e.path).map(|t| (e.path.clone(), discover::tokens_of(Some(e.kind), &t))))
        .collect();
    // import로 가져온 파일은 로드 계획의 행에서 (이미 찾은 파일이면 위 값과 같다)
    for r in load_plan.iter().filter(|r| r.depth > 0 && r.mode == LoadMode::Startup) {
        tokens.entry(r.path.clone()).or_insert(r.tokens);
    }
    let known_instructions = snapshot
        .entries
        .iter()
        .filter(|e| e.exists && e.kind.is_instruction())
        .filter_map(|e| texts.get(&e.path))
        .map(|t| usage::normalize(&t.replace('\n', " ")))
        .collect::<Vec<_>>()
        .join("\n");
    Analysis { snapshot, auto_memory, load_plan, findings, project_dirs, known_instructions, tokens }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discover::{Kind, LoadMode};
    use crate::locations::Locations;
    use crate::paths;
    use crate::settings::Scope;
    use std::fs;
    use std::path::{Path, PathBuf};

    /// `<임시>/root` 아래의 위치, `<임시>/proj` 작업 폴더. 셸 환경 변수는 비어 있다.
    fn sandbox(name: &str) -> (PathBuf, Locations, PathBuf) {
        let t = paths::absolutize(&std::env::temp_dir()).join(format!("lorellin-analysis-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        let proj = t.join("proj");
        fs::create_dir_all(&proj).unwrap();
        (t.clone(), Locations::at(&t.join("root")), proj)
    }

    /// 메모 폴더에 MEMORY.md와 메모 하나를 둔다.
    fn memory(dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("MEMORY.md"), "- [a](a.md) — 메모 a\n").unwrap();
        fs::write(dir.join("a.md"), "---\nname: a\ndescription: 메모 a\ntype: user\n---\n본문\n").unwrap();
    }

    fn put_user_settings(loc: &Locations, proj: &Path, json: Option<&str>) {
        let p = loc.settings_path(Scope::User, Some(proj)).unwrap();
        match json {
            Some(j) => {
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(p, j).unwrap();
            }
            None => {
                let _ = fs::remove_file(p);
            }
        }
    }

    /// 자동 메모리 상태, MEMORY.md·메모 로드 모드, 로드 계획에 MEMORY.md가 있는가.
    fn auto_view(a: &Analysis) -> (bool, LoadMode, Vec<LoadMode>, bool) {
        let s = &a.snapshot;
        (
            a.auto_memory.effective,
            s.of_kind(Kind::AutoIndex).next().unwrap().load,
            s.of_kind(Kind::AutoTopic).map(|e| e.load).collect(),
            a.load_plan.iter().any(|r| r.kind == Kind::AutoIndex),
        )
    }

    #[test]
    fn turning_auto_memory_off_in_user_settings_turns_off_status_load_modes_and_plan_together() {
        let (t, loc, proj) = sandbox("usersettings");
        let mem = loc.project_store(&proj).memory_dir();
        memory(&mem);

        put_user_settings(&loc, &proj, Some(r#"{"autoMemoryEnabled": false}"#));
        let off = analyze(&loc, &proj, &AnalyzeOptions::default());
        assert_eq!(auto_view(&off), (false, LoadMode::Off, vec![LoadMode::Off], false), "설정으로 끄면 상태·로드 모드·로드 계획이 함께 꺼짐");

        put_user_settings(&loc, &proj, None);
        let on = analyze(&loc, &proj, &AnalyzeOptions::default());
        assert_eq!(auto_view(&on), (true, LoadMode::Startup, vec![LoadMode::OnDemand], true), "설정을 지우면 함께 켜짐");
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn shell_env_that_disables_auto_memory_turns_off_status_load_modes_and_plan_together() {
        let (t, loc, proj) = sandbox("shellenv");
        memory(&loc.project_store(&proj).memory_dir());
        let shell_off = loc.with_auto_memory_env(Some("1".into()));

        let a = analyze(&shell_off, &proj, &AnalyzeOptions::default());
        assert_eq!(auto_view(&a), (false, LoadMode::Off, vec![LoadMode::Off], false), "셸 환경 변수로 끄면 셋이 함께 꺼짐");
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn token_budget_warning_states_the_same_total_as_the_load_plan() {
        let (t, loc, proj) = sandbox("budget");
        // 한글은 글자당 1토큰: CLAUDE.md 6,000, CLAUDE.local.md는 주석을 빼면 1
        fs::write(proj.join("CLAUDE.md"), "가".repeat(6000)).unwrap();
        fs::write(proj.join("CLAUDE.local.md"), format!("<!--\n{}\n-->\n나\n", "다".repeat(3000))).unwrap();

        let a = analyze(&loc, &proj, &AnalyzeOptions::default());
        let row = |p: &Path| a.load_plan.iter().find(|r| r.path == p).map(|r| r.tokens);
        assert_eq!(row(&proj.join("CLAUDE.md")), Some(6000));
        assert_eq!(row(&proj.join("CLAUDE.local.md")), Some(1), "로드 계획은 블록 주석을 빼고 센다");
        let plan_total: usize = a.load_plan.iter().map(|r| r.tokens).sum();
        let budget = a.findings.iter().find(|f| f.code == "token-budget").expect("예산 경고");
        assert!(budget.message.contains(&format!("약 {plan_total} 토큰")), "예산 경고의 합계({})가 로드 계획 합계 {plan_total}와 같아야 함", budget.message);
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn import_between_a_leading_horizontal_rule_and_a_later_rule_is_followed() {
        let (t, loc, proj) = sandbox("leadingrule");
        fs::create_dir_all(proj.join("docs")).unwrap();
        fs::write(proj.join("docs/a.md"), "가져온 지시").unwrap();
        // 맨 앞 `---`는 가로줄이다. 사이 줄이 YAML이 아니므로 frontmatter로 보지 않는다
        fs::write(proj.join("CLAUDE.md"), "---\r\n@docs/a.md\r\n@nope.md\r\n---\r\n본문\r\n").unwrap();

        let a = analyze(&loc, &proj, &AnalyzeOptions::default());
        let imported: Vec<&Path> = a.load_plan.iter().filter(|r| r.depth > 0).map(|r| r.path.as_path()).collect();
        assert_eq!(imported, vec![proj.join("docs/a.md").as_path(), proj.join("nope.md").as_path()], "로드 계획");
        let missing: Vec<_> = a.findings.iter().filter(|f| f.code == "import-missing").map(|f| f.line).collect();
        assert_eq!(missing, vec![Some(3)], "사이 줄도 점검한다");
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn imports_follow_commonmark_inline_code_in_import_tree_and_load_plan() {
        let (t, loc, proj) = sandbox("inlinecode");
        fs::create_dir_all(proj.join("docs")).unwrap();
        fs::write(proj.join("docs/hidden.md"), "숨김").unwrap();
        fs::write(proj.join("docs/live.md"), "보임").unwrap();
        // 이중 백틱 코드 안의 @경로는 코드, 짝 없는 백틱 뒤의 @경로는 본문
        let text = "``예시 @docs/hidden.md ` 끝`` 입니다\n짝 없는 ` 백틱 뒤 @docs/live.md\n";
        fs::write(proj.join("CLAUDE.md"), text).unwrap();

        let tree: Vec<String> = crate::imports::tree(&loc, &proj.join("CLAUDE.md"), text).into_iter().map(|i| i.raw).collect();
        assert_eq!(tree, vec!["docs/live.md"], "import 트리");
        let a = analyze(&loc, &proj, &AnalyzeOptions::default());
        let imported: Vec<&Path> = a.load_plan.iter().filter(|r| r.depth > 0).map(|r| r.path.as_path()).collect();
        assert_eq!(imported, vec![proj.join("docs/live.md").as_path()], "로드 계획");
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn file_tokens_follow_the_load_plan_rule_for_memos_and_memory_index() {
        let (t, loc, proj) = sandbox("filetokens");
        let mem = proj.join("mem");
        fs::create_dir_all(&mem).unwrap();
        // 블록 주석을 빼면 "가나다" 3토큰
        fs::write(mem.join("a.md"), format!("<!--\n{}\n-->\n가나다\n", "다".repeat(500))).unwrap();
        // 250줄 중 앞 200줄만 읽힌다: 줄마다 ASCII 3바이트 + 한글 1글자 → 600/4 + 200 = 350
        fs::write(mem.join("MEMORY.md"), "- 가\n".repeat(250)).unwrap();
        // 메모를 import로 가져와 로드 계획에도 나오게 한다
        fs::write(proj.join("CLAUDE.md"), "@mem/a.md\n").unwrap();

        let opts = AnalyzeOptions { memory_dir: Some(mem.clone()), ..Default::default() };
        let a = analyze(&loc, &proj, &opts);
        let plan_tokens = |p: &Path| a.load_plan.iter().find(|r| r.path == p).map(|r| r.tokens);

        assert_eq!(a.tokens(&mem.join("a.md")), Some(3), "메모는 블록 주석을 빼고 센다");
        assert_eq!(plan_tokens(&mem.join("a.md")), Some(3), "로드 계획의 import 행과 같은 값");
        assert_eq!(a.tokens(&mem.join("MEMORY.md")), Some(350), "MEMORY.md는 읽히는 앞부분만");
        assert_eq!(plan_tokens(&mem.join("MEMORY.md")), Some(350), "로드 계획의 MEMORY.md 행과 같은 값");
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn non_utf8_file_gets_encoding_warning_and_load_plan_counts_the_same_replaced_text() {
        let (t, loc, proj) = sandbox("nonutf8");
        // "가" + 잘못된 바이트 2개 + "나\n" = 9바이트. 읽으면 잘못된 바이트가 대체 문자(�, 3바이트) 2개가 된다
        let claude_md = proj.join("CLAUDE.md");
        fs::write(&claude_md, ["가".as_bytes(), &[0xFF, 0xFE], "나\n".as_bytes()].concat()).unwrap();

        let a = analyze(&loc, &proj, &AnalyzeOptions::default());
        assert!(
            a.findings.iter().any(|f| f.code == "encoding" && f.path == claude_md),
            "UTF-8이 아닌 파일에 인코딩 경고"
        );
        let row = a.load_plan.iter().find(|r| r.path == claude_md).expect("로드 계획의 CLAUDE.md 행");
        assert_eq!((row.lines, row.bytes), (1, 13), "로드 계획은 대체 문자로 바꾼 본문 \"가��나\\n\"을 센다");
        assert_eq!(row.tokens, 4, "비ASCII 4글자 (줄 끝 개행은 세지 않음)");
        assert_eq!(a.tokens(&claude_md), Some(4), "파일별 토큰도 같은 본문");
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn chosen_memory_folder_is_used_instead_of_the_default_one() {
        let (t, loc, proj) = sandbox("chosenmem");
        let default_dir = loc.project_store(&proj).memory_dir();
        fs::create_dir_all(&default_dir).unwrap();
        fs::write(default_dir.join("MEMORY.md"), "- [b](b.md) — 기본 폴더 메모\n").unwrap();
        fs::write(default_dir.join("b.md"), "기본 폴더 메모").unwrap();
        let chosen = t.join("chosen");
        memory(&chosen);

        let opts = AnalyzeOptions { memory_dir: Some(chosen.clone()), ..Default::default() };
        let a = analyze(&loc, &proj, &opts);
        let topics: Vec<PathBuf> = a.snapshot.of_kind(Kind::AutoTopic).map(|e| e.path.clone()).collect();
        assert_eq!(topics, vec![chosen.join("a.md")], "고른 폴더의 메모만");
        let index_rows: Vec<&Path> = a.load_plan.iter().filter(|r| r.kind == Kind::AutoIndex).map(|r| r.path.as_path()).collect();
        assert_eq!(index_rows, vec![chosen.join("MEMORY.md").as_path()], "로드 계획의 MEMORY.md도 고른 폴더의 것");
        assert!(a.tokens(&chosen.join("a.md")).is_some());
        assert_eq!(a.tokens(&default_dir.join("b.md")), None, "기본 폴더의 메모는 분석에 쓰이지 않음");
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn fixed_now_is_used_by_time_based_checks() {
        let (t, loc, proj) = sandbox("fixednow");
        let mem = t.join("mem");
        memory(&mem);
        let old = |now: SystemTime| {
            let opts = AnalyzeOptions { memory_dir: Some(mem.clone()), now };
            analyze(&loc, &proj, &opts).findings.iter().filter(|f| f.code == "memo-old").map(|f| f.path.clone()).collect::<Vec<_>>()
        };

        assert!(old(SystemTime::now()).is_empty(), "방금 만든 메모는 오래되지 않았다");
        let later = SystemTime::now() + std::time::Duration::from_secs(200 * 86_400);
        assert_eq!(old(later), vec![mem.join("a.md")], "200일 뒤를 지금으로 두면 오래된 메모");
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn known_instructions_hold_normalized_instruction_text_but_not_memos() {
        let (t, loc, proj) = sandbox("known");
        fs::write(proj.join("CLAUDE.md"), "항상   한국어로\n답한다.").unwrap();
        let mem = t.join("mem");
        memory(&mem);

        let a = analyze(&loc, &proj, &AnalyzeOptions { memory_dir: Some(mem), ..Default::default() });
        // 상위 폴더 탐색은 `Locations::at`의 뿌리 안으로 한정되므로 임시 폴더 위의 지시 파일은 들어오지 않는다.
        // 지시 파일은 이 프로젝트의 CLAUDE.md 하나뿐이다.
        assert_eq!(a.known_instructions, "항상 한국어로 답한다", "공백을 모으고 끝 문장 부호를 뗀 지시 본문만 — 메모는 지시 본문이 아님");
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn analysis_can_be_sent_to_another_thread() {
        let (t, loc, proj) = sandbox("send");
        let a = std::thread::spawn(move || analyze(&loc, &proj, &AnalyzeOptions::default())).join().unwrap();
        assert!(a.snapshot.of_kind(Kind::Project).next().is_some());
        let _ = fs::remove_dir_all(&t);
    }
}
