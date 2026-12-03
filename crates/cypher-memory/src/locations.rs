//! Claude Code와 메모리 관리가 무엇을 어디에 두는가: 저장 위치를 모두 아는 `Locations` 값.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use crate::memfolder;
use crate::paths;
use crate::settings::{AUTO_MEMORY_ENV, Scope};

/// Claude Code와 메모리 관리의 저장 위치. 복제가 싸고, 만든 뒤에는 바뀌지 않는다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Locations {
    /// 홈 폴더
    home: PathBuf,
    /// Claude 설정 폴더 (`CLAUDE_CONFIG_DIR`을 반영한 결과)
    claude_dir: PathBuf,
    /// 조직 관리 정책 폴더 후보 (우선순위 순)
    managed_dirs: Vec<PathBuf>,
    /// 메모리 관리 데이터 폴더 (`<앱 설정 폴더>/cypher/memory`). 앱 설정 폴더를 모르면 없음.
    data_dir: Option<PathBuf>,
    /// 앱을 실행한 셸의 `CLAUDE_CODE_DISABLE_AUTO_MEMORY` 값
    auto_memory_env: Option<String>,
    /// 상위 폴더 탐색의 한계: 있으면 이 폴더 안의 상위 폴더만 본다. 없으면 파일 시스템 뿌리 직전까지.
    ancestor_ceiling: Option<PathBuf>,
}

/// 한 프로젝트(작업 폴더)의 저장소: `<Claude 설정 폴더>/projects/<키>/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectStore {
    /// 프로젝트 키 (git 메인 루트 기준)
    pub key: String,
    /// 저장소 폴더
    pub dir: PathBuf,
}

impl ProjectStore {
    /// 기본 자동 메모리 폴더 (`<저장소>/memory`)
    pub fn memory_dir(&self) -> PathBuf {
        self.dir.join("memory")
    }

    /// 대화 기록(`*.jsonl`)이 있는 폴더 (저장소 폴더 자신)
    pub fn transcripts_dir(&self) -> PathBuf {
        self.dir.clone()
    }
}

/// 프로젝트 저장소 하나의 메모 폴더 (`<projects>/<키>/memory`)와 메모 파일 수.
#[derive(Debug, Clone)]
pub struct ProjectMemoryDir {
    pub key: String,
    pub memory_dir: PathBuf,
    pub file_count: usize,
}

impl Locations {
    /// 운영체제와 프로세스 환경에서 한 번 읽어 만든다. GUI 시작부와 명령줄 도구만 부른다.
    pub fn from_os() -> Locations {
        Locations::from_raw(
            dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")),
            std::env::var_os("CLAUDE_CONFIG_DIR"),
            dirs::config_dir(),
            std::env::var(AUTO_MEMORY_ENV).ok(),
        )
    }

    /// 원시 값으로 위치를 계산한다 (운영체제를 읽지 않는다).
    /// - `claude_config_dir`: `CLAUDE_CONFIG_DIR` 값. 없거나 비어 있으면 `<홈>/.claude`.
    /// - `config_dir`: 앱 설정 폴더 (`dirs::config_dir()`). 메모리 관리 데이터는 그 아래 `cypher/memory`.
    /// - `auto_memory_env`: 셸의 `CLAUDE_CODE_DISABLE_AUTO_MEMORY` 값.
    pub fn from_raw(
        home: PathBuf,
        claude_config_dir: Option<OsString>,
        config_dir: Option<PathBuf>,
        auto_memory_env: Option<String>,
    ) -> Locations {
        let claude_dir = match claude_config_dir {
            Some(p) if !p.is_empty() => PathBuf::from(p),
            _ => home.join(".claude"),
        };
        Locations {
            home,
            claude_dir,
            managed_dirs: os_managed_dirs(),
            data_dir: config_dir.map(|d| d.join("cypher").join("memory")),
            auto_memory_env,
            ancestor_ceiling: None,
        }
    }

