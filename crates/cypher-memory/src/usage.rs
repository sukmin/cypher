//! 메모 사용 기록: Claude Code 세션 로그(`~/.claude/projects/<키>/*.jsonl`)에서
//! 메모 파일을 읽은(Read)·고친(Write/Edit) 기록을 센다 (Workshop의 usage, OpenMemory의 access log).
//!
//! 같은 기록에서 여러 대화에 걸쳐 되풀이해 입력한 문장도 찾는다 (AgentLint의 "반복 지시" 점검).
//! 매번 말하는 것은 CLAUDE.md에 한 번 적어 두는 편이 낫다 (가이드 부록 A: "기억해" vs CLAUDE.md).
//!
//! 모두 이 기기의 파일만 읽으며 어디로도 보내지 않는다. 로그가 커도 줄 단위로 훑고,
//! 메모 폴더 경로가 들어 있는 줄만 JSON으로 해석한다.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::locations::Locations;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Usage {
    pub reads: usize,
    pub writes: usize,
    /// ISO 8601 시각 (문자열 비교로 정렬 가능)
    pub last_read: Option<String>,
    pub last_write: Option<String>,
}

/// 여러 대화에서 되풀이해 입력한 문장.
#[derive(Debug, Clone, PartialEq)]
pub struct Repeated {
    /// 처음 본 그대로의 문장
    pub text: String,
    /// 이 문장이 나온 대화(세션 파일) 수
    pub sessions: usize,
    pub last: Option<String>,
}

/// 몇 개 대화에서 나와야 "매번 하는 말"로 보나.
pub const REPEAT_MIN_SESSIONS: usize = 3;

#[derive(Debug, Clone, Default)]
pub struct Report {
    /// 메모 파일 이름 → 사용 기록
    pub by_file: HashMap<String, Usage>,
    /// 여러 대화에서 되풀이한 문장, 많이 나온 순
    pub repeated: Vec<Repeated>,
    pub sessions: usize,
    pub first: Option<String>,
    pub last: Option<String>,
}

/// 경로 비교용: 구분자 통일, Windows에선 대소문자 무시.
fn norm(p: &str) -> String {
    let s = p.replace('\\', "/");
    if cfg!(windows) { s.to_lowercase() } else { s }
}

/// 작업 폴더의 대화 기록(프로젝트 저장소의 세션 로그)에서 `memory_dir` 메모의 사용 기록을 센다.
/// 메모 폴더를 직접 골랐어도 대화 기록은 작업 폴더의 프로젝트 저장소에서 찾는다.
///
/// Claude Code는 세션 기록을 세션을 시작한 폴더의 저장소에 두고, 메모리 폴더만 git 저장소 기준으로 찾는다.
/// 그래서 저장소의 하위 폴더나 워크트리에서는 두 곳이 다르다: 저장소 뿌리의 것과 이 폴더의 것을 모두 훑는다.
pub fn scan_project(locations: &Locations, work_dir: &Path, memory_dir: &Path) -> Report {
    let mut dirs = vec![locations.project_store(work_dir).transcripts_dir()];
    let here = locations.projects_dir().join(crate::paths::project_key(&crate::paths::absolutize(work_dir)));
    if !dirs.contains(&here) {
        dirs.push(here);
    }
    let files: Vec<PathBuf> = dirs.iter().flat_map(|dir| session_logs(dir)).collect();
    scan_files(&files, memory_dir)
}

/// 대화 기록 폴더의 세션 로그 파일들.
fn session_logs(session_dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(session_dir)
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "jsonl")).collect())
        .unwrap_or_default()
}

/// `session_dir`(대화 기록 폴더)의 세션 로그를 훑는다.
#[cfg(test)]
fn scan(session_dir: &Path, memory_dir: &Path) -> Report {
    scan_files(&session_logs(session_dir), memory_dir)
}

