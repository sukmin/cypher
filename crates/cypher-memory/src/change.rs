//! 변경 transaction: 메모리 파일을 바꾸는 동작 하나를 "건드릴 경로 백업 → 적용 → 실패하면 모두 원래대로"로 실행한다.
//!
//! 변경은 동작 이름, 건드릴 경로, 적용 단계로 이루어진다. 적용 단계는 [`Writer`]로만 파일을 바꿀 수 있고,
//! 알리지 않은 경로를 바꾸려 하면 오류로 멈춘 뒤 변경 전체가 되돌아간다. 그래서 백업한 경로와 실제로 바뀐 파일이
//! 어긋나지 않는다. 결과는 전부 적용되었거나, 아무것도 바뀌지 않았거나 둘 중 하나다 — 되돌리기마저 실패한
//! 경우에만 돌아오지 않은 파일이 결과에 남는다. 원래대로 돌릴 때는 내용만이 아니라 옮긴 파일의 자리(수정 시각·
//! 심볼릭 링크 그대로), 다시 쓴 파일의 수정 시각, 이 변경이 만든 빈 폴더까지 돌린다.
//! 경로 비교는 OS 규칙을 따른다: Windows·macOS에서는 대소문자만 다른 경로도 같은 파일이다.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::backup::{BackupStore, Before, FileState, Group};
use crate::{fsutil, paths};

/// 적용 단계: 손잡이로 파일을 바꾸고 값을 돌려준다. 오류를 돌려주면 변경 전체가 원래대로 돌아간다.
type Apply<'a, T> = Box<dyn FnOnce(&mut Writer) -> io::Result<T> + 'a>;

/// 변경 하나: 동작 이름 + 건드릴 경로(중복 없음) + 적용 단계. 바꾸지는 않고 내용을 읽어 쓰는 파일도
/// 알릴 수 있다([`Change::reading`]): 백업하지 않지만, 화면이 편집 중인 파일인지 확인할 때 함께 본다.
pub struct Change<'a, T> {
    op: String,
    paths: Vec<PathBuf>,
    reads: Vec<PathBuf>,
    apply: Apply<'a, T>,
}

/// `paths`를 `into`에 더한다. 같은 파일([`same`])은 한 번만.
fn add_unique(into: &mut Vec<PathBuf>, paths: impl IntoIterator<Item = PathBuf>) {
    for p in paths {
        if !into.iter().any(|q| same(q, &p)) {
            into.push(p);
        }
    }
}

impl<'a, T> Change<'a, T> {
    /// `paths`의 중복은 하나로 합친다. 적용 단계는 이 경로들만 바꿀 수 있다.
    pub fn new(op: impl Into<String>, paths: impl IntoIterator<Item = PathBuf>, apply: impl FnOnce(&mut Writer) -> io::Result<T> + 'a) -> Self {
        let mut unique = Vec::new();
        add_unique(&mut unique, paths);
        Change { op: op.into(), paths: unique, reads: Vec::new(), apply: Box::new(apply) }
    }

    /// 적용 단계가 내용을 읽어 쓰는 파일을 알린다 (예: 승격할 메모). 바꿀 경로가 아니므로 백업하지 않고
    /// 손잡이로 바꿀 수도 없다. 편집기에 저장하지 않은 본문이 있으면 화면이 동작을 멈추는 데 쓴다.
    pub fn reading(mut self, paths: impl IntoIterator<Item = PathBuf>) -> Self {
        add_unique(&mut self.reads, paths);
        self
    }

    pub fn op(&self) -> &str {
        &self.op
    }

    pub fn paths(&self) -> &[PathBuf] {
        &self.paths
    }

    /// 읽기만 하는 파일 ([`Change::reading`]).
    pub fn reads(&self) -> &[PathBuf] {
        &self.reads
    }
}

impl Change<'static, ()> {
    /// 파일 하나를 `text`로 쓰는 변경 (파일 만들기, 편집기 저장, CLAUDE.md 덧붙이기, 설정 쓰기).
    pub fn write_file(op: impl Into<String>, path: PathBuf, text: String) -> Self {
        let target = path.clone();
        Change::new(op, [path], move |w| w.write_text(&target, &text))
    }
}

/// 적용 단계가 파일을 바꾸는 손잡이. 알린 경로만 바꾼다. 읽기는 제한하지 않는다(그냥 파일을 읽으면 된다).
pub struct Writer {
    /// 알린 경로
    declared: Vec<PathBuf>,
    /// 바꾸기 시작한 경로 (알린 경로 중)
    touched: Vec<bool>,
    /// 알리지 않은 경로를 바꾸려 한 첫 시도
    violation: Option<String>,
    /// 옮기기 (원래 경로, 새 경로)의 알린 경로 번호, 옮긴 순서
    moves: Vec<(usize, usize)>,
}

impl Writer {
    /// 텍스트를 쓴다 (상위 폴더가 없으면 만들고, 심볼릭 링크는 대상 파일에 쓴다).
    pub fn write_text(&mut self, path: &Path, text: &str) -> io::Result<()> {
        self.write_bytes(path, text.as_bytes())
    }

    /// 바이트를 그대로 쓴다.
    pub fn write_bytes(&mut self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        self.touch(path)?;
        fsutil::write_bytes(path, bytes)
    }

    /// 파일을 지운다. 없으면 오류.
    pub fn remove(&mut self, path: &Path) -> io::Result<()> {
        self.touch(path)?;
        fs::remove_file(path)
    }

    /// 파일을 바이트 그대로 옮긴다 ([`fsutil::move_file`]). 원래 경로와 새 경로 모두 알린 경로여야 한다.
    /// 변경이 실패하면 옮긴 파일을 다시 옮겨 놓는다 (수정 시각·심볼릭 링크 그대로).
    pub fn move_file(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        let (i, j) = (self.index(from)?, self.index(to)?);
        self.touched[i] = true;
        self.touched[j] = true;
        fsutil::move_file(from, to)?;
        self.moves.push((i, j));
        Ok(())
    }

