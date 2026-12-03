//! 경로 다루기 순수 함수: Claude Code의 프로젝트 키, `\\?\` 정리, 절대 경로화, git 루트 찾기, 사람이 읽는 경로 표시.
//! 저장 위치(홈, `~/.claude`, 관리 정책, 메모리 관리 데이터)는 여기서 알지 않는다 — `Locations`를 거친다.
//! 단 하나의 의도된 예외는 `display`: 화면에 `~`로 줄여 보여주려고 운영체제의 홈을 직접 읽는다
//! (표시 전용이라 저장 위치 개편 범위 밖이다).

use std::fs;
use std::path::{Path, PathBuf};

/// Windows의 `\\?\` 접두사를 떼어 사람이 읽는 경로로 만든다.
pub fn clean(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

/// 절대 경로로 만들고 링크와 짧은 이름을 푼다.
///
/// 아직 없는 경로는 있는 가장 깊은 상위 폴더까지만 풀고 나머지 이름을 그대로 붙인다.
/// 그래야 있는 경로와 없는 경로가 같은 모양이 되어 서로 비교할 수 있다
/// (macOS `/var` → `/private/var`, Windows `RUNNER~1` → `runneradmin`, 링크로 둔 `~/.claude`).
pub fn absolutize(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() { path.to_path_buf() } else { std::env::current_dir().unwrap_or_default().join(path) };
    let mut base = abs.as_path();
    let mut rest = Vec::new();
    loop {
        if let Ok(mut p) = fs::canonicalize(base) {
            p.extend(rest.iter().rev());
            return clean(&p);
        }
        // `..`로 끝나면 이름을 떼어 올라갈 수 없으므로 풀지 않은 경로를 쓴다
        match (base.parent(), base.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name);
                base = parent;
            }
            _ => return clean(&abs),
        }
    }
}

/// `start`가 속한 git 저장소의 **주 작업 트리** 루트.
///
/// 워크트리(`.git`이 파일)라면 `commondir`을 따라가 원래 저장소 루트를 돌려준다.
/// 자동 메모리는 같은 저장소의 워크트리끼리 공유되므로 이 루트로 키를 만든다.
pub fn git_main_root(start: &Path) -> Option<PathBuf> {
    let mut dir = Some(start);
    while let Some(d) = dir {
        let dot_git = d.join(".git");
        if dot_git.is_dir() {
            return Some(d.to_path_buf());
        }
        if dot_git.is_file() {
            return Some(resolve_worktree(&dot_git).unwrap_or_else(|| d.to_path_buf()));
        }
        dir = d.parent();
    }
    None
}

/// `start`가 속한 작업 트리의 맨 위 폴더 (`.git` 폴더나 파일이 있는 가장 가까운 상위 폴더).
/// 워크트리라면 워크트리 자신의 폴더다. `.gitignore`는 이 기준으로 읽는다.
pub fn git_top(start: &Path) -> Option<PathBuf> {
    start.ancestors().find(|d| d.join(".git").exists()).map(Path::to_path_buf)
}

/// 작업 트리의 공용 git 폴더 (`info/exclude`가 있는 곳). 워크트리는 `commondir`을 따라간다.
pub fn git_common_dir(top: &Path) -> Option<PathBuf> {
    let dot_git = top.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    let content = fs::read_to_string(&dot_git).ok()?;
    let gitdir = absolutize(&top.join(content.lines().find_map(|l| l.strip_prefix("gitdir:"))?.trim()));
    match fs::read_to_string(gitdir.join("commondir")) {
        Ok(c) => Some(absolutize(&gitdir.join(c.trim()))),
        Err(_) => Some(gitdir),
    }
}

fn resolve_worktree(dot_git_file: &Path) -> Option<PathBuf> {
    let content = fs::read_to_string(dot_git_file).ok()?;
    let gitdir = content.lines().find_map(|l| l.strip_prefix("gitdir:"))?.trim();
    let base = dot_git_file.parent()?;
    let gitdir = absolutize(&base.join(gitdir));
    let common = match fs::read_to_string(gitdir.join("commondir")) {
        Ok(c) => absolutize(&gitdir.join(c.trim())),
        Err(_) => return None, // 서브모듈 등: 워크트리가 아니다
    };
    // 일반 저장소의 common dir은 `<root>/.git`
    if common.file_name().is_some_and(|n| n == ".git") {
        common.parent().map(Path::to_path_buf)
    } else {
        None
    }
}

