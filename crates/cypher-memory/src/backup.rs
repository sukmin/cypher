//! 쓰기 전 자동 백업의 기록.
//!
//! 기록을 남기고 지우는 일은 변경 transaction(`change`)만 한다. 동작 하나가 건드릴 파일의 직전 내용을
//! 백업 폴더에 복사하고 `manifest.jsonl`에 같은 `group`의 줄로 한 번에 덧붙인 뒤, 동작이 끝나면 각 파일의
//! 직후 상태(`after` 줄)도 덧붙인다. 이렇게 쓴 기록 줄에는 `tracks_after` 표시가 있어, 직후 상태 줄이 빠졌다면
//! 끝나지 않았을 수 있는 동작으로 본다. 표시가 없는 옛 기록에는 직후 상태 줄도 없다.
//! 되돌리기도 `change::undo`가 만드는 변경이다.
//! 이 module 밖에서는 기록을 읽고 오래된 기록을 정리만 한다.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::fsutil;
use crate::locations::Locations;

const MANIFEST: &str = "manifest.jsonl";
/// 이보다 많은 기록이 쌓이면 오래된 것부터 지운다.
pub const KEEP_RECORDS: usize = 1000;

static COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub id: String,
    pub group: String,
    /// 유닉스 시각(초)
    pub time: u64,
    /// 사람이 읽는 동작 이름 ("저장", "메모 삭제" …)
    pub op: String,
    pub path: PathBuf,
    /// 동작 직전에 파일이 있었는가. 없었다면 되돌리기 = 파일 삭제.
    pub existed: bool,
    /// 백업 폴더 안의 내용 파일 이름 (`existed`일 때만)
    pub blob: Option<String>,
    /// 동작 직후 이 파일의 상태. 동작이 끝나기 전이거나 직후 상태를 남기기 전의 옛 기록이면 `None`.
    pub after: Option<FileState>,
    /// 직후 상태를 남기는 형식의 기록인가 (변경 transaction이 쓴 기록). 그런데 `after`가 없으면
    /// 그 동작은 끝나지 않았을 수 있다 (적용 도중 앱이 꺼졌거나, 직후 상태를 남기지 못함).
    pub tracks_after: bool,
}

/// 어느 순간 파일의 상태: 없음, 또는 내용 해시.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileState {
    Absent,
    Present(String),
}

impl FileState {
    /// 지금 `path`의 상태 (심볼릭 링크는 대상 파일).
    pub fn of(path: &Path) -> io::Result<FileState> {
        if !path.is_file() {
            return Ok(FileState::Absent);
        }
        Ok(FileState::of_bytes(&fs::read(path)?))
    }