pub fn scan_files(files: &[PathBuf], memory_dir: &Path) -> Report {
    let mem = norm(&memory_dir.to_string_lossy());
    let mem_prefix = format!("{}/", mem.trim_end_matches('/'));
    // JSON 안에서는 `\`가 `\\`로 적히므로 빠른 거르기에는 폴더 이름의 마지막 두 조각만 쓴다.
    let name_of = |p: Option<&Path>| p.and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let needle = name_of(memory_dir.parent());
    let leaf = name_of(Some(memory_dir));
    let mut r = Report { sessions: files.len(), ..Default::default() };
    // 정규화한 문장 → (처음 본 문장, 나온 세션들, 마지막 시각)
    let mut said: HashMap<String, (String, HashSet<usize>, Option<String>)> = HashMap::new();
    for (si, f) in files.iter().enumerate() {
        let Ok(file) = File::open(f) else { continue };
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            if line.contains("\"user\"") && !line.contains("tool_result") {
                collect_prompt(&line, si, &mut said);
            }
            if let Some(ts) = timestamp_of(&line) {
                if r.first.as_ref().is_none_or(|x| ts < *x) {
                    r.first = Some(ts.clone());
                }
                if r.last.as_ref().is_none_or(|x| ts > *x) {
                    r.last = Some(ts);
                }
            }
            if !line.contains("tool_use") || !line.contains(&needle) || !line.contains(&leaf) {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
            let ts = v["timestamp"].as_str().map(str::to_string);
            let Some(items) = v["message"]["content"].as_array() else { continue };
            for it in items {
                if it["type"] != "tool_use" {
                    continue;
                }
                let name = it["name"].as_str().unwrap_or("");
                let write = matches!(name, "Write" | "Edit" | "MultiEdit");
                if name != "Read" && !write {
                    continue;
                }
                let Some(fp) = it["input"]["file_path"].as_str() else { continue };
                let n = norm(fp);
                let Some(rest) = n.strip_prefix(&mem_prefix) else { continue };
                if rest.contains('/') {
                    continue;
                }
                // 원래 대소문자의 파일 이름
                let file_name = Path::new(fp).file_name().map(|x| x.to_string_lossy().into_owned()).unwrap_or_else(|| rest.to_string());
                let u = r.by_file.entry(file_name).or_default();
                let (count, last) = if write { (&mut u.writes, &mut u.last_write) } else { (&mut u.reads, &mut u.last_read) };
                *count += 1;
                if let Some(t) = &ts
                    && last.as_ref().is_none_or(|x| t > x)
                {
                    *last = Some(t.clone());
                }
            }
        }
    }
    let mut rep: Vec<Repeated> = said
        .into_values()
        .filter(|(_, ss, _)| ss.len() >= REPEAT_MIN_SESSIONS)
        .map(|(text, ss, last)| Repeated { text, sessions: ss.len(), last })
        .collect();
    rep.sort_by(|a, b| b.sessions.cmp(&a.sessions).then_with(|| b.last.cmp(&a.last)).then_with(|| a.text.cmp(&b.text)));
    rep.truncate(30);
    r.repeated = rep;
    r
}