    /// 테스트용: 홈, Claude 설정 폴더, 관리 정책 폴더, 앱 데이터 폴더를 모두 `root` 아래에 두고
    /// 셸 환경 변수는 비운다. 상위 폴더 탐색도 `root` 안에서 멈춘다.
    pub fn at(root: &Path) -> Locations {
        let home = root.join("home");
        Locations {
            claude_dir: home.join(".claude"),
            home,
            managed_dirs: vec![root.join("managed")],
            data_dir: Some(root.join("config").join("cypher").join("memory")),
            auto_memory_env: None,
            ancestor_ceiling: Some(root.to_path_buf()),
        }
    }

    /// 테스트용: 셸의 `CLAUDE_CODE_DISABLE_AUTO_MEMORY` 값만 바꾼 사본.
    #[cfg(test)]
    pub fn with_auto_memory_env(mut self, value: Option<String>) -> Locations {
        self.auto_memory_env = value;
        self
    }

    /// 앱을 실행한 셸의 `CLAUDE_CODE_DISABLE_AUTO_MEMORY` 값.
    pub fn auto_memory_env(&self) -> Option<&str> {
        self.auto_memory_env.as_deref()
    }

    /// 상위 폴더 탐색의 한계 폴더. 있으면 그 안(그 폴더 포함)의 상위 폴더만 본다.
    /// 운영체제에서 만든 값은 없음 — 파일 시스템 뿌리 직전까지 본다.
    pub fn ancestor_ceiling(&self) -> Option<&Path> {
        self.ancestor_ceiling.as_deref()
    }

    /// 홈 폴더
    pub fn home(&self) -> &Path {
        &self.home
    }

    /// 관리 정책 CLAUDE.md: 존재하는 첫 후보, 없으면 첫 후보(OS 기본 경로).
    pub fn managed_claude_md(&self) -> PathBuf {
        self.pick_managed("CLAUDE.md")
    }

    /// 관리 설정 파일: 존재하는 첫 후보, 없으면 첫 후보(OS 기본 경로).
    pub fn managed_settings(&self) -> PathBuf {
        self.pick_managed("managed-settings.json")
    }

    fn pick_managed(&self, file: &str) -> PathBuf {
        let candidates: Vec<PathBuf> = self.managed_dirs.iter().map(|d| d.join(file)).collect();
        candidates
            .iter()
            .find(|p| p.exists())
            .cloned()
            .unwrap_or_else(|| candidates.into_iter().next().unwrap_or_default())
    }

    /// 설정 범위별 설정 파일. 프로젝트·로컬 범위는 프로젝트 폴더가 있어야 답이 있다.
    pub fn settings_path(&self, scope: Scope, project_dir: Option<&Path>) -> Option<PathBuf> {
        match scope {
            Scope::Managed => Some(self.managed_settings()),
            Scope::User => Some(self.user_settings()),
            Scope::Project => project_dir.map(|d| d.join(".claude").join("settings.json")),
            Scope::Local => project_dir.map(|d| d.join(".claude").join("settings.local.json")),
        }
    }

    /// `~/` (또는 `~\`)로 시작하는 import 경로를 홈 기준으로 푼다. 아니면 없음.
    pub fn expand_home(&self, raw: &str) -> Option<PathBuf> {
        raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")).map(|rest| self.home.join(rest))
    }

