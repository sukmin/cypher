//! 메모 보관: 지우지 않고 Claude가 보지 못하는 곳으로 치운다 (OpenMemory의 archive 상태).
//!
//! 메모 폴더 안에 두면 Claude가 폴더를 훑다 읽을 수 있으므로, 앱 설정 폴더의
//! `lorellin/archive/<프로젝트 키>/`로 옮기고 원래 MEMORY.md 색인 줄을 옆 파일(`.index`)에 남겨 둔다.
//!
//! 이 module은 보관함 위치·보관 폴더 이름 규칙·보관 목록 읽기만 맡는다.
//! 보관·되살리기·영구 삭제는 메모 폴더 module의 계획 → 적용([`crate::memfolder::plan_archive`] 등)이다.

use std::fs;
use std::path::{Path, PathBuf};

use crate::automem;
use crate::fsutil;
use crate::locations::Locations;
use crate::paths;

/// 메모 폴더의 보관 폴더 (`<보관 뿌리>/<이름>`). 보관 뿌리(메모리 관리 데이터 폴더)를 모르면 없음.
/// 기본 위치(`~/.claude/projects/<키>/memory`)면 그 프로젝트 키를 그대로 쓰고,
/// 직접 고른 폴더면 전체 경로로 이름을 만든다 (상위 폴더 이름만 쓰면 다른 프로젝트와 겹칠 수 있다).
pub fn store_dir(loc: &Locations, memory_dir: &Path) -> Option<PathBuf> {
    let root = loc.archive_root()?;
    Some(match loc.store_of_memory_dir(memory_dir) {
        Some(store) => root.join(store.key),
        None => root.join(custom_key(&paths::absolutize(memory_dir))),
    })
}

/// 직접 고른 메모 폴더의 보관 폴더 이름: 읽을 수 있는 끝부분 + 전체 경로의 해시 (앱 버전이 바뀌어도 같은 값).
fn custom_key(memory_dir: &Path) -> String {
    let full = paths::clean(memory_dir).to_string_lossy().replace('\\', "/");
    let full = if cfg!(windows) { full.to_lowercase() } else { full };
    // FNV-1a 64비트
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in full.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    let tail: String = memory_dir
        .parent()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).take(40).collect())
        .unwrap_or_default();
    format!("custom-{tail}-{h:016x}")
}

#[derive(Debug, Clone)]
pub struct Archived {
    pub path: PathBuf,
    pub file_name: String,
    /// 보관할 때 MEMORY.md에 있던 색인 줄
    pub index_line: Option<String>,
    pub topic: automem::Topic,
}

/// 보관한 메모 옆에 원래 색인 줄을 남기는 파일 (`<이름>.md.index`).
pub(crate) fn sidecar(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".index");
    PathBuf::from(s)
}

pub fn list(archive_store: &Path) -> Vec<Archived> {
    let mut out: Vec<Archived> = match fs::read_dir(archive_store) {
        Ok(rd) => rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("md")))
            .map(|p| {
                let index_line = fsutil::read_text(&sidecar(&p)).ok().map(|(t, _)| t.trim_end().to_string()).filter(|s| !s.is_empty());
                Archived {
                    file_name: p.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                    topic: automem::Topic::load(&p),
                    index_line,
                    path: p,
                }
            })
            .collect(),
        Err(_) => Vec::new(),
    };
    out.sort_by(|a, b| a.file_name.cmp(&b.file_name));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_memory_folders_get_separate_archives() {
        let loc = Locations::at(&std::env::temp_dir().join(format!("lorellin-arch-names-{}", std::process::id())));
        let root = loc.archive_root().unwrap();
        let dir = |m: &Path| store_dir(&loc, m).unwrap();
        let a = dir(Path::new("/d/a/notes/memory"));
        let b = dir(Path::new("/d/b/notes/memory"));
        assert_ne!(a, b);
        assert_eq!(a, dir(Path::new("/d/a/notes/memory")), "같은 폴더는 늘 같은 보관함");
        assert!(a.file_name().unwrap().to_string_lossy().starts_with("custom-notes-"));
        // 직접 고른 폴더의 이름은 개편 전 앱이 만든 이름과 바이트까지 같다
        let (fixed, name) = if cfg!(windows) {
            (r"C:\d\a\notes\memory", "custom-notes-554e731e1ef31941")
        } else {
            ("/d/a/notes/memory", "custom-notes-024854daf2d7e0be")
        };
        assert_eq!(dir(Path::new(fixed)), root.join(name));
        // 기본 위치는 예전과 같은 이름 (이미 보관한 메모가 그대로 보이게)
        let default = loc.projects_dir().join("C--proj").join("memory");
        assert_eq!(dir(&default), root.join("C--proj"));
        let store = loc.project_store(Path::new("/w/proj"));
        assert_eq!(dir(&store.memory_dir()), root.join(&store.key));
    }

    #[test]
    fn no_archive_folder_without_lorellin_data_folder() {
        let loc = Locations::from_raw(PathBuf::from("/h"), None, None, None);
        assert_eq!(store_dir(&loc, Path::new("/d/a/notes/memory")), None);
    }
}