/// Claude Code가 프로젝트 폴더 이름으로 쓰는 키: 영숫자가 아닌 문자를 모두 `-`로 바꾼다.
/// 예: `C:\Users\me\dev\app` → `C--Users-me-dev-app`, `/home/me/app` → `-home-me-app`.
///
/// Claude Code(JavaScript)와 똑같이 맞춘다:
/// - 바꾸기는 UTF-16 단위로 한다 (이모지처럼 BMP 밖의 글자는 `--` 두 개가 된다).
/// - 키가 200자를 넘으면 앞 200자 + `-` + 원래 경로의 해시(36진수)로 줄인다.
pub fn project_key(path: &Path) -> String {
    key_of(&clean(path).to_string_lossy())
}

fn key_of(s: &str) -> String {
    const MAX: usize = 200;
    let units: Vec<u16> = s.encode_utf16().collect();
    let key: String = units
        .iter()
        .map(|&u| match u8::try_from(u) {
            Ok(b) if b.is_ascii_alphanumeric() => char::from(b),
            _ => '-',
        })
        .collect();
    if key.len() <= MAX {
        return key;
    }
    format!("{}-{}", &key[..MAX], base36(u64::from(js_string_hash(&units).unsigned_abs())))
}

/// JavaScript의 `h = (h << 5) - h + charCodeAt(i) | 0` (32비트에서 넘치면 감긴다).
fn js_string_hash(units: &[u16]) -> i32 {
    units.iter().fold(0i32, |h, &u| h.wrapping_shl(5).wrapping_sub(h).wrapping_add(i32::from(u)))
}

fn base36(mut n: u64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    loop {
        out.push(DIGITS[(n % 36) as usize]);
        n /= 36;
        if n == 0 {
            break;
        }
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// `~/...` 형태로 줄여 보여준다. 표시용이라 운영체제의 홈을 직접 읽는다.
pub fn display(path: &Path) -> String {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    let p = clean(path);
    match p.strip_prefix(&home) {
        Ok(rest) if !home.as_os_str().is_empty() => {
            let sep = std::path::MAIN_SEPARATOR;
            if rest.as_os_str().is_empty() {
                "~".into()
            } else {
                format!("~{sep}{}", rest.display())
            }
        }
        _ => p.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_and_emoji_keys_match_claude_code() {
        // 기대값은 Claude Code의 JavaScript 구현을 Python으로 따로 옮겨 계산했다
        let long = format!("/home/me/{}proj", "deep-folder/".repeat(20));
        let k = key_of(&long);
        assert_eq!(k.len(), 200 + 1 + 6);
        assert!(k.ends_with("eep-folder-y1o231"), "{k}");
        assert_eq!(key_of("/tmp/😀/a"), "-tmp----a");
        assert_eq!(key_of("/tmp/한글/a"), "-tmp----a");
    }

    #[test]
    fn project_key_matches_claude_code_scheme() {
        assert_eq!(
            project_key(Path::new(r"C:\Users\me\Documents\dev\app")),
            "C--Users-me-Documents-dev-app"
        );
        assert_eq!(project_key(Path::new("/home/me/my_app.v2")), "-home-me-my-app-v2");
        assert_eq!(project_key(Path::new(r"\\?\C:\a b")), "C--a-b");
    }

    #[test]
    fn finds_worktree_main_root() {
        let tmp = std::env::temp_dir().join(format!("lorellin-wt-{}", std::process::id()));
        let main = tmp.join("main");
        let wt = tmp.join("wt");
        let wt_gitdir = main.join(".git").join("worktrees").join("wt");
        fs::create_dir_all(&wt_gitdir).unwrap();
        fs::create_dir_all(wt.join("sub")).unwrap();
        fs::write(wt_gitdir.join("commondir"), "../..\n").unwrap();
        fs::write(wt.join(".git"), format!("gitdir: {}\n", wt_gitdir.display())).unwrap();

        let root = git_main_root(&wt.join("sub")).unwrap();
        assert_eq!(absolutize(&root), absolutize(&main));
        assert_eq!(absolutize(&git_main_root(&main).unwrap()), absolutize(&main));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn missing_path_resolves_like_its_existing_parent() {
        let tmp = std::env::temp_dir().join(format!("lorellin-abs-{}", std::process::id()));
        fs::create_dir_all(&tmp).unwrap();
        let missing = tmp.join("not-yet").join("memory");
        assert_eq!(absolutize(&missing), absolutize(&tmp).join("not-yet").join("memory"));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn missing_path_under_a_link_resolves_through_the_link() {
        let tmp = std::env::temp_dir().join(format!("lorellin-abslink-{}", std::process::id()));
        let real = tmp.join("real");
        fs::create_dir_all(&real).unwrap();
        std::os::unix::fs::symlink(&real, tmp.join("link")).unwrap();
        assert_eq!(absolutize(&tmp.join("link").join("not-yet")), absolutize(&real).join("not-yet"));
        let _ = fs::remove_dir_all(&tmp);
    }
}