    /// 프로젝트 저장소마다의 메모 폴더 목록 (`~/.claude/projects/*/memory`, 메모 파일 수가 많은 순).
    pub fn project_memory_dirs(&self) -> Vec<ProjectMemoryDir> {
        let mut out = Vec::new();
        let Ok(rd) = fs::read_dir(self.projects_dir()) else {
            return out;
        };
        for e in rd.flatten() {
            let mem = e.path().join("memory");
            if !mem.is_dir() {
                continue;
            }
            let file_count = fs::read_dir(&mem)
                .map(|r| {
                    r.flatten()
                        .filter(|f| f.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("md")) && !memfolder::is_index(&f.file_name().to_string_lossy()))
                        .count()
                })
                .unwrap_or(0);
            out.push(ProjectMemoryDir {
                key: e.file_name().to_string_lossy().into_owned(),
                memory_dir: mem,
                file_count,
            });
        }
        out.sort_by(|a, b| b.file_count.cmp(&a.file_count).then(a.key.cmp(&b.key)));
        out
    }

    /// 프로젝트 저장소들이 있는 폴더 (`~/.claude/projects`)
    pub fn projects_dir(&self) -> PathBuf {
        self.claude_dir.join("projects")
    }

    /// 작업 폴더의 프로젝트 저장소. 키는 git 메인 루트(워크트리면 원래 저장소) 기준이다.
    pub fn project_store(&self, work_dir: &Path) -> ProjectStore {
        let root = paths::git_main_root(work_dir).unwrap_or_else(|| work_dir.to_path_buf());
        let key = paths::project_key(&root);
        ProjectStore { dir: self.projects_dir().join(&key), key }
    }

    /// 메모 폴더 → 프로젝트 저장소 역방향 조회.
    /// 폴더가 `<projects>/<키>/<아무 이름>`이면(`memory`가 아니어도) 그 `<키>`의 저장소를 답한다 —
    /// 옛 보관함 이름 규칙을 그대로 지키기 위해서다. 그 밖의 위치(직접 고른 폴더 등)면 없음.
    /// 경로 비교는 Windows에서만 대소문자를 무시한다.
    pub fn store_of_memory_dir(&self, memory_dir: &Path) -> Option<ProjectStore> {
        let memory_dir = paths::absolutize(memory_dir);
        let projects = paths::absolutize(&self.projects_dir());
        let parent = memory_dir.parent()?;
        if !parent.parent().is_some_and(|pp| same_dir(pp, &projects)) {
            return None;
        }
        let key = parent.file_name()?.to_string_lossy().into_owned();
        Some(ProjectStore { dir: self.projects_dir().join(&key), key })
    }

    /// 백업 기록 폴더 (`<메모리 관리 데이터>/backups`)
    pub fn backups_dir(&self) -> Option<PathBuf> {
        self.data_dir.as_ref().map(|d| d.join("backups"))
    }

    /// 보관한 메모의 뿌리 폴더 (`<메모리 관리 데이터>/archive`)
    pub fn archive_root(&self) -> Option<PathBuf> {
        self.data_dir.as_ref().map(|d| d.join("archive"))
    }

    /// Claude 설정 폴더 (`~/.claude` 또는 `CLAUDE_CONFIG_DIR`). 묶음의 사용자 영역 뿌리.
    pub fn claude_dir(&self) -> &Path {
        &self.claude_dir
    }

    /// 사용자 CLAUDE.md (`~/.claude/CLAUDE.md`)
    pub fn user_claude_md(&self) -> PathBuf {
        self.claude_dir.join("CLAUDE.md")
    }

    /// 사용자 규칙 폴더 (`~/.claude/rules`)
    pub fn user_rules_dir(&self) -> PathBuf {
        self.claude_dir.join("rules")
    }

    /// 사용자 설정 파일 (`~/.claude/settings.json`)
    pub fn user_settings(&self) -> PathBuf {
        self.claude_dir.join("settings.json")
    }
}

/// 조직 관리 정책 폴더 후보 (존재 여부와 무관하게 OS 기본값 순).
fn os_managed_dirs() -> Vec<PathBuf> {
    if cfg!(target_os = "windows") {
        vec![
            PathBuf::from(r"C:\Program Files\ClaudeCode"),
            PathBuf::from(r"C:\ProgramData\ClaudeCode"),
        ]
    } else if cfg!(target_os = "macos") {
        vec![PathBuf::from("/Library/Application Support/ClaudeCode")]
    } else {
        vec![PathBuf::from("/etc/claude-code")]
    }
}