/// 사용자가 직접 입력한 메시지에서 문장을 꺼내 센다.
/// 슬래시 명령, 명령 출력·시스템 알림 같은 `<태그>` 블록, 하위 에이전트 대화, 메타 메시지는 뺀다.
fn collect_prompt(line: &str, session: usize, said: &mut HashMap<String, (String, HashSet<usize>, Option<String>)>) {
    let Ok(v) = serde_json::from_str::<Value>(line) else { return };
    if v["type"] != "user" || v["isMeta"] == true || v["isSidechain"] == true {
        return;
    }
    let content = &v["message"]["content"];
    let text = match content {
        Value::String(t) => t.clone(),
        Value::Array(items) => items.iter().filter(|it| it["type"] == "text").filter_map(|it| it["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => return,
    };
    let t = text.trim_start();
    if t.starts_with('/') || t.starts_with('<') || t.starts_with('!') {
        return;
    }
    let ts = v["timestamp"].as_str().map(str::to_string);
    let mut seen_here = HashSet::new();
    for s in sentences(&text) {
        let key = normalize(s);
        if key.chars().filter(|c| c.is_alphabetic()).count() < 8 || !seen_here.insert(key.clone()) {
            continue;
        }
        let e = said.entry(key).or_insert_with(|| (s.to_string(), HashSet::new(), None));
        e.1.insert(session);
        if let Some(t) = &ts
            && e.2.as_ref().is_none_or(|x| t > x)
        {
            e.2 = Some(t.clone());
        }
    }
}

/// 줄과 문장 끝(`. ` `? ` `! ` `다. `)에서 나눈 조각. 너무 짧거나 긴 것은 빼고,
/// 산문 줄만 본다 (코드 블록·블록 주석·frontmatter 안 문장은 비교하지 않는다).
fn sentences(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for line in crate::markdown::Doc::new(text).prose() {
        let l = line.text.trim().trim_start_matches(['-', '*', '>', ' ']).trim();
        let mut start = 0;
        let bytes = l.as_bytes();
        for (i, c) in l.char_indices() {
            let end = i + c.len_utf8();
            if matches!(c, '.' | '?' | '!' | '。') && (end == l.len() || bytes.get(end) == Some(&b' ')) {
                out.push(l[start..end].trim());
                start = end;
            }
        }
        out.push(l[start..].trim());
    }
    out.into_iter().filter(|s| (10..=160).contains(&s.chars().count())).collect()
}

/// 비교용: 소문자, 공백 하나로, 끝 문장부호 제거.
pub fn normalize(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase().trim_end_matches(['.', '?', '!', '。', ' ']).to_string()
}

/// 줄 전체를 JSON으로 해석하지 않고 `"timestamp": "…"` 값만 꺼낸다 (콜론 앞뒤 공백 허용).
fn timestamp_of(line: &str) -> Option<String> {
    let i = line.find("\"timestamp\"")? + "\"timestamp\"".len();
    let rest = line[i..].trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// ISO 시각의 날짜 부분 (`2026-12-01`).
pub fn date(iso: &str) -> &str {
    iso.get(..10).unwrap_or(iso)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn counts_reads_and_writes_of_memory_files_only() {
        let tmp = std::env::temp_dir().join(format!("lorellin-usage-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let key = tmp.join("projects").join("C--proj");
        let mem = key.join("memory");
        fs::create_dir_all(&mem).unwrap();
        let m = mem.to_string_lossy().replace('\\', "\\\\");
        let tool = |ts: &str, name: &str, fp: &str| {
            format!(r#"{{"type":"assistant","timestamp":"{ts}","message":{{"content":[{{"type":"text","text":"x"}},{{"type":"tool_use","id":"t","name":"{name}","input":{{"file_path":"{fp}"}}}}]}}}}"#)
        };
        let sep = if cfg!(windows) { "\\\\" } else { "/" };
        let lines = [
            r#"{"type":"user","timestamp":"2026-11-01T09:00:00Z","message":{"content":"hi"}}"#.to_string(),
            tool("2026-11-01T09:01:00Z", "Read", &format!("{m}{sep}testing.md")),
            tool("2026-11-03T10:00:00Z", "Read", &format!("{m}{sep}testing.md")),
            tool("2026-11-02T10:00:00Z", "Edit", &format!("{m}{sep}role.md")),
            tool("2026-11-02T11:00:00Z", "Read", &format!("{m}{sep}sub{sep}x.md")),
            tool("2026-11-02T12:00:00Z", "Grep", &format!("{m}{sep}role.md")),
            tool("2026-11-02T13:00:00Z", "Read", "/elsewhere/memory/C--proj/note.md"),
            "not json but has tool_use memory C--proj".to_string(),
        ];
        fs::write(key.join("s1.jsonl"), lines.join("\n")).unwrap();
        fs::write(key.join("s2.jsonl"), tool("2026-11-05T00:00:00Z", "Read", &format!("{m}{sep}role.md"))).unwrap();

        let r = scan(&key, &mem);
        assert_eq!(r.sessions, 2);
        let t = &r.by_file["testing.md"];
        assert_eq!((t.reads, t.writes), (2, 0));
        assert_eq!(t.last_read.as_deref(), Some("2026-11-03T10:00:00Z"));
        let role = &r.by_file["role.md"];
        assert_eq!((role.reads, role.writes), (1, 1));
        assert_eq!(r.by_file.len(), 2, "subfolder, Grep and other paths ignored");
        assert_eq!(r.first.as_deref(), Some("2026-11-01T09:00:00Z"));
        assert_eq!(r.last.as_deref(), Some("2026-11-05T00:00:00Z"));
        assert_eq!(date("2026-11-05T00:00:00Z"), "2026-11-05");
        assert_eq!(timestamp_of(r#"{"timestamp" : "2026-01-02T00:00:00Z","x":1}"#).as_deref(), Some("2026-01-02T00:00:00Z"));
        assert_eq!(timestamp_of(r#"{"timestamp":5}"#), None);
        let _ = fs::remove_dir_all(&tmp);
    }

    /// 세션 로그 한 줄: `file_path`를 `name` 도구로 쓴 기록.
    fn tool_line(ts: &str, name: &str, file_path: &Path) -> String {
        serde_json::json!({
            "type": "assistant",
            "timestamp": ts,
            "message": {"content": [{"type": "tool_use", "id": "t", "name": name, "input": {"file_path": file_path}}]}
        })
        .to_string()
    }

    #[test]
    fn picked_memory_folder_still_scans_the_projects_transcripts() {
        let tmp = std::env::temp_dir().join(format!("lorellin-usage-picked-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let loc = Locations::at(&tmp);
        let work = tmp.join("work");
        fs::create_dir_all(&work).unwrap();
        let transcripts = loc.project_store(&work).transcripts_dir();
        fs::create_dir_all(&transcripts).unwrap();
        // 사용자가 직접 고른 메모 폴더: 프로젝트 저장소 밖, 이름에 "memory"도 없다.
        let picked = tmp.join("notes").join("picked");
        fs::create_dir_all(&picked).unwrap();
        // 고른 폴더의 상위(옛 코드가 대화 기록 폴더로 짐작하던 곳)에는 다른 기록을 둔다.
        fs::write(tmp.join("notes").join("decoy.jsonl"), tool_line("2026-11-09T00:00:00Z", "Read", &picked.join("decoy.md"))).unwrap();
        fs::write(transcripts.join("s1.jsonl"), tool_line("2026-11-01T00:00:00Z", "Read", &picked.join("role.md"))).unwrap();
        fs::write(transcripts.join("s2.jsonl"), tool_line("2026-11-02T00:00:00Z", "Edit", &picked.join("role.md"))).unwrap();

        let r = scan_project(&loc, &work, &picked);
        assert_eq!(r.sessions, 2);
        let role = &r.by_file["role.md"];
        assert_eq!((role.reads, role.writes), (1, 1));
        assert_eq!(r.by_file.len(), 1, "고른 폴더 옆의 미끼 기록은 훑지 않는다: {:?}", r.by_file);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn default_memory_folder_scans_its_project_store() {
        let tmp = std::env::temp_dir().join(format!("lorellin-usage-default-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let loc = Locations::at(&tmp);
        let work = tmp.join("work");
        fs::create_dir_all(&work).unwrap();
        let store = loc.project_store(&work);
        let mem = store.memory_dir();
        fs::create_dir_all(&mem).unwrap();
        fs::write(store.transcripts_dir().join("s1.jsonl"), tool_line("2026-11-01T00:00:00Z", "Read", &mem.join("testing.md"))).unwrap();

        let r = scan_project(&loc, &work, &mem);
        assert_eq!(r.sessions, 1);
        assert_eq!(r.by_file["testing.md"].reads, 1);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn finds_sentences_repeated_across_sessions() {
        let tmp = std::env::temp_dir().join(format!("lorellin-repeat-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let key = tmp.join("C--proj");
        let mem = key.join("memory");
        fs::create_dir_all(&mem).unwrap();
        let user = |ts: &str, text: &str| serde_json::json!({"type": "user", "timestamp": ts, "message": {"content": text}}).to_string();
        let arr = |text: &str| serde_json::json!({"type": "user", "message": {"content": [{"type": "text", "text": text}]}}).to_string();
        let sessions = [
            vec![user("2026-11-01T00:00:00Z", "로그인 버그 고쳐줘. 커밋 메시지는 한국어로 써줘."), user("2026-11-01T00:01:00Z", "커밋 메시지는 한국어로 써줘")],
            vec![arr("Run the tests before you commit.\n커밋 메시지는 한국어로 써줘!"), user("2026-11-02T00:00:00Z", "/review 커밋 메시지는 한국어로 써줘")],
            vec![
                user("2026-11-03T00:00:00Z", "  커밋 메시지는   한국어로 써줘."),
                user("2026-11-03T00:01:00Z", "run the tests before you commit"),
                serde_json::json!({"type": "user", "isSidechain": true, "message": {"content": "Run the tests before you commit."}}).to_string(),
                serde_json::json!({"type": "user", "message": {"content": [{"type": "tool_result", "content": "Run the tests before you commit."}]}}).to_string(),
                user("2026-11-03T00:02:00Z", "<command-name>/x</command-name> 커밋 메시지는 한국어로 써줘"),
            ],
        ];
        for (i, lines) in sessions.iter().enumerate() {
            fs::write(key.join(format!("s{i}.jsonl")), lines.join("\n")).unwrap();
        }
        let r = scan(&key, &mem);
        assert_eq!(r.repeated.len(), 1, "{:?}", r.repeated);
        assert_eq!(r.repeated[0].sessions, 3);
        assert_eq!(normalize(&r.repeated[0].text), "커밋 메시지는 한국어로 써줘");
        assert_eq!(r.repeated[0].last.as_deref(), Some("2026-11-03T00:00:00Z"));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn sentences_inside_block_comments_are_not_compared() {
        let tmp = std::env::temp_dir().join(format!("lorellin-repeat-comment-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let key = tmp.join("C--proj");
        let mem = key.join("memory");
        fs::create_dir_all(&mem).unwrap();
        let user = |text: &str| serde_json::json!({"type": "user", "message": {"content": text}}).to_string();
        let text = "이번 작업을 부탁해.\n<!--\n숨긴 문장은 세지 않아야 한다.\n-->\n```\n코드 안 문장도 세지 않는다.\n```";
        for i in 0..REPEAT_MIN_SESSIONS {
            fs::write(key.join(format!("s{i}.jsonl")), user(text)).unwrap();
        }
        let r = scan(&key, &mem);
        let texts: Vec<String> = r.repeated.iter().map(|x| normalize(&x.text)).collect();
        assert_eq!(texts, vec!["이번 작업을 부탁해".to_string()], "블록 주석·코드 안 문장은 비교하지 않는다");
        let _ = fs::remove_dir_all(&tmp);
    }
}
