use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::io;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use crate::paths;

/// 파일을 UTF-8로 읽는다. 잘못된 바이트가 있으면 대체 문자로 바꾸고 `lossy = true`를 돌려준다.
pub fn read_text(path: &Path) -> io::Result<(String, bool)> {
    let bytes = fs::read(path)?;
    match String::from_utf8(bytes) {
        Ok(s) => Ok((s, false)),
        Err(e) => Ok((String::from_utf8_lossy(e.as_bytes()).into_owned(), true)),
    }
}

/// 분석 한 번 동안 읽은 파일 본문. 같은 파일을 다시 물으면 디스크 대신 처음 읽은 본문을 돌려준다
/// (읽지 못한 것도 기억한다). 그래서 한 번의 분석 안에서는 모든 계산이 같은 본문을 본다.
/// 분석이 끝나면 버린다 — 검색·편집기처럼 필요할 때 여는 기능은 그때 디스크를 읽는다.
#[derive(Default)]
pub(crate) struct Texts {
    read: RefCell<HashMap<PathBuf, Option<Text>>>,
}

/// `read_text`로 읽은 본문. UTF-8이 아닌 바이트는 대체 문자로 바뀌어 있고 `lossy`가 참이다.
#[derive(Clone)]
pub(crate) struct Text {
    body: Rc<str>,
    pub lossy: bool,
}

impl Deref for Text {
    type Target = str;
    fn deref(&self) -> &str {
        &self.body
    }
}

impl Texts {
    /// 파일 본문. 이 분석에서 처음 묻는 파일이면 디스크에서 읽는다. 읽지 못하면 `None`.
    pub(crate) fn get(&self, path: &Path) -> Option<Text> {
        self.read
            .borrow_mut()
            .entry(paths::clean(path))
            .or_insert_with_key(|p| read_text(p).ok().map(|(t, lossy)| Text { body: t.into(), lossy }))
            .clone()
    }
}

/// 고쳐 쓰려고 읽는다. 파일이 없으면 빈 문자열.
/// UTF-8이 아니면 오류: 읽으면서 깨진 글자를 �로 바꿨으므로, 그대로 다시 쓰면 파일의 다른 글자까지 모두 깨진다.
pub fn read_text_for_edit(path: &Path) -> io::Result<String> {
    match read_text(path) {
        Ok((t, false)) => Ok(t),
        Ok((_, true)) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{}은(는) UTF-8이 아니라 자동으로 고치지 않습니다. 편집기에서 UTF-8로 저장한 뒤 다시 하세요", path.display()),
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e),
    }
}

/// 임시 파일에 쓴 뒤 이름을 바꿔 원자적으로 교체한다. 상위 폴더가 없으면 만든다.
pub fn write_text(path: &Path, text: &str) -> io::Result<()> {
    write_bytes(path, text.as_bytes())
}

/// 경로가 심볼릭 링크면 링크가 가리키는 실제 파일 (예: `CLAUDE.md -> AGENTS.md`).
/// 링크 자리에 새 파일을 놓으면 링크가 끊기고 대상은 그대로 남기 때문이다.
pub fn resolve_link(path: &Path) -> PathBuf {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => fs::canonicalize(path).unwrap_or_else(|_| {
            // 대상이 아직 없는 링크: 링크에 적힌 경로를 링크가 있는 폴더 기준으로
            fs::read_link(path).map(|t| path.parent().map(|p| p.join(&t)).unwrap_or(t)).unwrap_or_else(|_| path.to_path_buf())
        }),
        _ => path.to_path_buf(),
    }
}

/// [`write_text`]와 같지만 바이트 그대로.
pub fn write_bytes(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let path = &resolve_link(path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = tmp_path(path);
    fs::write(&tmp, bytes)?;
    // 실행 비트 등 원래 권한 유지 (Windows의 읽기 전용 속성은 이름 바꾸기를 막으므로 옮기지 않는다)
    #[cfg(unix)]
    if let Ok(m) = fs::metadata(path) {
        let _ = fs::set_permissions(&tmp, m.permissions());
    }
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(e)
        }
    }
}

fn tmp_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into());
    path.with_file_name(format!(".{name}.cypher.tmp"))
}

pub fn mtime(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// 파일의 수정 시각을 `t`로 바꾼다 (심볼릭 링크는 대상 파일). "오래된 메모" 점검과 편집기의
/// "다른 프로그램이 바꿈" 확인이 이 값을 쓰므로, 옮기거나 되돌린 파일은 원래 시각을 지닌다.
pub fn set_mtime(path: &Path, t: SystemTime) -> io::Result<()> {
    fs::OpenOptions::new().write(true).open(path)?.set_modified(t)
}

/// `map_err`에 넘길 함수: 오류 앞에 어느 파일인지(화면에 보이는 경로) 붙인다. 오류 종류는 그대로다.
/// 예: `w.remove(p).map_err(fsutil::at(p))?`
pub fn at(path: &Path) -> impl FnOnce(io::Error) -> io::Error + '_ {
    move |e| io::Error::new(e.kind(), format!("{}: {e}", paths::display(path)))
}