/// 같은 폴더인가: 구분자를 `/`로 맞추고, Windows에서는 대소문자를 무시한다.
fn same_dir(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        let s = paths::clean(p).to_string_lossy().replace('\\', "/");
        if cfg!(windows) { s.to_lowercase() } else { s }
    };
    norm(a) == norm(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_config_dir_overrides_home_claude_folder() {
        let home = PathBuf::from("/h");
        let loc = Locations::from_raw(home.clone(), Some(OsString::from("/custom")), None, None);
        assert_eq!(loc.user_claude_md(), Path::new("/custom/CLAUDE.md"));
        assert_eq!(loc.user_rules_dir(), Path::new("/custom/rules"));
        assert_eq!(loc.user_settings(), Path::new("/custom/settings.json"));

        for unset in [None, Some(OsString::new())] {
            let loc = Locations::from_raw(home.clone(), unset, None, None);
            assert_eq!(loc.user_claude_md(), Path::new("/h/.claude/CLAUDE.md"));
        }
    }

    fn tmp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("lorellin-loc-{name}-{}", std::process::id()))
    }

    #[test]
    fn at_root_puts_everything_under_root_with_no_shell_env() {
        let root = PathBuf::from("/sandbox");
        let loc = Locations::at(&root);
        assert_eq!(loc.auto_memory_env(), None);
        let all = [
            loc.home().to_path_buf(),
            loc.user_claude_md(),
            loc.user_rules_dir(),
            loc.user_settings(),
            loc.managed_claude_md(),
            loc.managed_settings(),
            loc.projects_dir(),
            loc.project_store(Path::new("/w")).dir,
            loc.backups_dir().unwrap(),
            loc.archive_root().unwrap(),
        ];
        for p in all {
            assert!(p.starts_with(&root), "{}가 {} 아래에 없다", p.display(), root.display());
        }

        assert_eq!(loc.ancestor_ceiling(), Some(root.as_path()));
        let os_like = Locations::from_raw(PathBuf::from("/h"), None, None, None);
        assert_eq!(os_like.ancestor_ceiling(), None, "운영체제에서 만든 값은 한계 없음");

        let with_env = loc.clone().with_auto_memory_env(Some("1".into()));
        assert_eq!(with_env.auto_memory_env(), Some("1"));
        assert_eq!(with_env.user_claude_md(), loc.user_claude_md());
    }

    /// `<tmp>/main` 저장소와 그 워크트리 `<tmp>/wt`를 만든다.
    fn make_worktree(tmp: &Path) -> (PathBuf, PathBuf) {
        let main = tmp.join("main");
        let wt = tmp.join("wt");
        let wt_gitdir = main.join(".git").join("worktrees").join("wt");
        fs::create_dir_all(&wt_gitdir).unwrap();
        fs::create_dir_all(wt.join("sub")).unwrap();
        fs::write(wt_gitdir.join("commondir"), "../..\n").unwrap();
        fs::write(wt.join(".git"), format!("gitdir: {}\n", wt_gitdir.display())).unwrap();
        (main, wt)
    }

    #[test]
    fn project_store_of_work_dir_is_keyed_by_git_main_root() {
        let t = tmp("store");
        let (main, wt) = make_worktree(&t);
        let loc = Locations::at(&t.join("root"));

        let store = loc.project_store(&main);
        assert_eq!(store.key, paths::project_key(&main));
        assert_eq!(store.dir, t.join("root").join("home").join(".claude").join("projects").join(&store.key));
        assert_eq!(store.memory_dir(), store.dir.join("memory"));
        assert_eq!(store.transcripts_dir(), store.dir);

        // 워크트리의 하위 폴더도 원래 저장소의 키를 쓴다
        let from_wt = loc.project_store(&wt.join("sub"));
        assert_eq!(from_wt.key, paths::project_key(&paths::absolutize(&main)));

        // git 밖의 폴더는 그 폴더 자신의 키
        let plain = t.join("plain");
        fs::create_dir_all(&plain).unwrap();
        assert_eq!(loc.project_store(&plain).key, paths::project_key(&plain));
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn default_memory_dir_maps_back_to_its_store_but_custom_dir_does_not() {
        let t = tmp("reverse");
        let work = t.join("proj");
        fs::create_dir_all(&work).unwrap();
        let loc = Locations::at(&t.join("root"));
        let store = loc.project_store(&work);
        fs::create_dir_all(store.memory_dir()).unwrap();

        assert_eq!(loc.store_of_memory_dir(&store.memory_dir()), Some(store.clone()));
        // 아직 없는 기본 메모 폴더도 같은 규칙
        let other = loc.projects_dir().join("C--other").join("memory");
        assert_eq!(loc.store_of_memory_dir(&other).map(|s| s.key), Some("C--other".to_string()));

        let custom = t.join("my-notes").join("memory");
        fs::create_dir_all(&custom).unwrap();
        assert_eq!(loc.store_of_memory_dir(&custom), None);
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn reverse_lookup_ignores_case_only_on_windows() {
        let root = tmp("case");
        let loc = Locations::at(&root);
        let shouted = root.join("home").join(".CLAUDE").join("PROJECTS").join("C--proj").join("memory");
        let found = loc.store_of_memory_dir(&shouted);
        if cfg!(windows) {
            assert_eq!(found.map(|s| s.key), Some("C--proj".to_string()));
        } else {
            assert_eq!(found, None);
        }
    }

    #[test]
    fn settings_file_per_scope() {
        let root = PathBuf::from("/sandbox");
        let loc = Locations::at(&root);
        let proj = Path::new("/w");
        assert_eq!(loc.settings_path(Scope::Managed, Some(proj)), Some(root.join("managed").join("managed-settings.json")));
        assert_eq!(loc.settings_path(Scope::User, None), Some(root.join("home").join(".claude").join("settings.json")));
        assert_eq!(loc.settings_path(Scope::Project, Some(proj)), Some(proj.join(".claude").join("settings.json")));
        assert_eq!(loc.settings_path(Scope::Local, Some(proj)), Some(proj.join(".claude").join("settings.local.json")));
        assert_eq!(loc.settings_path(Scope::Project, None), None);
        assert_eq!(loc.settings_path(Scope::Local, None), None);
    }

    #[test]
    fn lists_project_memory_folders_by_memo_count() {
        let root = tmp("list");
        let loc = Locations::at(&root);
        let projects = loc.projects_dir();
        let a = projects.join("A").join("memory");
        let b = projects.join("B").join("memory");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::create_dir_all(projects.join("C")).unwrap();
        fs::write(a.join("MEMORY.md"), "").unwrap();
        fs::write(a.join("one.md"), "").unwrap();
        fs::write(a.join("two.md"), "").unwrap();
        fs::write(b.join("note.txt"), "").unwrap();

        let got: Vec<(String, PathBuf, usize)> =
            loc.project_memory_dirs().into_iter().map(|d| (d.key, d.memory_dir, d.file_count)).collect();
        assert_eq!(got, vec![("A".to_string(), a, 2), ("B".to_string(), b, 0)]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn lowercase_memory_md_is_not_counted_as_a_memo_where_names_ignore_case() {
        let root = tmp("list-lower");
        let loc = Locations::at(&root);
        let a = loc.projects_dir().join("A").join("memory");
        fs::create_dir_all(&a).unwrap();
        fs::write(a.join("memory.md"), "- [one](one.md)\n").unwrap();
        fs::write(a.join("one.md"), "").unwrap();
        let count = loc.project_memory_dirs()[0].file_count;
        let want = if cfg!(any(windows, target_os = "macos")) { 1 } else { 2 };
        assert_eq!(count, want, "Windows·macOS에서 memory.md는 색인이라 메모 수에 들지 않는다");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn expands_tilde_imports_under_home() {
        let loc = Locations::at(Path::new("/sandbox"));
        let home = PathBuf::from("/sandbox").join("home");
        assert_eq!(loc.expand_home("~/notes/a.md"), Some(home.join("notes/a.md")));
        assert_eq!(loc.expand_home(r"~\notes"), Some(home.join("notes")));
        assert_eq!(loc.expand_home("notes/a.md"), None);
        assert_eq!(loc.expand_home("/abs/a.md"), None);
    }
}