    /// 이 내용을 가진 파일의 상태.
    pub fn of_bytes(bytes: &[u8]) -> FileState {
        // FNV-1a 64비트: 바뀌었는지만 알면 되므로 짧고, Rust 버전이 바뀌어도 같은 값이 나온다
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in bytes {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        FileState::Present(format!("{}-{h:016x}", bytes.len()))
    }

    fn to_json(&self) -> Value {
        match self {
            FileState::Absent => Value::Null,
            FileState::Present(h) => Value::String(h.clone()),
        }
    }

    fn from_json(v: &Value) -> Option<FileState> {
        match v {
            Value::Null => Some(FileState::Absent),
            Value::String(h) => Some(FileState::Present(h.clone())),
            _ => None,
        }
    }
}

/// 동작 직전 파일 하나: 경로와 그때 내용 (없던 파일이면 `None`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Before {
    pub path: PathBuf,
    pub bytes: Option<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub struct Group {
    pub group: String,
    pub time: u64,
    pub op: String,
    pub records: Vec<Record>,
}

#[derive(Debug, Clone)]
pub struct BackupStore {
    dir: PathBuf,
}

pub fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn new_id() -> String {
    let ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    format!("{ms}-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed))
}

impl BackupStore {
    pub fn new(dir: impl Into<PathBuf>) -> BackupStore {
        BackupStore { dir: dir.into() }
    }

    /// 메모리 관리 데이터 폴더의 백업 기록 (`Locations::backups_dir`). 데이터 폴더를 모르면 없음.
    pub fn default_store(loc: &Locations) -> Option<BackupStore> {
        loc.backups_dir().map(BackupStore::new)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// 한 동작의 직전 상태를 한 덩어리로 기록한다.
    /// 사본을 모두 만든 다음 기록 줄을 한 번에 덧붙인다. 중간에 실패하면 만든 사본을 지우고 아무것도 남기지 않는다.
    /// 성공하면 새 동작(group) 이름.
    pub(crate) fn record_group(&self, op: &str, before: &[Before]) -> io::Result<String> {
        fs::create_dir_all(&self.dir)?;
        let group = new_id();
        let time = now_secs();
        let mut blobs: Vec<PathBuf> = Vec::new();
        let mut lines = String::new();
        let mut made = || -> io::Result<()> {
            for Before { path, bytes } in before {
                let id = new_id();
                let blob = match bytes {
                    Some(b) => {
                        let name = format!("{id}.bak");
                        let file = self.dir.join(&name);
                        blobs.push(file.clone());
                        fs::write(&file, b)?;
                        Some(name)
                    }
                    None => None,
                };
                let rec = Record {
                    id,
                    group: group.clone(),
                    time,
                    op: op.to_string(),
                    path: path.clone(),
                    existed: bytes.is_some(),
                    blob,
                    after: None,
                    tracks_after: true,
                };
                lines.push_str(&record_json(&rec).to_string());
                lines.push('\n');
            }
            self.append(&lines)
        };
        if let Err(e) = made() {
            for b in &blobs {
                let _ = fs::remove_file(b);
            }
            // 기록 줄이 일부만 써졌을 수도 있다
            let _ = self.forget_group(&group);
            return Err(e);
        }
        Ok(group)
    }

    /// 동작이 끝난 뒤 각 파일의 직후 상태를 한 번에 덧붙인다. 옛 버전은 이 줄을 읽지 못하고 건너뛴다.
    pub(crate) fn record_after(&self, group: &str, after: &[(PathBuf, FileState)]) -> io::Result<()> {
        let mut lines = String::new();
        for (path, state) in after {
            lines.push_str(&json!({ "group": group, "path": path.to_string_lossy(), "after": state.to_json() }).to_string());
            lines.push('\n');
        }
        self.append(&lines)
    }

    /// 동작 하나의 기록과 사본을 지운다 (실패해서 원래대로 돌린 동작은 기록에 남기지 않는다).
    pub(crate) fn forget_group(&self, group: &str) -> io::Result<()> {
        let lines = self.read_lines();
        if !lines.iter().any(|v| v["group"].as_str() == Some(group)) {
            return Ok(());
        }
        let (gone, kept): (Vec<Value>, Vec<Value>) = lines.into_iter().partition(|v| v["group"].as_str() == Some(group));
        self.write_lines(&kept)?;
        for v in gone {
            if let Some(b) = v["blob"].as_str() {
                let _ = fs::remove_file(self.dir.join(b));
            }
        }
        Ok(())
    }

    fn append(&self, text: &str) -> io::Result<()> {
        let mut f = fs::OpenOptions::new().create(true).append(true).open(self.dir.join(MANIFEST))?;
        // 한 번에 써서 다른 동작의 줄과 섞이지 않게 한다
        f.write_all(text.as_bytes())
    }

    /// 기록 파일의 줄들 (읽을 수 없는 줄은 뺀다). 오래된 것부터.
    fn read_lines(&self) -> Vec<Value> {
        let Ok((text, _)) = fsutil::read_text(&self.dir.join(MANIFEST)) else { return Vec::new() };
        text.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).collect()
    }

    fn write_lines(&self, lines: &[Value]) -> io::Result<()> {
        let mut text = String::new();
        for v in lines {
            text.push_str(&v.to_string());
            text.push('\n');
        }
        fsutil::write_text(&self.dir.join(MANIFEST), &text)
    }

    /// 오래된 것부터.
    fn read_all(&self) -> Vec<Record> {
        let lines = self.read_lines();
        let mut after: HashMap<(&str, &str), FileState> = HashMap::new();
        for v in &lines {
            if let (Some(g), Some(p), Some(a)) = (v["group"].as_str(), v["path"].as_str(), v.get("after"))
                && let Some(s) = FileState::from_json(a)
            {
                after.insert((g, p), s);
            }
        }
        lines
            .iter()
            .filter_map(|v| {
                let group = v["group"].as_str()?;
                let path = v["path"].as_str()?;
                Some(Record {
                    id: v["id"].as_str()?.to_string(),
                    group: group.to_string(),
                    time: v["time"].as_u64()?,
                    op: v["op"].as_str()?.to_string(),
                    path: PathBuf::from(path),
                    existed: v["existed"].as_bool()?,
                    blob: v["blob"].as_str().map(str::to_string),
                    after: after.get(&(group, path)).cloned(),
                    tracks_after: v["tracks_after"].as_bool().unwrap_or(false),
                })
            })
            .collect()
    }

    /// 최근 동작부터, 동작(group)별로 묶어서.
    pub fn groups(&self) -> Vec<Group> {
        let mut out: Vec<Group> = Vec::new();
        for r in self.read_all().into_iter().rev() {
            match out.iter_mut().find(|g| g.group == r.group) {
                Some(g) => g.records.push(r),
                None => out.push(Group { group: r.group.clone(), time: r.time, op: r.op.clone(), records: vec![r] }),
            }
        }
        for g in &mut out {
            // 같은 파일을 한 동작 안에서 여러 번 기록했다면 가장 이른(=동작 직전) 상태만 남긴다.
            g.records.reverse();
            let mut seen = Vec::new();
            g.records.retain(|r| {
                if seen.contains(&r.path) {
                    false
                } else {
                    seen.push(r.path.clone());
                    true
                }
            });
        }
        out
    }

    /// 백업된 내용. `existed == false`면 `None`(그때는 파일이 없었음).
    pub fn read_blob(&self, rec: &Record) -> Option<String> {
        let name = rec.blob.as_ref()?;
        fsutil::read_text(&self.dir.join(name)).ok().map(|(t, _)| t)
    }

    /// 한 동작의 직전 상태. 되돌리기(`change::undo`)가 쓴다.
    /// 사본을 하나라도 읽지 못하면 오류다: 일부만 되돌리지 않게, 그리고 "원래 있던 파일"인데 사본이 없으면
    /// 지금 파일을 지우지 않게.
    pub(crate) fn before_contents(&self, g: &Group) -> io::Result<Vec<Before>> {
        g.records
            .iter()
            .map(|r| {
                let bytes = match (&r.blob, r.existed) {
                    (Some(name), true) => Some(fs::read(self.dir.join(name)).map_err(|e| {
                        io::Error::new(e.kind(), format!("{}의 백업 사본을 읽지 못해 되돌리지 않았습니다: {e}", r.path.display()))
                    })?),
                    (None, true) => return Err(io::Error::other(format!("{}의 백업 사본이 기록에 없어 되돌리지 않았습니다", r.path.display()))),
                    (_, false) => None,
                };
                Ok(Before { path: r.path.clone(), bytes })
            })
            .collect()
    }

    /// 기록이 `keep`개를 넘으면 오래된 기록과 내용 파일을 지운다.
    pub fn prune(&self, keep: usize) -> io::Result<()> {
        let all = self.read_all();
        if all.len() <= keep {
            return Ok(());
        }
        // 경계에 걸린 동작(같은 group)은 통째로 남긴다. 반쪽만 남으면 되돌리기가 일부 파일만 복구한다.
        let mut cut = all.len() - keep;
        while cut > 0 && cut < all.len() && all[cut].group == all[cut - 1].group {
            cut -= 1;
        }
        let kept: HashSet<&str> = all[cut..].iter().map(|r| r.group.as_str()).collect();
        // 직후 상태 줄도 그 동작과 함께 남기거나 지운다
        let lines: Vec<Value> = self.read_lines().into_iter().filter(|v| v["group"].as_str().is_some_and(|g| kept.contains(g))).collect();
        self.write_lines(&lines)?;
        for r in all.iter().filter(|r| !kept.contains(r.group.as_str())) {
            if let Some(b) = &r.blob {
                let _ = fs::remove_file(self.dir.join(b));
            }
        }
        Ok(())
    }
}

fn record_json(rec: &Record) -> Value {
    let mut v = json!({
        "id": rec.id,
        "group": rec.group,
        "time": rec.time,
        "op": rec.op,
        "path": rec.path.to_string_lossy(),
        "existed": rec.existed,
        "blob": rec.blob,
    });
    // 옛 기록에는 이 필드가 없다 (옛 버전은 모르는 필드를 무시한다)
    if rec.tracks_after {
        v["tracks_after"] = Value::Bool(true);
    }
    v
}

/// "3분 전", "2일 전" 같은 상대 시각.
pub fn ago(secs: u64, now: u64) -> String {
    let d = now.saturating_sub(secs);
    match d {
        0..=59 => "방금".into(),
        60..=3599 => format!("{}분 전", d / 60),
        3600..=86_399 => format!("{}시간 전", d / 3600),
        86_400..=2_591_999 => format!("{}일 전", d / 86_400),
        2_592_000..=31_535_999 => format!("{}개월 전", d / 2_592_000),
        _ => format!("{}년 전", d / 31_536_000),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn before(path: &Path, text: Option<&str>) -> Before {
        Before { path: path.to_path_buf(), bytes: text.map(|t| t.as_bytes().to_vec()) }
    }

    #[test]
    fn default_store_records_inside_the_lorellin_data_folder() {
        let tmp = std::env::temp_dir().join(format!("lorellin-bakloc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let work = tmp.join("work");
        fs::create_dir_all(&work).unwrap();
        let a = work.join("a.md");
        fs::write(&a, "원래 A").unwrap();

        let root = tmp.join("root");
        let store = BackupStore::default_store(&Locations::at(&root)).unwrap();
        store.record_group("편집", &[before(&a, Some("원래 A"))]).unwrap();
        assert_eq!(store.groups().len(), 1);
        assert!(store.dir().starts_with(&root), "{}가 {} 아래에 없다", store.dir().display(), root.display());
        assert!(fs::read_dir(store.dir()).unwrap().next().is_some(), "기록은 임시 뿌리 아래에 쓴다");

        // 앱 데이터 폴더를 모르면 백업 기록이 없다
        let unknown = Locations::from_raw(root.join("home"), None, None, None);
        assert!(BackupStore::default_store(&unknown).is_none());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn record_group_keeps_one_operation_together_and_prune_keeps_it_whole() {
        let tmp = std::env::temp_dir().join(format!("lorellin-bak-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let store = BackupStore::new(tmp.join("store"));
        let a = tmp.join("a.md");
        let b = tmp.join("b.md");

        // 두 동작: 앞 동작은 a 하나, 뒤 동작은 a 수정 + b 새로 만듦
        store.record_group("편집", &[before(&a, Some("원래 A"))]).unwrap();
        // 같은 동작에 같은 파일이 두 번 기록돼도 첫 상태가 기준
        let g = store.record_group("옮기기", &[before(&a, Some("원래 A")), before(&b, None), before(&a, Some("바뀐 A"))]).unwrap();

        let groups = store.groups();
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].op, "옮기기", "최근 동작부터");
        assert_eq!(groups[0].records.len(), 2);
        assert_eq!(store.read_blob(&groups[0].records[0]).as_deref(), Some("원래 A"));
        assert!(!groups[0].records[1].existed);

        // 1개만 남기라고 해도 마지막 동작(기록 3줄)은 반쪽으로 자르지 않는다
        store.prune(1).unwrap();
        let left = store.read_all();
        assert_eq!(left.len(), 3);
        assert!(left.iter().all(|r| r.group == g));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn relative_time() {
        assert_eq!(ago(100, 130), "방금");
        assert_eq!(ago(0, 7200), "2시간 전");
        assert_eq!(ago(0, 86_400 * 40), "1개월 전");
    }
}