    fn touch(&mut self, path: &Path) -> io::Result<()> {
        let i = self.index(path)?;
        self.touched[i] = true;
        Ok(())
    }

    /// 알린 경로 중 몇 번째인가. 알리지 않은 경로면 오류이고, 적용 단계가 그 오류를 삼켜도 변경은 실패한다.
    fn index(&mut self, path: &Path) -> io::Result<usize> {
        match self.declared.iter().position(|d| same(d, path)) {
            Some(i) => Ok(i),
            None => {
                let msg = format!("{}은(는) 이 동작이 알린 경로가 아니라 바꾸지 않았습니다", path.display());
                self.violation.get_or_insert_with(|| msg.clone());
                Err(io::Error::other(msg))
            }
        }
    }
}

/// 두 경로가 이 OS에서 같은 파일인가. `\\?\` 접두사와 구분자 차이는 무시하고(구성 요소별 비교),
/// 파일 이름의 대소문자를 구분하지 않는 Windows·macOS에서는 대소문자만 다른 경로도 같은 파일이다
/// (메모 폴더의 [`crate::memfolder::same_name`]과 같은 규칙). 링크·`..`는 풀지 않는다.
fn same(a: &Path, b: &Path) -> bool {
    let key = |p: &Path| {
        let p = paths::clean(p);
        if cfg!(any(windows, target_os = "macos")) { PathBuf::from(p.to_string_lossy().to_lowercase()) } else { p }
    };
    key(a) == key(b)
}

/// 변경을 실행한 결과.
#[derive(Debug)]
pub enum Outcome<T> {
    /// 모두 적용했다.
    Done(Done<T>),
    /// 실패했고, 아무것도 바뀌지 않았다(바뀐 파일은 모두 원래대로 돌렸다). 기록에도 남지 않는다.
    /// 백업이 실패해 적용을 시작하지 않은 경우도 여기에 든다. `record_error`는 그 동작의 기록을 지우지 못한 이유:
    /// 그때는 기록 탭에 끝나지 않은 동작으로 남는다 (되돌려도 지금 상태 그대로다).
    RolledBack { error: io::Error, record_error: Option<io::Error> },
    /// 실패했고, 원래대로 돌리지 못한 파일이 있다. 기록이 있으면 그 동작은 기록에 남아 기록 탭에서 다시 되돌려 볼 수 있다.
    NotRestored { error: io::Error, files: Vec<(PathBuf, io::Error)>, group: Option<String> },
}

#[derive(Debug)]
pub struct Done<T> {
    /// 적용 단계가 돌려준 값
    pub value: T,
    /// 적용 단계가 바꾼 경로 (알린 순서)
    pub changed: Vec<PathBuf>,
    /// 기록에 남은 동작 이름. 바뀐 파일이 없거나 백업 기록이 없으면 `None`.
    pub group: Option<String>,
    /// 백업 기록을 몰라 기록하지 않았다: 기록 탭에서 되돌릴 수 없다.
    pub no_history: bool,
    /// 동작은 끝났지만 기록을 마무리하지 못한 이유 (직후 상태를 남기지 못함, 바뀐 것 없는 동작의 기록을 지우지 못함).
    /// 직후 상태가 빠진 기록은 기록 탭에서 끝나지 않았을 수 있는 동작으로 보인다.
    pub record_error: Option<io::Error>,
}

/// 기록을 마무리하지 못한 오류에 무엇을 못 했는지 붙인다.
fn record_failed(what: &str, e: io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("{what}: {e}"))
}

/// 변경을 실행한다. `store`가 없으면 직전 내용을 메모리에만 들고 있다가 실패하면 되돌린다.
pub fn run<T>(store: Option<&BackupStore>, change: Change<'_, T>) -> Outcome<T> {
    let Change { op, paths: declared, apply, .. } = change;
    // 1. 직전 상태를 메모리에 읽고, 백업 기록이 있으면 한 덩어리로 기록한다
    let prior = match Prior::read(&declared) {
        Ok(p) => p,
        Err(error) => return Outcome::RolledBack { error, record_error: None },
    };
    let group = match store {
        Some(s) => match s.record_group(&op, &prior.before) {
            Ok(g) => Some(g),
            Err(e) => return Outcome::RolledBack { error: io::Error::new(e.kind(), format!("백업 실패({e})")), record_error: None },
        },
        None => None,
    };
    // 2. 적용
    let mut w = Writer { touched: vec![false; declared.len()], declared, violation: None, moves: Vec::new() };
    let value = match (apply(&mut w), w.violation.take()) {
        (Ok(v), None) => v,
        (_, Some(msg)) => return roll_back(store, group, &prior, &w, io::Error::other(msg)),
        (Err(error), None) => return roll_back(store, group, &prior, &w, error),
    };
    let changed: Vec<PathBuf> = w.declared.iter().zip(&w.touched).filter(|(_, t)| **t).map(|(p, _)| p.clone()).collect();
    // 3. 직후 상태를 남긴다. 아무것도 바꾸지 않았으면 기록하지 않는다.
    // 기록을 마무리하지 못해도 동작은 이미 끝났으므로 실패로 보지 않고 결과에 알린다.
    let mut record_error = None;
    let group = match (store, group) {
        (Some(s), Some(g)) if changed.is_empty() => {
            record_error = s.forget_group(&g).err().map(|e| record_failed("기록을 정리하지 못했습니다", e));
            None
        }
        (Some(s), Some(g)) => {
            // 직후 상태를 읽지 못한 파일은 빈 해시로 남겨, 되돌리기 전 확인에서 "바뀐 파일"로 보이게 한다
            let after: Vec<(PathBuf, FileState)> =
                w.declared.iter().map(|p| (p.clone(), FileState::of(p).unwrap_or(FileState::Present(String::new())))).collect();
            // 남기지 못하면 이 기록은 끝나지 않았을 수 있는 동작으로 보여, 되돌리기 전에 모든 파일을 확인받는다
            record_error = s.record_after(&g, &after).err().map(|e| record_failed("기록에 동작 직후 상태를 남기지 못했습니다", e));
            Some(g)
        }
        (_, g) => g,
    };
    Outcome::Done(Done { value, changed, group, no_history: store.is_none(), record_error })
}