/// 줄 수 (마지막 줄 끝의 개행 유무와 무관하게 사람이 세는 방식).
pub fn line_count(text: &str) -> usize {
    if text.is_empty() {
        0
    } else {
        text.lines().count()
    }
}

/// `text` 끝에 `add`를 한 줄로 덧붙인 텍스트와, 덧붙인 내용의 마지막 줄 번호. 디스크는 건드리지 않는다.
pub fn appended(text: &str, add: &str) -> (String, usize) {
    let mut out = text.to_string();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(add);
    out.push('\n');
    let last = line_count(&out);
    (out, last)
}

/// 토큰 수 대략 추정. 영문은 ~4바이트/토큰, 한글 등 비ASCII는 문자당 ~1토큰에 가깝게 잡는다.
pub fn estimate_tokens(text: &str) -> usize {
    let mut ascii = 0usize;
    let mut other = 0usize;
    for c in text.chars() {
        if c.is_ascii() {
            ascii += 1;
        } else {
            other += 1;
        }
    }
    ascii.div_ceil(4) + other
}

/// 파일을 바이트 그대로 옮긴다. 먼저 이름 바꾸기를 시도하고(같은 드라이브면 한 번에 끝난다),
/// 안 되면 복사한 뒤 원본을 지운다. 원본을 지우지 못하면(다른 프로그램이 열고 있는 등) 복사본을 지우고 오류를 돌려준다.
/// 성공하거나, 실패하면 아무것도 바뀌지 않은 상태로 끝난다.
pub fn move_file(src: &Path, dest: &Path) -> io::Result<()> {
    if dest.exists() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("이미 있습니다: {}", dest.display())));
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    if fs::rename(src, dest).is_ok() {
        return Ok(());
    }
    let bytes = fs::read(src)?;
    let modified = fs::metadata(src).and_then(|m| m.modified()).ok();
    write_bytes(dest, &bytes)?;
    // 복사하면 수정 시각이 지금으로 바뀐다. "오래된 메모" 점검이 쓰는 값이므로 원래 시각을 옮겨 둔다.
    if let Some(t) = modified {
        let _ = set_mtime(dest, t);
    }
    if let Err(e) = fs::remove_file(src) {
        let _ = fs::remove_file(dest);
        return Err(e);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appended_reports_the_last_line_of_what_was_added() {
        assert_eq!(appended("a\nb", "- c"), ("a\nb\n- c\n".to_string(), 3));
        assert_eq!(appended("", "- c"), ("- c\n".to_string(), 1));
        assert_eq!(appended("a\n", "\n본문\n둘째 줄"), ("a\n\n본문\n둘째 줄\n".to_string(), 4));
    }

    #[test]
    fn writing_through_a_symlink_keeps_the_link() {
        let dir = std::env::temp_dir().join(format!("lorellin-link-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (target, link) = (dir.join("AGENTS.md"), dir.join("CLAUDE.md"));
        fs::write(&target, "old\n").unwrap();
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink("AGENTS.md", &link);
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file("AGENTS.md", &link);
        if made.is_err() {
            // Windows에서 개발자 모드가 아니면 링크를 만들 수 없다
            let _ = fs::remove_dir_all(&dir);
            return;
        }
        write_text(&link, "new\n").unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "링크가 그대로");
        assert_eq!(fs::read_to_string(&target).unwrap(), "new\n", "대상에 씀");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn move_keeps_exact_bytes_and_refuses_overwrite() {
        let d = std::env::temp_dir().join(format!("lorellin-mv-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let raw = b"caf\xe9 \xc7\xd1\xb1\xdb\n"; // UTF-8이 아닌 바이트 (Latin-1·CP949)
        fs::write(d.join("a.md"), raw).unwrap();
        move_file(&d.join("a.md"), &d.join("sub/b.md")).unwrap();
        assert_eq!(fs::read(d.join("sub/b.md")).unwrap(), raw);
        assert!(!d.join("a.md").exists());
        fs::write(d.join("c.md"), "x").unwrap();
        assert_eq!(move_file(&d.join("c.md"), &d.join("sub/b.md")).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert!(d.join("c.md").exists(), "실패하면 원본은 그대로");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn non_utf8_files_are_not_edited() {
        let d = std::env::temp_dir().join(format!("lorellin-lossy-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("cp949.md"), b"- \xc7\xd1\xb1\xdb\n").unwrap();
        assert_eq!(read_text_for_edit(&d.join("cp949.md")).unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert_eq!(read_text_for_edit(&d.join("none.md")).unwrap(), "");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn plain_write_is_atomic_and_creates_parents() {
        let dir = std::env::temp_dir().join(format!("lorellin-write-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let p = dir.join("a/b/x.md");
        write_text(&p, "x").unwrap();
        assert_eq!(read_text(&p).unwrap().0, "x");
        assert!(!tmp_path(&p).exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
