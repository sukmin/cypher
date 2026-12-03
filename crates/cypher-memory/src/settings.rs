//! 자동 메모리 켜고 끄기: `autoMemoryEnabled` 설정과 `CLAUDE_CODE_DISABLE_AUTO_MEMORY` 환경 변수.

use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::fsutil;
use crate::locations::Locations;

pub const AUTO_MEMORY_KEY: &str = "autoMemoryEnabled";
pub const AUTO_MEMORY_ENV: &str = "CLAUDE_CODE_DISABLE_AUTO_MEMORY";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// 조직 관리 정책 — 앱에서 쓰지 않음
    Managed,
    /// `<프로젝트>/.claude/settings.local.json` — 나만
    Local,
    /// `<프로젝트>/.claude/settings.json` — 팀 공유
    Project,
    /// `~/.claude/settings.json` — 모든 프로젝트
    User,
}

impl Scope {
    /// 우선순위 높은 것부터.
    pub const PRECEDENCE: [Scope; 4] = [Scope::Managed, Scope::Local, Scope::Project, Scope::User];
    pub const WRITABLE: [Scope; 3] = [Scope::User, Scope::Project, Scope::Local];

    pub fn label(self) -> &'static str {
        match self {
            Scope::Managed => "관리 정책",
            Scope::Local => "로컬 (나만)",
            Scope::Project => "프로젝트 (팀 공유)",
            Scope::User => "사용자 (모든 프로젝트)",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Layer {
    pub scope: Scope,
    pub path: Option<PathBuf>,
    pub exists: bool,
    pub value: Option<bool>,
    pub error: Option<String>,
    /// 이 설정 파일의 `env` 블록에 있는 `CLAUDE_CODE_DISABLE_AUTO_MEMORY` 값
    pub env_value: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvOverride {
    None,
    ForceOff,
    ForceOn,
}

#[derive(Debug, Clone)]
pub struct AutoMemoryStatus {
    pub env: EnvOverride,
    pub env_raw: Option<String>,
    /// 환경 변수를 정한 설정 파일. `None`이면 앱을 실행한 셸의 환경 변수
    pub env_from: Option<Scope>,
    pub layers: Vec<Layer>,
    pub effective: bool,
    /// 사람이 읽는 결정 근거
    pub source: String,
}

pub fn env_override(raw: Option<&str>) -> EnvOverride {
    match raw.map(|s| s.trim().to_ascii_lowercase()) {
        Some(v) if matches!(v.as_str(), "1" | "true" | "yes" | "on") => EnvOverride::ForceOff,
        Some(v) if matches!(v.as_str(), "0" | "false" | "no" | "off") => EnvOverride::ForceOn,
        _ => EnvOverride::None,
    }
}

/// 자동 메모리가 켜져 있는가와 그 근거. 설정 파일 경로와 셸의 환경 변수 값은 `loc`에서 얻는다.
pub fn auto_memory_status(loc: &Locations, project_dir: Option<&Path>) -> AutoMemoryStatus {
    let layers: Vec<Layer> = Scope::PRECEDENCE
        .iter()
        .map(|&scope| {
            let path = loc.settings_path(scope, project_dir);
            let (exists, value, error, env_value) = match &path {
                Some(p) if p.is_file() => match read_object(p) {
                    Ok(m) => (true, m.get(AUTO_MEMORY_KEY).and_then(Value::as_bool), None, env_entry(&m, AUTO_MEMORY_ENV)),
                    Err(e) => (true, None, Some(e.to_string()), None),
                },
                _ => (false, None, None, None),
            };
            Layer { scope, path, exists, value, error, env_value }
        })
        .collect();
    // Claude Code는 설정 파일의 `env`를 세션 환경 변수로 넣는다 (우선순위 높은 설정 파일이 이김).
    // 설정 파일에 없을 때만 앱을 실행한 셸의 값을 본다.
    let (env_raw, env_from) = match layers.iter().find_map(|l| l.env_value.clone().map(|v| (v, l.scope))) {
        Some((v, scope)) => (Some(v), Some(scope)),
        None => (loc.auto_memory_env().map(str::to_string), None),
    };
    let env = env_override(env_raw.as_deref());
    let (effective, mut source) = decide(env, &layers);
    if env != EnvOverride::None
        && let Some(scope) = env_from
    {
        source = format!("{} 설정의 env {AUTO_MEMORY_ENV}", scope.label());
    }
    AutoMemoryStatus { env, env_raw, env_from, layers, effective, source }
}

/// 설정의 `env` 블록에서 한 변수. 문자열·숫자·불 값 모두 문자열로.
fn env_entry(m: &Map<String, Value>, key: &str) -> Option<String> {
    match m.get("env")?.get(key)? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn decide(env: EnvOverride, layers: &[Layer]) -> (bool, String) {
    match env {
        EnvOverride::ForceOff => return (false, format!("환경 변수 {AUTO_MEMORY_ENV}")),
        EnvOverride::ForceOn => return (true, format!("환경 변수 {AUTO_MEMORY_ENV}=0")),
        EnvOverride::None => {}
    }
    for l in layers {
        if let Some(v) = l.value {
            return (v, format!("{} 설정", l.scope.label()));
        }
    }
    (true, "기본값".into())
}

fn read_object(path: &Path) -> io::Result<Map<String, Value>> {
    let (text, _) = fsutil::read_text(path)?;
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(m)) => Ok(m),
        Ok(_) => Err(io::Error::new(io::ErrorKind::InvalidData, "최상위가 JSON 객체가 아닙니다")),
        Err(e) => Err(io::Error::new(io::ErrorKind::InvalidData, format!("JSON 오류: {e}"))),
    }
}

pub fn read_bool(path: &Path, key: &str) -> io::Result<Option<bool>> {
    let m = read_object(path)?;
    Ok(m.get(key).and_then(Value::as_bool))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::locations::Locations;
    use std::fs;

    #[test]
    fn env_block_in_settings() {
        let (d, loc, proj) = sandbox("envblock");
        let local = proj.join(".claude/settings.local.json");
        fs::write(&local, r#"{"env":{"CLAUDE_CODE_DISABLE_AUTO_MEMORY":1},"autoMemoryEnabled":true}"#).unwrap();
        let s = auto_memory_status(&loc, Some(&proj));
        assert!(!s.effective, "env가 autoMemoryEnabled보다 우선");
        assert_eq!(s.env_from, Some(Scope::Local));
        assert!(s.source.contains("env"));
        let _ = fs::remove_dir_all(&d);
    }

    /// `<임시>/proj` 프로젝트와 `<임시>/root` 아래의 위치. 셸 환경 변수는 비어 있다.
    fn sandbox(name: &str) -> (PathBuf, Locations, PathBuf) {
        let t = std::env::temp_dir().join(format!("lorellin-setprec-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        let proj = t.join("proj");
        fs::create_dir_all(proj.join(".claude")).unwrap();
        (t.clone(), Locations::at(&t.join("root")), proj)
    }

    fn put(loc: &Locations, scope: Scope, proj: &Path, json: &str) {
        let p = loc.settings_path(scope, Some(proj)).unwrap();
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, json).unwrap();
    }

    #[test]
    fn shell_env_comes_from_locations() {
        let (t, loc, proj) = sandbox("shell");
        put(&loc, Scope::User, &proj, r#"{"autoMemoryEnabled":true}"#);

        // 셸 값이 없으면 설정을 따른다
        let s = auto_memory_status(&loc, Some(&proj));
        assert!(s.effective);
        assert_eq!(s.env_raw, None);
        assert_eq!(s.source, "사용자 (모든 프로젝트) 설정");

        // 셸에서 끄면 설정보다 우선
        let off = loc.clone().with_auto_memory_env(Some("1".into()));
        let s = auto_memory_status(&off, Some(&proj));
        assert!(!s.effective);
        assert_eq!(s.env, EnvOverride::ForceOff);
        assert_eq!(s.env_from, None);
        assert_eq!(s.source, format!("환경 변수 {AUTO_MEMORY_ENV}"));

        // 셸에서 0이면 설정이 꺼도 켜진다
        put(&loc, Scope::User, &proj, r#"{"autoMemoryEnabled":false}"#);
        let on = loc.clone().with_auto_memory_env(Some("0".into()));
        assert!(auto_memory_status(&on, Some(&proj)).effective);
        assert!(!auto_memory_status(&loc, Some(&proj)).effective);
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn settings_file_env_beats_shell_env() {
        let (t, loc, proj) = sandbox("fileenv");
        let shell_off = loc.with_auto_memory_env(Some("1".into()));
        put(&shell_off, Scope::Project, &proj, r#"{"env":{"CLAUDE_CODE_DISABLE_AUTO_MEMORY":"0"}}"#);
        let s = auto_memory_status(&shell_off, Some(&proj));
        assert!(s.effective);
        assert_eq!(s.env_raw.as_deref(), Some("0"));
        assert_eq!(s.env_from, Some(Scope::Project));
        assert_eq!(s.source, format!("프로젝트 (팀 공유) 설정의 env {AUTO_MEMORY_ENV}"));

        // 우선순위 높은 설정 파일의 env가 이긴다
        put(&shell_off, Scope::Local, &proj, r#"{"env":{"CLAUDE_CODE_DISABLE_AUTO_MEMORY":"true"}}"#);
        let s = auto_memory_status(&shell_off, Some(&proj));
        assert!(!s.effective);
        assert_eq!(s.env_from, Some(Scope::Local));
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn managed_settings_win_over_every_other_file() {
        let (t, loc, proj) = sandbox("managed");
        put(&loc, Scope::Local, &proj, r#"{"autoMemoryEnabled":true}"#);
        put(&loc, Scope::Managed, &proj, r#"{"autoMemoryEnabled":false}"#);
        let s = auto_memory_status(&loc, Some(&proj));
        assert!(!s.effective);
        assert_eq!(s.source, "관리 정책 설정");
        let managed = s.layers.iter().find(|l| l.scope == Scope::Managed).unwrap();
        assert!(managed.exists);
        assert!(managed.path.as_ref().unwrap().starts_with(t.join("root")));

        // 관리 설정의 env도 다른 설정 파일의 env보다 우선
        put(&loc, Scope::Managed, &proj, r#"{"env":{"CLAUDE_CODE_DISABLE_AUTO_MEMORY":"0"}}"#);
        put(&loc, Scope::Local, &proj, r#"{"env":{"CLAUDE_CODE_DISABLE_AUTO_MEMORY":"1"}}"#);
        let s = auto_memory_status(&loc, Some(&proj));
        assert!(s.effective);
        assert_eq!(s.env_from, Some(Scope::Managed));
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn local_beats_project_beats_user_and_default_is_on() {
        let (t, loc, proj) = sandbox("layers");
        let status = || auto_memory_status(&loc, Some(&proj));
        let s = status();
        assert!(s.effective);
        assert_eq!(s.source, "기본값");
        assert!(s.layers.iter().all(|l| !l.exists));

        put(&loc, Scope::User, &proj, r#"{"autoMemoryEnabled":false}"#);
        assert_eq!((status().effective, status().source), (false, "사용자 (모든 프로젝트) 설정".to_string()));
        put(&loc, Scope::Project, &proj, r#"{"autoMemoryEnabled":true}"#);
        assert_eq!((status().effective, status().source), (true, "프로젝트 (팀 공유) 설정".to_string()));
        put(&loc, Scope::Local, &proj, r#"{"autoMemoryEnabled":false}"#);
        assert_eq!((status().effective, status().source), (false, "로컬 (나만) 설정".to_string()));

        // 프로젝트 폴더가 없으면 프로젝트·로컬 설정은 보지 않는다
        let s = auto_memory_status(&loc, None);
        assert_eq!((s.effective, s.source.as_str()), (false, "사용자 (모든 프로젝트) 설정"));
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn env_values() {
        assert_eq!(env_override(Some("1")), EnvOverride::ForceOff);
        assert_eq!(env_override(Some("0")), EnvOverride::ForceOn);
        assert_eq!(env_override(Some("")), EnvOverride::None);
        assert_eq!(env_override(None), EnvOverride::None);
    }

    #[test]
    fn precedence() {
        let mk = |scope, value| Layer { scope, path: None, exists: true, value, error: None, env_value: None };
        let layers = vec![mk(Scope::Managed, None), mk(Scope::Local, Some(false)), mk(Scope::Project, None), mk(Scope::User, Some(true))];
        assert!(!decide(EnvOverride::None, &layers).0);
        assert!(decide(EnvOverride::ForceOn, &layers).0);
        assert_eq!(decide(EnvOverride::None, &[]), (true, "기본값".into()));
    }
}