/// 기록 탭의 되돌리기: 기록된 동작 하나를 그 직전 상태로 돌리는 변경 "되돌리기: 원래 이름".
/// 건드릴 경로는 그 동작의 경로이고, 적용은 백업 사본 쓰기(없던 파일은 지우기)다. 그래서 되돌리기도
/// 백업되고, 중간에 실패하면 되돌리기 직전 상태로 돌아가고, 다시 되돌릴 수 있다.
/// 백업 사본을 하나라도 읽지 못하면 변경을 만들지 않는다(아무것도 바꾸지 않는다).
pub fn undo(store: &BackupStore, group: &Group) -> io::Result<Change<'static, ()>> {
    let contents = store.before_contents(group)?;
    let paths: Vec<PathBuf> = contents.iter().map(|b| b.path.clone()).collect();
    Ok(Change::new(format!("되돌리기: {}", group.op), paths, move |w: &mut Writer| {
        for Before { path, bytes } in &contents {
            match bytes {
                // 심볼릭 링크는 대상 파일에 되돌린다
                Some(b) => w.write_bytes(path, b)?,
                None if path.is_file() => w.remove(path)?,
                None => {}
            }
        }
        Ok(())
    }))
}

/// 백업 기록 없이 실행하고 값만 돌려준다. 실패하면 원래대로 돌린 뒤 그 오류를 돌려준다 (테스트 전용).
#[cfg(test)]
pub(crate) fn run_unrecorded<T>(change: Change<'_, T>) -> io::Result<T> {
    match run(None, change) {
        Outcome::Done(d) => Ok(d.value),
        Outcome::RolledBack { error, .. } => Err(error),
        Outcome::NotRestored { error, files, .. } => {
            let list: Vec<String> = files.iter().map(|(p, e)| format!("{} ({e})", paths::display(p))).collect();
            Err(io::Error::new(error.kind(), format!("{error} — 원래대로 돌리지 못한 파일: {}", list.join(", "))))
        }
    }
}

/// 동작 뒤에 다른 곳에서 바뀐 파일: 지금 상태가 기록된 직후 상태와 다른 파일들 (기록 순서).
/// 직후 상태가 없는 옛 기록의 파일은 넣지 않는다. 지금 상태를 읽지 못하는 파일은 바뀐 것으로 본다.
/// 끝나지 않았을 수 있는 동작([`unfinished`])이면 어느 파일이 어떤 상태인지 모르므로 모든 파일이다.
pub fn changed_since(group: &Group) -> Vec<PathBuf> {
    if unfinished(group) {
        return group.records.iter().map(|r| r.path.clone()).collect();
    }
    group
        .records
        .iter()
        .filter(|r| r.after.as_ref().is_some_and(|after| FileState::of(&r.path).ok().as_ref() != Some(after)))
        .map(|r| r.path.clone())
        .collect()
}

/// 끝나지 않았을 수 있는 동작인가: 직후 상태를 남기는 형식으로 기록했는데 직후 상태가 빠진 파일이 있다
/// (적용 도중 앱이 꺼짐, 직후 상태를 남기지 못함, 실패한 뒤 원래대로 돌리지 못함). 옛 형식 기록은 아니다.
pub fn unfinished(group: &Group) -> bool {
    group.records.iter().any(|r| r.tracks_after && r.after.is_none())
}

/// 적용 직전 알린 경로들의 상태. 실패하면 이 상태로 되돌린다.
struct Prior {
    /// 내용 (백업 기록에 남기는 것)
    before: Vec<Before>,
    /// 수정 시각 (있던 파일만)
    modified: Vec<Option<SystemTime>>,
    /// 심볼릭 링크였다면 링크에 적힌 대상
    link: Vec<Option<PathBuf>>,
    /// 알린 경로의 상위 폴더 중 적용 전에 없던 것 (깊은 것부터). 되돌린 뒤 비어 있으면 지운다.
    missing_dirs: Vec<PathBuf>,
}

impl Prior {
    fn read(declared: &[PathBuf]) -> io::Result<Prior> {
        let mut prior = Prior { before: Vec::new(), modified: Vec::new(), link: Vec::new(), missing_dirs: Vec::new() };
        for p in declared {
            for dir in p.ancestors().skip(1).take_while(|d| !d.as_os_str().is_empty() && fs::symlink_metadata(d).is_err()) {
                if !prior.missing_dirs.iter().any(|m| same(m, dir)) {
                    prior.missing_dirs.push(dir.to_path_buf());
                }
            }
            let bytes = if p.is_file() {
                Some(fs::read(p).map_err(|e| io::Error::new(e.kind(), format!("백업 실패({}: {e})", p.display())))?)
            } else {
                None
            };
            prior.modified.push(bytes.as_ref().and_then(|_| fsutil::mtime(p)));
            prior.link.push(fs::read_link(p).ok());
            prior.before.push(Before { path: p.clone(), bytes });
        }
        prior.missing_dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
        Ok(prior)
    }

    /// 이 변경이 만든 폴더 중 비어 있는 것을 지운다 (깊은 것부터. 무언가 든 폴더는 지우지 않는다).
    fn remove_new_dirs(&self) {
        for d in &self.missing_dirs {
            let _ = fs::remove_dir(d);
        }
    }

    /// `i`에서 `j`로 옮긴 파일이 아직 `j`에 그대로 있으면 이름 바꾸기로 되돌려 놓는다 (수정 시각·링크가 그대로 남는다).
    /// 그럴 수 없으면 false: 그때는 내용으로 되돌린다.
    fn move_back(&self, i: usize, j: usize) -> bool {
        let (from, to) = (&self.before[i], &self.before[j]);
        let (Some(bytes), None) = (&from.bytes, &to.bytes) else { return false };
        if fs::symlink_metadata(&from.path).is_ok() {
            return false;
        }
        let still_there = match &self.link[i] {
            Some(target) => fs::read_link(&to.path).is_ok_and(|t| &t == target),
            None => fs::symlink_metadata(&to.path).is_ok_and(|m| m.is_file()) && fs::read(&to.path).is_ok_and(|now| &now == bytes),
        };
        still_there && fs::rename(&to.path, &from.path).is_ok()
    }

    /// `i`번째 경로를 직전 상태로 되돌린다. 내용이 이미 같으면 쓰지 않고, 있던 파일은 수정 시각도 되돌린다
    /// (그래야 실패한 저장이 편집기에 "다른 프로그램이 바꿈"으로 보이지 않는다).
    fn restore(&self, i: usize) -> io::Result<()> {
        let Before { path, bytes } = &self.before[i];
        match bytes {
            Some(b) => {
                if !(path.is_file() && fs::read(path).is_ok_and(|now| &now == b)) {
                    fsutil::write_bytes(path, b)?;
                }
                if let Some(t) = self.modified[i]
                    && fsutil::mtime(path) != Some(t)
                {
                    // 내용은 돌아왔으므로 시각을 되돌리지 못해도 실패로 보지 않는다
                    let _ = fsutil::set_mtime(path, t);
                }
                Ok(())
            }
            None => {
                if path.is_file() {
                    fs::remove_file(path)?;
                }
                Ok(())
            }
        }
    }
}

/// 적용 단계가 바꾸기 시작한 파일을 모두 직전 상태로 돌린다: 옮긴 파일은 (나중 것부터) 다시 옮겨 놓고,
/// 나머지는 내용으로 되돌리고, 이 변경이 만든 빈 폴더를 지운다. 다 돌리면 기록도 지운다.
fn roll_back<T>(store: Option<&BackupStore>, group: Option<String>, prior: &Prior, w: &Writer, error: io::Error) -> Outcome<T> {
    let mut back = vec![false; w.touched.len()];
    for &(i, j) in w.moves.iter().rev() {
        if !back[i] && !back[j] && prior.move_back(i, j) {
            back[i] = true;
            back[j] = true;
        }
    }
    let mut files = Vec::new();
    for i in (0..w.touched.len()).filter(|&i| w.touched[i] && !back[i]) {
        if let Err(e) = prior.restore(i) {
            files.push((prior.before[i].path.clone(), e));
        }
    }
    prior.remove_new_dirs();
    if !files.is_empty() {
        return Outcome::NotRestored { error, files, group };
    }
    let record_error = match (store, &group) {
        (Some(s), Some(g)) => s.forget_group(g).err().map(|e| record_failed("기록을 정리하지 못했습니다", e)),
        _ => None,
    };
    Outcome::RolledBack { error, record_error }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// 임시 폴더와 그 안의 백업 기록.
    fn sandbox(name: &str) -> (PathBuf, BackupStore) {
        let t = std::env::temp_dir().join(format!("lorellin-change-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        fs::create_dir_all(t.join("work")).unwrap();
        let store = BackupStore::new(t.join("store"));
        (t, store)
    }

    fn read(p: &Path) -> Option<String> {
        fs::read_to_string(p).ok()
    }

    /// 이 기능 전의 앱이 남긴 옛 형식 기록 한 동작: (경로, 직전 내용 — 없던 파일이면 `None`).
    /// 옛 앱은 사본을 만들고 기록 줄만 덧붙였다 (직후 상태 줄도, 새 형식 표시도 없다).
    fn old_record(dir: &Path, op: &str, files: &[(&Path, Option<&str>)]) {
        fs::create_dir_all(dir).unwrap();
        let mut lines = String::new();
        for (n, (path, text)) in files.iter().enumerate() {
            let blob = text.map(|t| {
                let name = format!("old-{n}.bak");
                fs::write(dir.join(&name), t).unwrap();
                name
            });
            let line = serde_json::json!({
                "id": format!("old-{n}"), "group": "old", "time": 1, "op": op,
                "path": path.to_string_lossy(), "existed": text.is_some(), "blob": blob,
            });
            lines.push_str(&format!("{line}\n"));
        }
        fs::write(dir.join("manifest.jsonl"), lines).unwrap();
    }

    #[test]
    fn success_records_one_operation_and_undo_restores_every_file() {
        let (t, store) = sandbox("ok");
        let w = t.join("work");
        let (made, changed, removed) = (w.join("new.md"), w.join("a.md"), w.join("old.md"));
        fs::write(&changed, "원래 A").unwrap();
        fs::write(&removed, "원래 OLD").unwrap();

        let change = Change::new("정리", [made.clone(), changed.clone(), removed.clone()], |wr: &mut Writer| {
            wr.write_text(&made, "새 파일")?;
            wr.write_text(&changed, "한 번 바꿈")?;
            wr.write_text(&changed, "두 번 바꿈")?;
            wr.remove(&removed)?;
            Ok(7)
        });
        let Outcome::Done(done) = run(Some(&store), change) else { panic!("성공해야 한다") };
        assert_eq!(done.value, 7);
        assert_eq!(done.changed, vec![made.clone(), changed.clone(), removed.clone()]);
        assert!(done.group.is_some() && !done.no_history);
        assert_eq!((read(&made).as_deref(), read(&changed).as_deref(), removed.exists()), (Some("새 파일"), Some("두 번 바꿈"), false));

        let groups = store.groups();
        assert_eq!(groups.len(), 1, "기록에 동작 하나");
        assert_eq!(groups[0].op, "정리");
        assert_eq!(groups[0].records.len(), 3);
        let Outcome::Done(_) = run(Some(&store), undo(&store, &groups[0]).unwrap()) else { panic!("되돌리기가 성공해야 한다") };
        assert_eq!(read(&made), None, "만든 파일은 사라진다");
        assert_eq!(read(&changed).as_deref(), Some("원래 A"), "두 번 바꾼 파일도 직전 상태 하나로");
        assert_eq!(read(&removed).as_deref(), Some("원래 OLD"), "지운 파일은 다시 생긴다");
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn undo_is_recorded_as_an_operation_and_can_itself_be_undone() {
        let (t, store) = sandbox("undo");
        let w = t.join("work");
        let (a, b) = (w.join("a.md"), w.join("b.md"));
        fs::write(&a, "원래 A").unwrap();
        let change = Change::new("옮기기", [a.clone(), b.clone()], |wr: &mut Writer| {
            wr.write_text(&a, "바뀐 A")?;
            wr.write_text(&b, "새 B")
        });
        assert!(matches!(run(Some(&store), change), Outcome::Done(_)));

        let undo_change = undo(&store, &store.groups()[0]).unwrap();
        assert_eq!(undo_change.op(), "되돌리기: 옮기기");
        assert_eq!(undo_change.paths(), [a.clone(), b.clone()], "건드릴 경로 = 그 동작의 경로");
        let Outcome::Done(done) = run(Some(&store), undo_change) else { panic!("되돌리기가 성공해야 한다") };
        assert!(done.group.is_some(), "되돌리기도 기록된다");
        assert_eq!((read(&a).as_deref(), read(&b)), (Some("원래 A"), None));

        let groups = store.groups();
        assert_eq!(groups.iter().map(|g| g.op.as_str()).collect::<Vec<_>>(), ["되돌리기: 옮기기", "옮기기"], "최근 동작부터");
        assert!(changed_since(&groups[0]).is_empty(), "되돌리기도 직후 상태를 남긴다");
        let Outcome::Done(_) = run(Some(&store), undo(&store, &groups[0]).unwrap()) else { panic!("되돌리기를 되돌려야 한다") };
        assert_eq!((read(&a).as_deref(), read(&b).as_deref()), (Some("바뀐 A"), Some("새 B")), "되돌리기를 되돌리면 동작 직후 상태");
        assert_eq!(store.groups()[0].op, "되돌리기: 되돌리기: 옮기기");
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn undo_failing_midway_returns_to_the_state_before_undo_and_leaves_no_record() {
        let (t, store) = sandbox("undofail");
        let w = t.join("work");
        let (a, b) = (w.join("a.md"), w.join("b.md"));
        fs::write(&a, "원래 A").unwrap();
        fs::write(&b, "원래 B").unwrap();
        let change = Change::new("둘 바꾸기", [a.clone(), b.clone()], |wr: &mut Writer| {
            wr.write_text(&a, "바뀐 A")?;
            wr.write_text(&b, "바뀐 B")
        });
        assert!(matches!(run(Some(&store), change), Outcome::Done(_)));
        // 동작 뒤 다른 프로그램이 b 자리에 폴더를 만들어 b를 되돌릴 수 없다 (a는 먼저 되돌려진다)
        fs::remove_file(&b).unwrap();
        fs::create_dir_all(b.join("안")).unwrap();

        let r = run(Some(&store), undo(&store, &store.groups()[0]).unwrap());
        assert!(matches!(r, Outcome::RolledBack { .. }), "{r:?}");
        assert_eq!(read(&a).as_deref(), Some("바뀐 A"), "먼저 되돌린 파일도 되돌리기 직전 상태로");
        assert!(b.join("안").is_dir());
        assert_eq!(store.groups().iter().map(|g| g.op.as_str()).collect::<Vec<_>>(), ["둘 바꾸기"], "실패한 되돌리기는 기록에 없다");
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn old_format_records_are_undone_as_before() {
        let (t, _) = sandbox("undoold");
        let w = t.join("work");
        let (a, b) = (w.join("a.md"), w.join("b.md"));
        fs::write(&a, "원래 A").unwrap();
        // 직후 상태가 없는 옛 기록: a 수정 + b 새로 만듦
        let old = BackupStore::new(t.join("old"));
        old_record(old.dir(), "옮기기", &[(&a, Some("원래 A")), (&b, None)]);
        fs::write(&a, "바뀐 A").unwrap();
        fs::write(&b, "새 B").unwrap();

        let group = old.groups().remove(0);
        assert!(changed_since(&group).is_empty(), "옛 기록은 확인 없이 되돌린다");
        let Outcome::Done(_) = run(Some(&old), undo(&old, &group).unwrap()) else { panic!("옛 기록도 되돌려야 한다") };
        assert_eq!((read(&a).as_deref(), read(&b)), (Some("원래 A"), None));
        assert_eq!(old.groups()[0].op, "되돌리기: 옮기기");
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn undo_with_an_unreadable_backup_copy_changes_nothing() {
        let (t, store) = sandbox("undomiss");
        let w = t.join("work");
        let (a, b) = (w.join("a.md"), w.join("b.md"));
        fs::write(&a, "원래 A").unwrap();
        fs::write(&b, "원래 B").unwrap();
        let change = Change::new("편집", [a.clone(), b.clone()], |wr: &mut Writer| {
            wr.write_text(&a, "바뀐 A")?;
            wr.write_text(&b, "바뀐 B")
        });
        assert!(matches!(run(Some(&store), change), Outcome::Done(_)));
        let mut group = store.groups().remove(0);
        // 둘째 파일의 사본이 사라짐 (정리됨)
        fs::remove_file(store.dir().join(group.records[1].blob.as_ref().unwrap())).unwrap();
        assert!(undo(&store, &group).is_err(), "읽지 못한 사본이 있으면 되돌리기를 만들지 않는다");
        // 사본 이름조차 없는 "원래 있던 파일" 기록도 마찬가지 (지금 파일을 지우지 않는다)
        group.records[1].blob = None;
        assert!(undo(&store, &group).is_err());
        assert_eq!((read(&a).as_deref(), read(&b).as_deref()), (Some("바뀐 A"), Some("바뀐 B")), "아무것도 바뀌지 않는다");
        assert_eq!(store.groups().len(), 1, "기록도 그대로");
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn failure_midway_restores_earlier_steps_and_leaves_no_record() {
        let (t, store) = sandbox("mid");
        let w = t.join("work");
        let (a, b, c) = (w.join("a.md"), w.join("b.md"), w.join("c.md"));
        fs::write(&a, "원래 A").unwrap();
        fs::write(&c, "원래 C").unwrap();

        let change = Change::new("셋 바꾸기", [a.clone(), b.clone(), c.clone()], |wr: &mut Writer| {
            wr.write_text(&a, "바뀐 A")?;
            wr.write_text(&b, "새 B")?;
            wr.remove(&c)?;
            Err::<(), _>(io::Error::other("일부러 실패"))
        });
        let Outcome::RolledBack { error, .. } = run(Some(&store), change) else { panic!("원래대로 돌아가야 한다") };
        assert!(error.to_string().contains("일부러 실패"));
        assert_eq!((read(&a).as_deref(), read(&b), read(&c).as_deref()), (Some("원래 A"), None, Some("원래 C")));
        assert!(store.groups().is_empty(), "하지 않은 동작은 기록에 없다");
        let left: Vec<_> = fs::read_dir(store.dir()).unwrap().filter_map(|e| e.ok()).filter(|e| e.path().extension().is_some_and(|x| x == "bak")).collect();
        assert!(left.is_empty(), "사본 찌꺼기도 없다");
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn changing_an_undeclared_path_stops_and_restores_everything() {
        let (t, store) = sandbox("undeclared");
        let w = t.join("work");
        let (a, outside, moved) = (w.join("a.md"), w.join("outside.md"), w.join("moved.md"));
        let reset = || {
            fs::write(&a, "원래 A").unwrap();
            fs::write(&outside, "원래 바깥").unwrap();
            let _ = fs::remove_file(&moved);
        };
        type Step = fn(&mut Writer, &Path, &Path, &Path) -> io::Result<()>;
        let steps: [(&str, Step); 5] = [
            ("쓰기", |wr, _, outside, _| wr.write_text(outside, "몰래 씀")),
            ("지우기", |wr, _, outside, _| wr.remove(outside)),
            ("알리지 않은 곳으로 옮기기", |wr, a, _, moved| wr.move_file(a, moved)),
            ("알리지 않은 곳에서 옮기기", |wr, _, outside, moved| wr.move_file(outside, moved)),
            // 오류를 삼켜도 변경은 실패한다
            ("오류 삼키기", |wr, _, outside, _| {
                let _ = wr.write_text(outside, "몰래 씀");
                Ok(())
            }),
        ];
        for (name, step) in steps {
            reset();
            let change = Change::new("몰래", [a.clone()], |wr: &mut Writer| {
                wr.write_text(&a, "바뀐 A")?;
                step(wr, &a, &outside, &moved)
            });
            let r = run(Some(&store), change);
            assert!(matches!(&r, Outcome::RolledBack { error, .. } if error.to_string().contains("알린 경로가 아니")), "{name}: {r:?}");
            assert_eq!(read(&a).as_deref(), Some("원래 A"), "{name}: 알린 파일도 원래대로");
            assert_eq!(read(&outside).as_deref(), Some("원래 바깥"), "{name}: 알리지 않은 파일은 그대로");
            assert!(!moved.exists(), "{name}");
            assert!(store.groups().is_empty(), "{name}: 기록 없음");
        }
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn backup_failure_changes_nothing_and_leaves_no_copies() {
        let (t, _) = sandbox("bakfail");
        let w = t.join("work");
        let (a, b) = (w.join("a.md"), w.join("b.md"));
        fs::write(&a, "원래 A").unwrap();
        fs::write(&b, "원래 B").unwrap();
        let change = || {
            Change::new("둘 바꾸기", [a.clone(), b.clone()], |wr: &mut Writer| {
                wr.write_text(&a, "바뀐 A")?;
                wr.write_text(&b, "바뀐 B")
            })
        };

        // 백업 폴더 자리에 파일이 있어 폴더를 만들 수 없다
        let blocked = BackupStore::new(t.join("blocked"));
        fs::write(t.join("blocked"), "").unwrap();
        let r = run(Some(&blocked), change());
        assert!(matches!(&r, Outcome::RolledBack { error, .. } if error.to_string().contains("백업 실패")), "{r:?}");

        // 사본은 만들었지만 기록 파일을 쓸 수 없다: 만든 사본을 지운다
        let store = BackupStore::new(t.join("store"));
        fs::create_dir_all(store.dir().join("manifest.jsonl")).unwrap();
        let r = run(Some(&store), change());
        assert!(matches!(&r, Outcome::RolledBack { error, .. } if error.to_string().contains("백업 실패")), "{r:?}");
        assert_eq!((read(&a).as_deref(), read(&b).as_deref()), (Some("원래 A"), Some("원래 B")), "아무 파일도 바뀌지 않는다");
        assert!(store.groups().is_empty());
        let names: Vec<_> = fs::read_dir(store.dir()).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name()).collect();
        assert_eq!(names, vec![std::ffi::OsString::from("manifest.jsonl")], "사본 찌꺼기가 없다");
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn failed_restore_reports_the_file_and_keeps_the_record() {
        let (t, store) = sandbox("nores");
        let w = t.join("work");
        let (a, b) = (w.join("a.md"), w.join("b.md"));
        fs::write(&a, "원래 A").unwrap();
        fs::write(&b, "원래 B").unwrap();
        let change = Change::new("둘 바꾸기", [a.clone(), b.clone()], |wr: &mut Writer| {
            wr.write_text(&a, "바뀐 A")?;
            wr.write_text(&b, "바뀐 B")?;
            // 다른 프로그램이 b 자리에 폴더를 만들어 b를 되돌릴 수 없게 됨
            fs::remove_file(&b)?;
            fs::create_dir(&b)?;
            Err::<(), _>(io::Error::other("일부러 실패"))
        });
        let r = run(Some(&store), change);
        let Outcome::NotRestored { error, files, group } = r else { panic!("되돌리지 못한 파일이 있어야 한다: {r:?}") };
        assert!(error.to_string().contains("일부러 실패"));
        assert_eq!(files.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>(), vec![b.clone()], "돌아오지 않은 파일");
        assert_eq!(read(&a).as_deref(), Some("원래 A"), "되돌릴 수 있는 파일은 되돌린다");
        let groups = store.groups();
        assert_eq!(groups.len(), 1, "기록에 동작이 남아 다시 되돌려 볼 수 있다");
        assert_eq!(Some(&groups[0].group), group.as_ref());
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn without_a_backup_store_success_applies_and_failure_restores() {
        let (t, _) = sandbox("nostore");
        let w = t.join("work");
        let a = w.join("a.md");
        fs::write(&a, "원래 A").unwrap();

        let Outcome::Done(done) = run(None, Change::new("바꾸기", [a.clone()], |wr: &mut Writer| wr.write_text(&a, "바뀐 A"))) else {
            panic!("성공해야 한다")
        };
        assert!(done.no_history && done.group.is_none(), "기록 없음");
        assert_eq!(read(&a).as_deref(), Some("바뀐 A"));

        let r = run(
            None,
            Change::new("바꾸기", [a.clone()], |wr: &mut Writer| {
                wr.write_text(&a, "또 바뀐 A")?;
                Err::<(), _>(io::Error::other("일부러 실패"))
            }),
        );
        assert!(matches!(r, Outcome::RolledBack { .. }), "{r:?}");
        assert_eq!(read(&a).as_deref(), Some("바뀐 A"), "메모리에 든 직전 내용으로 되돌린다");
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn files_changed_after_the_operation_are_listed() {
        let (t, store) = sandbox("since");
        let w = t.join("work");
        let (a, b, gone) = (w.join("a.md"), w.join("b.md"), w.join("gone.md"));
        fs::write(&a, "원래 A").unwrap();
        fs::write(&gone, "지울 것").unwrap();
        let change = Change::new("셋", [a.clone(), b.clone(), gone.clone()], |wr: &mut Writer| {
            wr.write_text(&a, "바뀐 A")?;
            wr.write_text(&b, "새 B")?;
            wr.remove(&gone)
        });
        assert!(matches!(run(Some(&store), change), Outcome::Done(_)));
        let group = || store.groups().remove(0);
        assert!(changed_since(&group()).is_empty(), "동작 뒤에 아무도 바꾸지 않았다");

        fs::write(&b, "Claude Code가 바꾼 B").unwrap();
        assert_eq!(changed_since(&group()), vec![b.clone()]);
        fs::write(&gone, "다시 생김").unwrap();
        assert_eq!(changed_since(&group()), vec![b.clone(), gone.clone()], "지운 파일이 다시 생겨도 바뀐 것");
        store.prune(1).unwrap();
        assert_eq!(changed_since(&group()), vec![b.clone(), gone.clone()], "기록 정리가 직후 상태를 버리지 않는다");

        // 직후 상태가 없는 옛 기록은 확인 목록이 비어 있다
        let old = BackupStore::new(t.join("old"));
        old_record(old.dir(), "편집", &[(&a, Some("바뀐 A"))]);
        fs::write(&a, "나중에 바뀐 A").unwrap();
        assert!(changed_since(&old.groups()[0]).is_empty());
        let _ = fs::remove_dir_all(&t);
    }

    /// 파일의 수정 시각을 지난 시각으로 돌려 두고 그 시각을 돌려준다.
    fn age(p: &Path) -> std::time::SystemTime {
        let t = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
        fs::OpenOptions::new().write(true).open(p).unwrap().set_modified(t).unwrap();
        t
    }

    fn modified(p: &Path) -> std::time::SystemTime {
        fs::metadata(p).unwrap().modified().unwrap()
    }

    #[test]
    fn rollback_puts_moved_and_rewritten_files_back_with_their_modified_time() {
        let (t, store) = sandbox("mtime");
        let w = t.join("work");
        let (memo, moved, index) = (w.join("memo.md"), w.join("store/memo.md"), w.join("MEMORY.md"));
        fs::create_dir_all(w.join("store")).unwrap();
        fs::write(&memo, "메모").unwrap();
        fs::write(&index, "- [메모](memo.md)\n").unwrap();
        let (memo_time, index_time) = (age(&memo), age(&index));

        let change = Change::new("보관", [memo.clone(), moved.clone(), index.clone()], |wr: &mut Writer| {
            wr.move_file(&memo, &moved)?;
            wr.write_text(&index, "")?;
            Err::<(), _>(io::Error::other("일부러 실패"))
        });
        assert!(matches!(run(Some(&store), change), Outcome::RolledBack { .. }));
        assert_eq!((read(&memo).as_deref(), moved.exists()), (Some("메모"), false), "옮긴 메모는 제자리로");
        assert_eq!(modified(&memo), memo_time, "옮긴 메모의 수정 시각이 그대로");
        assert_eq!(read(&index).as_deref(), Some("- [메모](memo.md)\n"));
        assert_eq!(modified(&index), index_time, "다시 쓴 파일도 원래 수정 시각");
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn rollback_moves_a_moved_symlink_back_as_a_link() {
        let (t, store) = sandbox("link");
        let w = t.join("work");
        let (target, link, moved) = (w.join("AGENTS.md"), w.join("CLAUDE.md"), w.join("other/CLAUDE.md"));
        fs::write(&target, "지시").unwrap();
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink("AGENTS.md", &link);
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file("AGENTS.md", &link);
        if made.is_err() {
            // Windows에서 개발자 모드가 아니면 링크를 만들 수 없다
            let _ = fs::remove_dir_all(&t);
            return;
        }
        let change = Change::new("옮기기", [link.clone(), moved.clone()], |wr: &mut Writer| {
            wr.move_file(&link, &moved)?;
            Err::<(), _>(io::Error::other("일부러 실패"))
        });
        assert!(matches!(run(Some(&store), change), Outcome::RolledBack { .. }));
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "링크로 돌아온다");
        assert!(fs::symlink_metadata(&moved).is_err());
        assert_eq!(read(&target).as_deref(), Some("지시"));
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn a_path_differing_only_in_case_is_the_declared_path_where_names_ignore_case() {
        let (t, store) = sandbox("case");
        let w = t.join("work");
        let (a, upper) = (w.join("memo.md"), w.join("MEMO.md"));
        fs::write(&a, "원래").unwrap();
        let r = run(Some(&store), Change::new("대소문자", [a.clone()], |wr: &mut Writer| wr.write_text(&upper, "바뀜")));
        if cfg!(any(windows, target_os = "macos")) {
            let Outcome::Done(done) = r else { panic!("대소문자만 다른 경로는 같은 파일: {r:?}") };
            assert_eq!(done.changed, vec![a.clone()], "알린 경로로 센다");
            assert_eq!(read(&a).as_deref(), Some("바뀜"));
            let Outcome::Done(_) = run(Some(&store), undo(&store, &store.groups()[0]).unwrap()) else { panic!("되돌리기") };
            assert_eq!(read(&a).as_deref(), Some("원래"));
        } else {
            assert!(matches!(&r, Outcome::RolledBack { error, .. } if error.to_string().contains("알린 경로가 아니")), "Linux에서는 다른 파일: {r:?}");
            assert!(!upper.exists() && read(&a).as_deref() == Some("원래"));
        }
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn an_operation_that_never_finished_lists_every_file_before_undo() {
        let (t, store) = sandbox("unfinished");
        let w = t.join("work");
        let (a, b) = (w.join("a.md"), w.join("b.md"));
        fs::write(&a, "원래 A").unwrap();
        // 앱이 적용 도중에 꺼졌다: 직전 상태는 기록했지만 직후 상태는 남기지 못했다
        let before = [Before { path: a.clone(), bytes: Some("원래 A".into()) }, Before { path: b.clone(), bytes: None }];
        store.record_group("옮기기", &before).unwrap();
        fs::write(&a, "바뀐 A").unwrap();

        let group = store.groups().remove(0);
        assert!(unfinished(&group), "끝나지 않았을 수 있는 동작");
        assert_eq!(changed_since(&group), vec![a.clone(), b.clone()], "어느 파일이 어떤 상태인지 모르므로 모두 확인");
        let Outcome::Done(_) = run(Some(&store), undo(&store, &group).unwrap()) else { panic!("되돌릴 수 있다") };
        assert_eq!(read(&a).as_deref(), Some("원래 A"));

        // 옛 형식 기록은 끝나지 않은 동작으로 보지 않는다
        let old = BackupStore::new(t.join("old"));
        old_record(old.dir(), "편집", &[(&a, Some("원래 A"))]);
        assert!(!unfinished(&old.groups()[0]));
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn failing_to_finish_the_record_is_reported_not_swallowed() {
        let (t, store) = sandbox("recerr");
        let a = t.join("work/a.md");
        fs::write(&a, "원래 A").unwrap();
        // 적용 중에 백업 폴더가 사라지고 그 자리에 파일이 생겨 직후 상태를 남길 수 없다
        let dir = store.dir().to_path_buf();
        let change = Change::new("바꾸기", [a.clone()], |wr: &mut Writer| {
            wr.write_text(&a, "바뀐 A")?;
            fs::remove_dir_all(&dir)?;
            fs::write(&dir, "")
        });
        let Outcome::Done(done) = run(Some(&store), change) else { panic!("동작은 끝났다") };
        assert_eq!(read(&a).as_deref(), Some("바뀐 A"));
        assert!(done.record_error.as_ref().is_some_and(|e| e.to_string().contains("기록")), "{:?}", done.record_error);
        fs::remove_file(&dir).unwrap();
        let _ = fs::remove_dir_all(&t);

        // 실패해 되돌린 동작의 기록을 지우지 못했다: 기록 파일을 바꿔 쓸 임시 파일 자리에 폴더가 있다
        let (t, store) = sandbox("recerr2");
        let a = t.join("work/a.md");
        fs::write(&a, "원래 A").unwrap();
        let blocked = store.dir().join(".manifest.jsonl.cypher.tmp");
        let change = Change::new("바꾸기", [a.clone()], |wr: &mut Writer| {
            wr.write_text(&a, "바뀐 A")?;
            fs::create_dir_all(&blocked)?;
            Err::<(), _>(io::Error::other("일부러 실패"))
        });
        let r = run(Some(&store), change);
        let Outcome::RolledBack { record_error, .. } = r else { panic!("원래대로 돌아가야 한다: {r:?}") };
        assert!(record_error.is_some_and(|e| e.to_string().contains("기록")), "기록을 정리하지 못했다고 알린다");
        assert_eq!(read(&a).as_deref(), Some("원래 A"));
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn read_paths_are_declared_apart_from_the_paths_it_changes() {
        let (t, store) = sandbox("reads");
        let w = t.join("work");
        let (src, dest) = (w.join("memo.md"), w.join("CLAUDE.md"));
        fs::write(&src, "본문").unwrap();
        let change = Change::new("옮겨 적기", [dest.clone()], |wr: &mut Writer| wr.write_text(&dest, &fs::read_to_string(&src)?))
            .reading([src.clone(), src.clone()]);
        assert_eq!(change.reads(), std::slice::from_ref(&src), "중복 없이");
        assert_eq!(change.paths(), std::slice::from_ref(&dest), "읽기만 하는 파일은 바꿀 경로가 아니다");
        let Outcome::Done(done) = run(Some(&store), change) else { panic!("성공해야 한다") };
        assert_eq!(done.changed, vec![dest.clone()]);
        assert_eq!(store.groups()[0].records.len(), 1, "읽은 파일은 백업하지 않는다");
        let _ = fs::remove_dir_all(&t);
    }

    #[test]
    fn an_operation_that_changes_nothing_leaves_no_record() {
        let (t, store) = sandbox("noop");
        let a = t.join("work/a.md");
        let Outcome::Done(done) = run(Some(&store), Change::new("아무것도", [a.clone()], |_: &mut Writer| Ok(()))) else { panic!() };
        assert!(done.changed.is_empty() && done.group.is_none() && !done.no_history);
        assert!(store.groups().is_empty());
        let _ = fs::remove_dir_all(&t);
    }
}
