//! 로컬 LLM 항목의 대화와 도구: 모델에게 대화를 보내고, 모델이 부른 도구(파일 찾기·읽기·고치기, 명령 실행)를 돌려 결과를 다시 보낸다.
//!
//! - 모델이 시키는 일은 믿지 않는다. 프로젝트 폴더 안의 파일을 읽는 것만 묻지 않고 하고, 파일을 고치거나 명령을 실행하거나 폴더 밖을 읽는
//!   것은 사용자가 허용해야 한다. "편집 자동 허용"이어도 `.git`·`.vscode`·`CLAUDE.md`처럼 다른 프로그램의 동작을 바꾸는 파일은 묻는다.
//! - 묻는 동안 파일이 바뀌었으면 고치지 않는다. 파일의 인코딩과 줄 끝은 그대로 둔다.
//! - Claude Code의 설정 폴더(`~/.claude`)는 허용을 받아도 고치지 않는다: 이 항목이 Claude Code의 사용에 영향을 주지 않게 한다.
//! - 대화는 `%APPDATA%\cypher\llm\chats\<번호>.json`에 저장한다. 항목을 닫거나 앱을 다시 켜도 이어서 할 수 있다.
//! - 대화가 컨텍스트를 채우면 앞부분을 요약으로 바꾼다. 화면에 보이는 기록은 그대로 둔다.

use crate::llm::{self, use_server, InUse, STOPPED};
use crate::rust_ide::{blocking, err, job, lock, CREATE_NO_WINDOW};
use cypher_core::llm::{self as core, Call, Events, Piece, Reply, Row};
use cypher_core::rust_ide::{plain_path, share_of, within};
use cypher_core::textfile;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::Read;
use std::net::{Shutdown, TcpStream};
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::ipc::Channel;

/// 요청 하나에 도구를 쓰는 횟수의 한도. 넘으면 멈추고 사용자에게 이어서 할지 맡긴다.
const MAX_ROUNDS: usize = 60;
/// 한 응답에서 받을 토큰의 한도(같은 말을 끝없이 되풀이하는 것을 막는다).
const MAX_OUTPUT: u64 = 16_384;
const LOOPED: &str = "같은 도구를 반복해서 호출해 중지했습니다. 요청을 바꾸거나 더 큰 모델을 사용해 보세요.";
const MAX_READ: u64 = 10 << 20;
const MAX_MESSAGE: usize = 200_000;
const COMMAND_WAIT: u64 = 120;
const COMMAND_WAIT_MAX: u64 = 600;

// ───────────────────────── 대화 ─────────────────────────

/// 화면에 보일 도구의 결과.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct View {
    /// 괄호 안에 보일 대상(파일, 명령, 찾는 글).
    title: String,
    /// 결과 한 줄("13줄", "종료 코드 1").
    note: String,
    /// 펼쳐 볼 글(명령 출력, 찾은 줄).
    #[serde(skip_serializing_if = "String::is_empty")]
    out: String,
    /// 바뀐 줄.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    rows: Vec<Row>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "lowercase")]
enum Entry {
    /// 사용자의 말. `extra`는 함께 넣은 파일의 내용(화면에는 이름만 보인다).
    User { text: String, #[serde(default, skip_serializing_if = "String::is_empty")] extra: String, #[serde(default, skip_serializing_if = "Vec::is_empty")] files: Vec<String> },
    Assistant { text: String, #[serde(default)] think: String, #[serde(default)] calls: Vec<Call> },
    Tool { id: String, name: String, ok: bool, text: String, #[serde(default)] view: View },
    /// 사용자가 `!`로 직접 실행한 명령.
    Shell { text: String, ok: bool, #[serde(default)] view: View },
    /// 화면에만 보이는 알림(중지, 요약, 오류).
    Note { text: String, #[serde(default)] bad: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    /// 고치거나 실행하기 전에 묻는다.
    Ask,
    /// 프로젝트 안의 편집은 묻지 않는다(명령 실행은 묻는다).
    Edit,
    /// 읽기만 한다.
    Plan,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Chat {
    version: u32,
    id: String,
    cwd: String,
    model: String,
    mode: Mode,
    think: bool,
    title: String,
    updated: u64,
    log: Vec<Entry>,
    /// 모델에게 보내는 대화의 시작. 그 앞은 `summary`로 바뀌었다.
    start: usize,
    summary: String,
    /// 다시 묻지 않기로 한 명령.
    allowed: Vec<String>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn is_chat_id(id: &str) -> bool {
    (4..=40).contains(&id.len()) && id.starts_with('c') && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

fn chats_dir() -> Result<PathBuf, String> {
    let dir = llm::user_dir()?.join("chats");
    fs::create_dir_all(&dir).map_err(err)?;
    Ok(dir)
}

fn chat_path(id: &str) -> Result<PathBuf, String> {
    if !is_chat_id(id) {
        return Err("대화 번호가 올바르지 않습니다.".into());
    }
    Ok(chats_dir()?.join(format!("{id}.json")))
}

fn new_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    let random = std::collections::hash_map::RandomState::new().build_hasher().finish();
    format!("c{:x}{:08x}", now(), random as u32)
}

impl Chat {
    /// 도구를 돌리던 중에 앱이 꺼졌으면 답이 없는 호출이 남는다. 짝이 없으면 다음 요청을 서버가 받지 않으므로 채운다.
    fn mend(&mut self) {
        let Some(at) = self.log.iter().rposition(|entry| matches!(entry, Entry::Assistant { .. })) else { return };
        let Entry::Assistant { calls, .. } = &self.log[at] else { return };
        let done: Vec<&String> = self.log[at..].iter().filter_map(|entry| match entry { Entry::Tool { id, .. } => Some(id), _ => None }).collect();
        let missing: Vec<Call> = calls.iter().filter(|call| !done.contains(&&call.id)).cloned().collect();
        let end = at + 1 + self.log[at + 1..].iter().take_while(|entry| matches!(entry, Entry::Tool { .. })).count();
        let entries = missing.into_iter().map(|call| Entry::Tool { id: call.id, name: call.name, ok: false, text: "앱이 꺼져 끝났는지 알 수 없습니다. 파일을 고치거나 명령을 실행하던 중이었으면 먼저 확인하세요.".into(), view: View { note: "앱이 종료되어 완료 여부를 알 수 없음".into(), ..View::default() } });
        self.log.splice(end..end, entries.collect::<Vec<_>>());
    }

    fn save(&self) -> Result<(), String> {
        crate::memo::write_safely(&chat_path(&self.id)?, &serde_json::to_vec(self).map_err(err)?)
    }

    /// 마지막 사용자의 말.
    fn last_request(&self) -> String {
        self.log.iter().rev().find_map(|entry| match entry { Entry::User { text, .. } => Some(text.clone()), _ => None }).unwrap_or_default()
    }

    /// 모델에게 보낼 대화(첫머리의 지시는 빼고). `brief`면 요약을 부탁할 때처럼 도구의 결과를 짧게 줄인다.
    fn messages(&self, brief: bool) -> Vec<Value> {
        let mut out: Vec<Value> = Vec::new();
        // 사용자의 말이 잇따르면 하나로 합친다: 번갈아 나오지 않으면 받지 않는 모델이 있다.
        let user = |out: &mut Vec<Value>, text: &str| match out.last_mut() {
            Some(last) if last["role"] == "user" => last["content"] = json!(format!("{}\n\n{text}", last["content"].as_str().unwrap_or(""))),
            _ => out.push(json!({ "role": "user", "content": text })),
        };
        if !self.summary.is_empty() {
            user(&mut out, &self.summary);
        }
        let short = |text: &str| if brief { core::middle_cut(text, 600) } else { text.to_string() };
        let from = self.start.min(self.log.len());
        // 생각은 지금 요청을 처리하는 동안의 것만 돌려준다.
        let current = self.log.iter().rposition(|entry| matches!(entry, Entry::User { .. })).unwrap_or(0);
        for (at, entry) in self.log.iter().enumerate().skip(from) {
            match entry {
                Entry::User { text, extra, .. } => user(&mut out, &if extra.is_empty() { text.clone() } else { format!("{text}\n\n{}", short(extra)) }),
                Entry::Shell { text, .. } => user(&mut out, &short(text)),
                Entry::Assistant { text, think, calls } => {
                    let mut message = json!({ "role": "assistant", "content": text });
                    if at > current && !brief && !think.is_empty() {
                        message["reasoning_content"] = json!(think);
                    }
                    if !calls.is_empty() {
                        message["tool_calls"] = calls
                            .iter()
                            .map(|call| {
                                // 올바르지 않은 인자를 그대로 돌려보내면 서버가 요청을 통째로 거절한다.
                                let good = serde_json::from_str::<Value>(&call.arguments).is_ok_and(|value| value.is_object());
                                let arguments = if !good { "{}".to_string() } else if brief && call.arguments.len() > 1500 { json!({ "note": core::clip(&call.arguments, 400) }).to_string() } else { call.arguments.clone() };
                                json!({ "id": call.id, "type": "function", "function": { "name": call.name, "arguments": arguments } })
                            })
                            .collect();
                    }
                    out.push(message);
                }
                Entry::Tool { id, text, .. } => out.push(json!({ "role": "tool", "tool_call_id": id, "content": short(text) })),
                Entry::Note { .. } => {}
            }
        }
        // 요약 바로 뒤가 모델의 말이면 문제없지만, 맨 앞이 도구의 결과인 채로 시작할 수는 없다.
        while out.first().is_some_and(|message| message["role"] == "tool") {
            out.remove(0);
        }
        out
    }
}

/// 화면에 보낼 모양: 모델에게만 필요한 것(파일 내용)은 뺀다.
fn shown(entry: &Entry) -> Value {
    match entry {
        Entry::User { text, files, .. } => json!({ "role": "user", "text": text, "files": files }),
        Entry::Assistant { text, think, calls } => json!({ "role": "assistant", "text": text, "think": think, "calls": calls.len() }),
        Entry::Tool { id, name, ok, view, .. } => json!({ "role": "tool", "id": id, "name": name, "ok": ok, "view": view }),
        Entry::Shell { ok, view, .. } => json!({ "role": "shell", "ok": ok, "view": view }),
        Entry::Note { text, bad } => json!({ "role": "note", "text": text, "bad": bad }),
    }
}

/// 열려 있는 대화 하나.
struct Live {
    id: String,
    /// 프로젝트 폴더(정규화한 것).
    root: PathBuf,
    chat: Mutex<Chat>,
    /// 화면(항목)의 표와 소식을 보낼 곳.
    seat: Mutex<(String, Option<Channel<Value>>)>,
    running: AtomicBool,
    stop: AtomicBool,
    /// 항목을 닫았다: 새 요청을 시작하지 않는다.
    closed: AtomicBool,
    hold: Mutex<Option<TcpStream>>,
    job: Mutex<Option<Arc<job::Job>>>,
    answer: Mutex<Option<(String, mpsc::Sender<String>)>>,
    now: Mutex<Now>,
}

/// 지금 하고 있는 일(화면을 다시 그릴 때 돌려준다).
#[derive(Default, Clone, Serialize)]
struct Now {
    status: String,
    text: String,
    think: String,
    asking: Option<Value>,
    /// 쓴 컨텍스트, 그때의 기록 길이, 컨텍스트 크기.
    used: u64,
    #[serde(skip)]
    counted: usize,
    context: u64,
}

static LIVES: LazyLock<Mutex<HashMap<String, Arc<Live>>>> = LazyLock::new(Default::default);

fn live(id: &str) -> Result<Arc<Live>, String> {
    lock(&LIVES).get(id).cloned().ok_or_else(|| "대화가 열려 있지 않습니다.".to_string())
}

impl Live {
    fn tell(&self, news: Value) {
        if let Some(channel) = &lock(&self.seat).1 {
            let _ = channel.send(news);
        }
    }

    fn status(&self, text: &str) {
        lock(&self.now).status = text.to_string();
        self.tell(json!({ "type": "status", "text": text }));
    }

    /// 기록에 하나 더하고 저장한 뒤 화면에 알린다.
    fn push(&self, entry: Entry) {
        let news = json!({ "type": "entry", "entry": shown(&entry) });
        let saved = {
            let mut chat = lock(&self.chat);
            chat.log.push(entry);
            chat.updated = now();
            chat.save()
        };
        self.tell(news);
        if let Err(e) = saved {
            crate::log(&format!("로컬 LLM 대화를 저장하지 못했습니다: {e}"));
        }
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    fn halt(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(stream) = lock(&self.hold).as_ref() {
            let _ = stream.shutdown(Shutdown::Both);
        }
        if let Some(job) = lock(&self.job).as_ref() {
            job.kill();
        }
    }
}

// ───────────────────────── 경로 ─────────────────────────

/// 다른 프로그램이 스스로 읽어 실행하거나 지시로 삼는 것: 편집 자동 허용이어도 고치기 전에 묻는다.
const GUARDED_FOLDERS: &[&str] = &[".git", ".githooks", ".husky", ".claude", ".cursor", ".vscode", ".idea", ".zed", ".devcontainer", ".cargo", ".mvn"];
const GUARDED_FILES: &[&str] = &[
    "claude.md", "claude.local.md", "agents.md", "agents.override.md", "gemini.md", ".mcp.json", ".gitconfig", ".gitattributes", ".gitmodules", ".envrc", ".npmrc", ".yarnrc", ".yarnrc.yml", ".pnpmfile.cjs",
    ".pre-commit-config.yaml",
];

/// 도구가 다룰 파일의 자리.
#[derive(Debug)]
struct Place {
    path: PathBuf,
    /// 모델이 적은 글. 쓰기 직전에 자리를 다시 풀어 볼 때 쓴다.
    given: String,
    /// 링크를 따라가기 전의 자리.
    wanted: PathBuf,
    /// 화면과 모델에게 보일 이름(안쪽이면 프로젝트 기준).
    name: String,
    inside: bool,
    /// 다른 프로그램의 동작을 바꾸는 파일(git 훅, 편집기 작업, Claude Code의 지침 등): 자동으로 고치지 않는다.
    guarded: bool,
}

/// `path`까지 가는 길에 공유 폴더나 장치를 가리키는 링크가 있으면 오류. 링크를 따라가지 않고 가리키는 곳만 읽는다
/// (따라가면 그것만으로 그 서버에 접속해 로그인 정보가 넘어갈 수 있다).
fn stays_local(root: &Path, path: &Path, left: usize) -> Result<(), String> {
    let home = share_of(&root.to_string_lossy());
    let mut at = PathBuf::new();
    let mut parts = path.components();
    while let Some(part) = parts.next() {
        at.push(part);
        if !matches!(part, Component::Normal(_)) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&at) else { return Ok(()) }; // 여기부터는 없는 자리다.
        if !meta.file_type().is_symlink() {
            continue;
        }
        let target = fs::read_link(&at).map_err(|e| format!("링크를 읽지 못했습니다: {e}"))?;
        // 폴더에 연결한 이 PC의 디스크(`\\?\Volume{…}`)는 괜찮다.
        if left == 0 || share_of(&target.to_string_lossy()).is_some_and(|share| home.as_deref() != Some(&share) && !share.starts_with("?\\volume{")) {
            return Err("공유 폴더나 장치를 가리키는 링크는 쓸 수 없습니다.".into());
        }
        let mut next = at.parent().unwrap_or(root).join(target); // 절대 경로면 그 경로가 된다.
        next.extend(parts);
        let mut plain = PathBuf::new();
        for part in next.components() {
            match part {
                Component::ParentDir => { plain.pop(); }
                Component::CurDir => {}
                part => plain.push(part),
            }
        }
        return stays_local(root, &plain, left - 1);
    }
    Ok(())
}

/// 모델이 적은 경로를 푼다. 실제 자리(링크를 따라간 곳)로 안팎을 가린다. `root`는 정규화한 것.
fn place(root: &Path, given: &str) -> Result<Place, String> {
    let given = given.trim().trim_matches(['"', '\'', '`']).trim();
    let original = given.to_string();
    if given.is_empty() {
        return Err("path가 비어 있습니다.".into());
    }
    // 공유 폴더의 경로는 보기만 해도 그 서버에 접속한다(로그인 정보가 넘어갈 수 있다). 디스크를 건드리기 전에 거른다.
    if share_of(given).is_some_and(|share| share_of(&root.to_string_lossy()).as_deref() != Some(&share)) {
        return Err("공유 폴더나 장치의 경로는 쓸 수 없습니다.".into());
    }
    let given = given.replace('/', "\\");
    let path = Path::new(&given);
    let absolute = path.is_absolute();
    let mut wanted = if absolute { PathBuf::new() } else { root.to_path_buf() };
    for part in path.components() {
        match part {
            Component::Prefix(prefix) if absolute => wanted.push(prefix.as_os_str()),
            Component::Prefix(_) => return Err("드라이브의 현재 폴더 기준 경로는 쓸 수 없습니다.".into()),
            // `/src/a.js`처럼 앞에 `/`를 붙인 것은 프로젝트 기준으로 본다.
            Component::RootDir => if absolute { wanted.push("\\") },
            Component::CurDir => {}
            Component::ParentDir => {
                if !wanted.pop() {
                    return Err("경로가 올바르지 않습니다.".into());
                }
            }
            Component::Normal(name) => {
                let name = name.to_string_lossy();
                if !core::is_plain_name(&name) {
                    return Err(format!("쓸 수 없는 이름입니다: {name}"));
                }
                wanted.push(&*name);
            }
        }
    }
    stays_local(root, &wanted, 40)?;
    // 아직 없는 파일이면 있는 폴더까지만 정규화하고 나머지를 붙인다.
    let mut rest = Vec::new();
    let mut base = wanted.as_path();
    let real = loop {
        match fs::canonicalize(base) {
            Ok(real) => break real,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // 끊어진 링크: 쓰면 링크가 가리키는 곳에 파일이 생긴다.
                if fs::symlink_metadata(base).is_ok() {
                    return Err(format!("가리키는 곳이 없는 링크입니다: {given}"));
                }
                rest.push(base.file_name().ok_or("경로가 올바르지 않습니다.")?);
                base = base.parent().ok_or("경로가 올바르지 않습니다.")?;
            }
            Err(e) => return Err(format!("{given}: {e}")),
        }
    };
    let path = rest.iter().rev().fold(real, |path, name| path.join(name));
    let inside = within(root, &path);
    let plain = plain_path(&path.to_string_lossy());
    let name = if inside {
        let name = path.strip_prefix(root).map(|rest| rest.to_string_lossy().replace('\\', "/")).unwrap_or_else(|_| plain.clone());
        if name.is_empty() { ".".into() } else { name }
    } else {
        plain
    };
    let parts: Vec<String> = name.to_lowercase().split(['/', '\\']).map(str::to_string).collect();
    let guarded = parts.iter().any(|part| GUARDED_FOLDERS.contains(&part.as_str())) || parts.last().is_some_and(|last| GUARDED_FILES.contains(&last.as_str()));
    Ok(Place { path, given: original, wanted, name, inside, guarded })
}

/// Claude Code의 설정(`~/.claude`, `~/.claude.json`, `CLAUDE_CONFIG_DIR`로 옮긴 폴더)인지. 허용을 받아도 고치지 않는다.
fn is_claude_home(path: &Path) -> bool {
    let user = std::env::var_os("USERPROFILE").map(PathBuf::from);
    let folders = [crate::extras::claude_home(), user.as_ref().map(|home| home.join(".claude"))];
    // 그 폴더 자체가 다른 곳을 가리키는 링크일 수 있어, 적힌 자리와 실제 자리를 모두 본다.
    let real = |path: &Path| fs::canonicalize(path).ok();
    let in_settings = folders.iter().flatten().any(|dir| within(dir, path) || real(dir).is_some_and(|dir| within(&dir, path)));
    let homes = user.iter().filter_map(|home| real(home)).chain(user.clone());
    // 파일 하나씩 다른 폴더로 링크해 두기도 한다(dotfiles).
    let linked = || {
        let files = folders.iter().flatten().flat_map(|dir| ["settings.json", "settings.local.json", "CLAUDE.md", ".credentials.json", ".claude.json"].map(|name| dir.join(name)));
        files.chain(user.as_ref().map(|home| home.join(".claude.json"))).any(|file| real(&file).is_some_and(|file| within(&file, path)))
    };
    in_settings
        || linked()
        || path.file_name().is_some_and(|name| name.to_string_lossy().to_lowercase().starts_with(".claude.json"))
            && homes.into_iter().any(|home| path.parent().is_some_and(|dir| within(&home, dir) && within(dir, &home)))
}

// ───────────────────────── 도구 ─────────────────────────

/// 도구의 결과: 모델에게 줄 글과 화면에 보일 것.
struct Outcome {
    ok: bool,
    text: String,
    view: View,
}

/// 모델이 부른 도구를 읽은 것. 실행하기 전에 물을지 여기서 정한다.
enum Work {
    List { pattern: String },
    Search { pattern: String, glob: String },
    Read { place: Place, offset: usize, limit: usize },
    /// 파일을 바꾼다. `before`는 읽어 둔 원래 내용(새 파일이면 None).
    /// `mixed`면 섞여 있던 줄 끝이 하나로 맞춰진다. `warn`은 허용을 물을 때 함께 보일 주의.
    Change { place: Place, before: Option<Vec<u8>>, after: Vec<u8>, rows: Vec<Row>, fresh: bool, mixed: bool, warn: String },
    Run { command: String, wait: u64 },
}

/// 도구를 돌리지 않는 까닭.
enum Halt {
    /// 모델에게 알리고 계속한다.
    Say(String),
    /// 사용자가 거절했다.
    Declined,
    /// 사용자가 멈췄다.
    Stopped,
}

impl From<String> for Halt {
    fn from(text: String) -> Halt {
        Halt::Say(text)
    }
}

const READ_ONLY: &str = "지금은 읽기만 하는 모드입니다. 고칠 내용을 답으로 알려 주세요.";

/// 줄 끝(`\r\n`, `\n`, `\r`)이 섞인 파일인지. 고치면 하나로 맞춰진다. UTF-16은 보지 않는다.
fn mixed_ends(bytes: &[u8]) -> bool {
    let count = |end: u8| bytes.iter().filter(|b| **b == end).count();
    let pairs = bytes.windows(2).filter(|pair| *pair == b"\r\n").count();
    [pairs, count(b'\n') - pairs, count(b'\r') - pairs].iter().filter(|n| **n > 0).count() > 1
}

/// 도구를 돌리기 전에 물어야 하는지.
enum Permit {
    Free,
    /// 물어야 한다. 값은 "다시 묻지 않기"로 고를 수 있는 것("edit", "command", 없으면 빈 글).
    Ask(&'static str),
}

fn read_text(place: &Place) -> Result<(Vec<u8>, textfile::Decoded), String> {
    let meta = fs::metadata(&place.path).map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { format!("파일이 없습니다: {}. list_files로 찾아보세요.", place.name) } else { format!("{}: {e}", place.name) })?;
    if meta.is_dir() {
        return Err(format!("{}은(는) 폴더입니다. list_files를 쓰세요.", place.name));
    }
    if meta.len() > MAX_READ {
        return Err(format!("파일이 너무 큽니다({}MB). search로 필요한 줄만 찾으세요.", meta.len() >> 20));
    }
    let bytes = fs::read(&place.path).map_err(|e| format!("{}: {e}", place.name))?;
    let text = textfile::decode(&bytes)?;
    Ok((bytes, text))
}

/// 모델이 부른 도구와 인자를 읽고 할 일을 정한다. 파일을 고치는 일은 고친 뒤의 내용까지 만들어 둔다.
/// `gate`는 고칠 파일을 읽기 전에 불린다: 읽은 결과("찾지 못했습니다" 따위)만으로도 내용을 알 수 있으므로, 폴더 밖이면 여기서 먼저 묻는다.
fn plan(root: &Path, call: &Call, gate: &mut dyn FnMut(&Place) -> Result<(), Halt>) -> Result<Work, Halt> {
    let given: Value = serde_json::from_str(if call.arguments.trim().is_empty() { "{}" } else { &call.arguments }).map_err(|_| "도구의 인자가 올바른 JSON이 아닙니다. 다시 적으세요.".to_string())?;
    let text = |key: &str| given[key].as_str().map(str::to_string);
    let must = |key: &str| text(key).ok_or_else(|| format!("{key}가 빠졌습니다."));
    // 작은 모델은 수를 글로 적기도 한다.
    let number = |key: &str| given[key].as_u64().or_else(|| given[key].as_str().and_then(|n| n.trim().parse().ok()));
    let mut target = |path: String| -> Result<Place, Halt> {
        let place = place(root, &path)?;
        if is_claude_home(&place.path) || is_claude_home(&place.wanted) {
            return Err(Halt::Say("Claude Code의 설정은 이 도구로 고치지 않습니다.".into()));
        }
        gate(&place)?;
        Ok(place)
    };
    let change = |place: Place, before: Option<(Vec<u8>, textfile::Decoded)>, after: String| -> Result<Work, String> {
        let (old, encoding, eol) = match &before {
            Some((_, old)) if old.lossy => return Err(format!("{}에 읽지 못한 글자가 있어 고치지 않습니다.", place.name)),
            Some((_, old)) => (old.text.as_str(), old.encoding, old.eol),
            None => ("", textfile::UTF8, textfile::LF),
        };
        // 쓸 때와 똑같이 줄 끝을 맞춘 글로 견준다: 홀로 선 `\r`은 파일에서 줄 바꿈이 되는데 화면에는 한 줄로 보인다.
        let after = after.replace("\r\n", "\n").replace('\r', "\n");
        let mut rows = core::changes(old, &after, 100);
        let mut hidden = false;
        for row in &mut rows {
            let (text, found) = core::reveal(&row.text);
            hidden |= found && row.mark == '+';
            row.text = text;
        }
        let bytes = textfile::encode(&after, encoding, eol)?;
        let fresh = before.is_none();
        let mixed = before.as_ref().is_some_and(|(bytes, _)| encoding != textfile::UTF16_LE && encoding != textfile::UTF16_BE && mixed_ends(bytes));
        let warn = [
            if !place.inside { "프로젝트 폴더 밖의 파일입니다." } else if place.guarded { "다른 프로그램의 동작을 바꿀 수 있는 파일입니다." } else { "" },
            if hidden { "보이지 않는 글자가 들어 있습니다(‹U+…›)." } else { "" },
            if mixed { "줄 끝이 섞인 파일이라 하나로 맞춰집니다." } else { "" },
            if rows.is_empty() { "파일 끝의 줄 바꿈만 바뀝니다." } else { "" },
        ];
        let warn = warn.into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" ");
        Ok(Work::Change { place, before: before.map(|(bytes, _)| bytes), after: bytes, rows, fresh, mixed, warn })
    };
    match call.name.as_str() {
        "list_files" => Ok(Work::List { pattern: text("pattern").unwrap_or_default() }),
        "search" => Ok(Work::Search { pattern: must("pattern")?, glob: text("glob").unwrap_or_default() }),
        "read_file" => Ok(Work::Read { place: place(root, &must("path")?)?, offset: number("offset").unwrap_or(1) as usize, limit: number("limit").unwrap_or(2000).max(1) as usize }),
        "edit_file" => {
            let place = target(must("path")?)?;
            let old = read_text(&place)?;
            let after = core::apply_edit(&old.1.text, &must("old_text")?, &must("new_text")?)?;
            Ok(change(place, Some(old), after)?)
        }
        "write_file" => {
            let place = target(must("path")?)?;
            let content = must("content")?;
            let old = if place.path.exists() { Some(read_text(&place)?) } else { None };
            if old.as_ref().is_some_and(|(_, old)| old.text == content.replace("\r\n", "\n")) {
                return Err(Halt::Say("파일이 이미 그 내용입니다.".into()));
            }
            Ok(change(place, old, content)?)
        }
        "run_command" => {
            let command = core::tidy_command(&must("command")?)?;
            Ok(Work::Run { command, wait: number("timeout_seconds").unwrap_or(COMMAND_WAIT).clamp(1, COMMAND_WAIT_MAX) })
        }
        other => Err(Halt::Say(format!("없는 도구입니다: {other}"))),
    }
}

/// 허용을 받은 뒤 쓰거나 읽기 직전에: 그 자리가 물을 때와 같은 곳인지. 그사이 폴더가 다른 곳을 가리키는 링크로 바뀌었을 수 있다.
fn still_there(root: &Path, asked: &Place) -> Result<(), String> {
    let now = place(root, &asked.given)?;
    if now.path == asked.path && now.inside == asked.inside && now.guarded == asked.guarded { Ok(()) } else { Err(format!("{}이(가) 가리키는 곳이 그사이 바뀌었습니다.", asked.name)) }
}

fn permit(work: &Work, mode: Mode, allowed: &[String]) -> Result<Permit, String> {
    match work {
        Work::List { .. } | Work::Search { .. } => Ok(Permit::Free),
        Work::Read { place, .. } => Ok(if place.inside { Permit::Free } else { Permit::Ask("") }),
        Work::Change { .. } | Work::Run { .. } if mode == Mode::Plan => Err(READ_ONLY.into()),
        Work::Change { place, .. } if !place.inside || place.guarded => Ok(Permit::Ask("")),
        Work::Change { .. } => Ok(if mode == Mode::Edit { Permit::Free } else { Permit::Ask("edit") }),
        Work::Run { command, .. } => Ok(if allowed.contains(command) { Permit::Free } else { Permit::Ask("command") }),
    }
}

fn title_of(work: &Work) -> String {
    match work {
        Work::List { pattern } => if pattern.is_empty() { "모두".into() } else { pattern.clone() },
        Work::Search { pattern, glob } => if glob.is_empty() { pattern.clone() } else { format!("{pattern}, {glob}") },
        Work::Read { place, .. } | Work::Change { place, .. } => core::reveal(&place.name).0,
        Work::Run { command, .. } => command.clone(),
    }
}

/// 모델에게 줄 글을 `tokens` 토큰쯤으로 줄인다.
fn cap(text: &str, tokens: u64) -> String {
    let size = core::estimate_tokens(text).max(1);
    if size <= tokens {
        return text.to_string();
    }
    core::middle_cut(text, (text.chars().count() as u64 * tokens / size) as usize)
}

/// 도구를 돌린다. `budget`은 결과로 쓸 수 있는 토큰 수.
fn perform(live: &Live, work: Work, budget: u64) -> Outcome {
    let root = &live.root;
    let title = title_of(&work);
    let result = (|| -> Result<Outcome, String> {
        match work {
            Work::List { pattern } => {
                let pattern = core::glob(&pattern)?;
                let files: Vec<String> = crate::code::tool_files(root, |path| pattern.is_match(path));
                let count = files.len();
                let mut text = files.iter().take(1000).cloned().collect::<Vec<_>>().join("\n");
                if count > 1000 {
                    text.push_str(&format!("\n(모두 {count}개 중 1000개. 글롭으로 좁히세요)"));
                }
                let text = if count == 0 { "맞는 파일이 없습니다.".into() } else { cap(&text, budget) };
                Ok(Outcome { ok: true, view: View { note: format!("파일 {count}개"), out: core::clip(&text, 4000), ..View::default() }, text })
            }
            Work::Search { pattern, glob } => {
                let regex = cypher_core::code::search_pattern(&pattern, false, false, true)?;
                let glob = if glob.trim().is_empty() { None } else { Some(core::glob(&glob)?) };
                let (hits, more) = crate::code::tool_search(root, &regex, glob.as_ref(), 300);
                let mut text: String = hits.iter().map(|(file, line, text)| format!("{file}:{line}: {}\n", text.trim_end())).collect();
                if more {
                    text.push_str("(더 있습니다. 찾는 글이나 글롭을 좁히세요)\n");
                }
                let text = if hits.is_empty() { "찾은 것이 없습니다.".into() } else { cap(&text, budget) };
                Ok(Outcome { ok: true, view: View { note: format!("{}{}줄", hits.len(), if more { "+" } else { "" }), out: core::clip(&text, 4000), ..View::default() }, text })
            }
            Work::Read { place, offset, limit } => {
                still_there(root, &place)?;
                let (_, file) = read_text(&place)?;
                let text = core::numbered(&file.text, offset, limit, (budget * 2) as usize);
                let text = cap(&text, budget);
                let lines = text.lines().filter(|line| line.split_once('\t').is_some_and(|(n, _)| n.bytes().all(|b| b.is_ascii_digit()))).count();
                Ok(Outcome { ok: true, view: View { note: format!("{lines}줄"), ..View::default() }, text })
            }
            Work::Change { place, before, after, rows, fresh, mixed, .. } => {
                still_there(root, &place)?;
                // 묻는 동안 다른 곳에서 바뀌었으면 덮지 않는다.
                let same = match &before {
                    Some(before) => fs::read(&place.path).is_ok_and(|now| now == *before),
                    None => !place.path.exists(),
                };
                if !same {
                    return Err(format!("{}이(가) 그사이 바뀌었습니다. 다시 읽고 고치세요.", place.name));
                }
                if let Some(dir) = place.path.parent() {
                    fs::create_dir_all(dir).map_err(err)?;
                    still_there(root, &place)?;
                }
                crate::memo::write_safely(&place.path, &after).map_err(|e| format!("{}을(를) 쓰지 못했습니다: {e}", place.name))?;
                let (plus, minus) = (rows.iter().filter(|row| row.mark == '+').count(), rows.iter().filter(|row| row.mark == '-').count());
                let note = if fresh { format!("새 파일, {plus}줄") } else { format!("{plus}줄 추가, {minus}줄 삭제{}", if mixed { ", 줄 끝을 하나로 맞춤" } else { "" }) };
                Ok(Outcome { ok: true, text: format!("{}을(를) {}. {note}", place.name, if fresh { "만들었습니다" } else { "수정했습니다" }), view: View { note, rows, ..View::default() } })
            }
            Work::Run { command, wait } => {
                let done = run_command(live, &command, wait, false)?;
                let text = cap(&done.output, budget);
                Ok(Outcome { ok: done.ok, view: View { note: done.note.clone(), out: core::middle_cut(&done.output, 6000), ..View::default() }, text: format!("{}\n{}", done.note, if text.trim().is_empty() { "(출력 없음)" } else { &text }) })
            }
        }
    })();
    let mut outcome = result.unwrap_or_else(|e| Outcome { ok: false, view: View { note: e.clone(), ..View::default() }, text: format!("오류: {e}") });
    outcome.view.title = title;
    outcome
}

struct Ran {
    ok: bool,
    note: String,
    output: String,
}

/// 명령 출력을 모으는 곳: 앞부분과 뒷부분만 남긴다.
#[derive(Default)]
struct Kept {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    dropped: bool,
}

impl Kept {
    const HEAD: usize = 64 << 10;
    const TAIL: usize = 192 << 10;

    fn add(&mut self, bytes: &[u8]) {
        let room = Self::HEAD.saturating_sub(self.head.len()).min(bytes.len());
        self.head.extend_from_slice(&bytes[..room]);
        self.tail.extend(&bytes[room..]);
        if self.tail.len() > Self::TAIL {
            self.tail.drain(..self.tail.len() - Self::TAIL);
            self.dropped = true;
        }
    }

    fn text(&self) -> String {
        let read = |bytes: &[u8]| match textfile::decode(bytes) {
            Ok(decoded) => decoded.text,
            Err(_) => String::from_utf8_lossy(bytes).into_owned(),
        };
        let tail: Vec<u8> = self.tail.iter().copied().collect();
        if self.dropped {
            return core::plain_output(&format!("{}\n… (가운데 줄임) …\n{}", read(&self.head), read(&tail)));
        }
        core::plain_output(&read(&[self.head.as_slice(), &tail].concat()))
    }
}

/// PowerShell로 명령 하나를 프로젝트 폴더에서 돌린다. `mine`은 사용자가 직접 적은 명령. 창은 뜨지 않고 입력은 받지 않는다. 끝나거나 멈추면 그 명령이 띄운 프로그램도 모두 끝낸다.
fn run_command(live: &Live, command: &str, wait: u64, mine: bool) -> Result<Ran, String> {
    let script = crate::commands::run_script(command, true);
    let mut shell = Command::new(crate::commands::plain_shell());
    // 앱이 물려받은 세션 표시는 넘기지 않는다. 로그인 정보는 사용자가 직접 적은 명령에만 넘긴다.
    for (name, _) in std::env::vars_os() {
        let upper = name.to_string_lossy().to_uppercase();
        let secret = upper.starts_with("ANTHROPIC_") || upper == "CLAUDE_CODE_OAUTH_TOKEN";
        if if secret { !mine } else { ["CLAUDE_CODE_", "CLAUDECODE", "CYPHER_"].iter().any(|head| upper.starts_with(head)) } {
            shell.env_remove(name);
        }
    }
    let mut child = shell
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-OutputFormat", "Text", "-EncodedCommand", &cypher_core::ssh::encoded_command(&format!("$ProgressPreference = 'SilentlyContinue'; {script}"))])
        .current_dir(plain_path(&live.root.to_string_lossy()))
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("PowerShell을 시작하지 못했습니다: {e}"))?;
    let job = job::Job::holding(&child).map(Arc::new);
    *lock(&live.job) = job.clone();
    let kept: Arc<Mutex<Kept>> = Arc::default();
    let (closed, ended) = mpsc::channel::<()>();
    let pipes: [Option<Box<dyn Read + Send>>; 2] = [child.stdout.take().map(|pipe| Box::new(pipe) as _), child.stderr.take().map(|pipe| Box::new(pipe) as _)];
    for mut pipe in pipes.into_iter().flatten() {
        let (kept, closed) = (kept.clone(), closed.clone());
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            while let Ok(read) = pipe.read(&mut buf) {
                if read == 0 {
                    break;
                }
                lock(&kept).add(&buf[..read]);
            }
            drop(closed);
        });
    }
    drop(closed);
    let began = Instant::now();
    let mut told = Instant::now();
    let mut size = 0;
    let status = loop {
        if let Some(status) = child.try_wait().map_err(err)? {
            break Some(status);
        }
        if live.stopped() || began.elapsed() > Duration::from_secs(wait) {
            break None;
        }
        // 도는 동안의 출력 끝부분을 화면에 보인다.
        if told.elapsed() > Duration::from_millis(400) {
            told = Instant::now();
            let kept = lock(&kept);
            let now = kept.head.len() + kept.tail.len();
            if std::mem::replace(&mut size, now) != now {
                let text = kept.text();
                drop(kept);
                let lines: Vec<&str> = text.trim_end().lines().collect();
                live.tell(json!({ "type": "out", "text": lines[lines.len().saturating_sub(5)..].join("\n"), "lines": lines.len() }));
            }
        }
        std::thread::sleep(Duration::from_millis(30));
    };
    if status.is_some() {
        // 남은 출력을 마저 읽는다. 뒤에 남은 프로그램이 출력을 쥐고 있으면 기다리지 않는다.
        let _ = ended.recv_timeout(Duration::from_millis(1500));
    }
    match &job {
        Some(job) => job.kill(),
        // 묶지 못했으면 아직 도는 것만 나무를 따라 끝낸다(끝난 번호는 다른 프로그램이 다시 쓸 수 있다).
        None if status.is_none() => crate::rust_ide::kill_tree(child.id()),
        None => {}
    }
    let _ = child.kill();
    let _ = child.wait();
    *lock(&live.job) = None;
    let output = lock(&kept).text().trim_end().to_string();
    Ok(match status {
        _ if live.stopped() => Ran { ok: false, note: "사용자가 중지했습니다".into(), output },
        Some(status) => Ran { ok: status.success(), note: format!("종료 코드 {}", status.code().unwrap_or(-1)), output },
        None => Ran { ok: false, note: format!("{wait}초 안에 끝나지 않아 중지했습니다"), output },
    })
}

// ───────────────────────── 대화 돌리기 ─────────────────────────

/// 프로젝트의 지침 파일(CLAUDE.md, 없으면 AGENTS.md). 읽기만 한다.
fn rules(root: &Path, tokens: u64) -> Option<(&'static str, String)> {
    ["CLAUDE.md", "AGENTS.md"].into_iter().find_map(|name| {
        let place = place(root, name).ok().filter(|place| place.inside)?;
        let text = read_text(&place).ok()?.1.text;
        (!text.trim().is_empty()).then(|| (name, cap(text.trim(), tokens)))
    })
}

/// 응답 하나를 받는다. 받는 동안 글을 화면에 흘려보낸다.
fn ask_model(live: &Live, server: &InUse, body: &Value, quiet: bool) -> Result<Reply, String> {
    let mut events = Events::default();
    let mut reply = Reply::default();
    let mut raw = Vec::new();
    let (mut text, mut think) = (String::new(), String::new());
    let mut sent = Instant::now();
    let flush = |text: &mut String, think: &mut String| {
        if text.is_empty() && think.is_empty() {
            return;
        }
        {
            let mut now = lock(&live.now);
            now.text.push_str(text);
            now.think.push_str(think);
        }
        live.tell(json!({ "type": "delta", "text": std::mem::take(text), "think": std::mem::take(think) }));
    };
    let mut reading = 0;
    let status = server.send("POST", "/v1/chat/completions", &body.to_string(), &llm::Wire { hold: &live.hold, stop: &live.stop, limit: None }, &mut |status, bytes| {
        if live.stopped() {
            return Err(STOPPED.into());
        }
        if status != 200 {
            raw.extend_from_slice(bytes);
            return Ok(());
        }
        for event in events.push(bytes) {
            for piece in reply.take(&event) {
                if quiet {
                    continue;
                }
                match piece {
                    Piece::Text(part) => text.push_str(&part),
                    Piece::Think(part) => think.push_str(&part),
                    Piece::Tool(name) => live.status(&format!("{} 준비 중", tool_label(&name))),
                    Piece::Reading(done, total) => {
                        // 짧은 대화는 금방 읽으므로 알리지 않는다.
                        let percent = done * 100 / total.max(1);
                        if total > 2000 && percent / 5 != reading {
                            reading = percent / 5;
                            live.status(&format!("대화를 읽는 중 {percent}%"));
                        }
                    }
                }
            }
        }
        if sent.elapsed() > Duration::from_millis(50) {
            sent = Instant::now();
            flush(&mut text, &mut think);
        }
        Ok(())
    });
    flush(&mut text, &mut think);
    if live.stopped() {
        return Err(STOPPED.into());
    }
    if status? != 200 {
        let answer: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
        return Err(core::error_text(&answer).unwrap_or_else(|| "모델 서버가 요청을 받지 않았습니다.".into()));
    }
    match reply.error.take() {
        Some(error) => Err(error),
        None if reply.finish.is_none() => Err("응답이 끝나기 전에 모델 서버와 연결이 끊겼습니다. 메모리가 부족했을 수 있습니다.".into()),
        None => Ok(reply),
    }
}

pub fn tool_label(name: &str) -> &'static str {
    match name {
        "list_files" => "목록",
        "search" => "찾기",
        "read_file" => "읽기",
        "edit_file" => "수정",
        "write_file" => "쓰기",
        "run_command" => "실행",
        _ => "도구",
    }
}

/// 요약하고 앞부분을 비운다. `working`이면 요청을 처리하던 중이다.
fn compact(live: &Live, server: &InUse, working: bool) -> Result<(), String> {
    live.status("대화를 요약하는 중");
    let (mut messages, request) = {
        let chat = lock(&live.chat);
        (chat.messages(true), chat.last_request())
    };
    // 요약을 부탁하는 요청도 컨텍스트에 들어가야 한다: 넘치면 앞에서부터 버린다.
    let room = server.context.saturating_sub(3000).max(1000);
    let size = |messages: &[Value]| messages.iter().map(|message| core::estimate_tokens(&message.to_string())).sum::<u64>();
    while messages.len() > 1 && size(&messages) > room {
        messages.remove(0);
    }
    while messages.first().is_some_and(|message| message["role"] != "user") {
        messages.remove(0);
    }
    messages.push(json!({ "role": "user", "content": core::SUMMARY_REQUEST }));
    if messages.len() > 1 && messages[messages.len() - 2]["role"] == "user" {
        let last = messages.pop().and_then(|message| message["content"].as_str().map(str::to_string)).unwrap_or_default();
        let at = messages.len() - 1;
        messages[at]["content"] = json!(format!("{}\n\n{last}", messages[at]["content"].as_str().unwrap_or("")));
    }
    let body = json!({ "messages": messages, "stream": true, "max_tokens": 2048, "chat_template_kwargs": { "enable_thinking": false } });
    let summary = match ask_model(live, server, &body, true) {
        Ok(reply) if !reply.text.trim().is_empty() => Some(reply.text),
        // 중지했거나 모델이 내려간 것(메모리 부족 등)은 다시 하면 된다. 대화를 그대로 둔다.
        Err(e) if !is_too_long(&e) => return Err(e),
        _ if !working => return Err("요약하지 못했습니다. 대화는 그대로입니다.".into()),
        // 요청을 처리하던 중이면 앞부분을 잊는다(요청은 남는다). 그러지 않으면 대화를 더 이어 갈 수 없다.
        _ => None,
    };
    let trimmed = working && request.chars().count() > KEPT_REQUEST;
    {
        let mut chat = lock(&live.chat);
        chat.summary = core::resume_text(summary.as_deref().unwrap_or("(앞부분은 길어서 지웠습니다)"), &core::middle_cut(&request, KEPT_REQUEST), working);
        chat.start = chat.log.len();
    }
    // 다음 답변이 올 때까지는 어림한 값을 보인다.
    let used = size(&lock(&live.chat).messages(false));
    let context = server.context;
    {
        let mut now = lock(&live.now);
        (now.counted, now.used, now.context) = (0, used, context);
    }
    live.tell(json!({ "type": "meta", "used": used, "context": context }));
    live.push(match summary {
        Some(_) => Entry::Note { text: "대화가 길어져 앞부분을 요약했습니다".into(), bad: false },
        None => Entry::Note { text: "앞부분을 요약하지 못해 지웠습니다. 모델은 마지막 요청만 기억합니다.".into(), bad: true },
    });
    if trimmed {
        live.push(Entry::Note { text: format!("요청이 길어 앞뒤 {KEPT_REQUEST}자만 남기고 이어서 처리합니다. 긴 글은 파일로 저장해 @로 넣어 주세요."), bad: true });
    }
    Ok(())
}

/// 요약하면서 남기는 마지막 요청의 글자 수.
const KEPT_REQUEST: usize = 4000;

/// 모델 서버가 "컨텍스트를 넘었다"고 답한 것인지.
fn is_too_long(error: &str) -> bool {
    error.contains("context size") || error.contains("exceed")
}

/// 다음 요청이 쓸 컨텍스트를 어림한다: 마지막 응답 때 서버가 센 것에 그 뒤로 는 것을 더한다.
fn expected(live: &Live, messages: &[Value], fixed: u64) -> u64 {
    let now = lock(&live.now).clone();
    if now.counted > 0 {
        let chat = lock(&live.chat);
        let fresh: u64 = chat.log.iter().skip(now.counted).map(|entry| match entry {
            Entry::User { text, extra, .. } => core::estimate_tokens(text) + core::estimate_tokens(extra),
            Entry::Tool { text, .. } | Entry::Shell { text, .. } => core::estimate_tokens(text),
            Entry::Assistant { .. } | Entry::Note { .. } => 0,
        } + 10).sum();
        return now.used + fresh;
    }
    fixed + messages.iter().map(|message| core::estimate_tokens(&message.to_string())).sum::<u64>()
}

/// 사용자의 요청 하나를 끝까지 처리한다.
fn work(live: &Live) -> Result<(), String> {
    let mut squeezed = false;
    let mut same: (String, usize) = Default::default();
    let mut looped = false;
    for round in 0..MAX_ROUNDS {
        let (model, mode, think) = { let chat = lock(&live.chat); (chat.model.clone(), chat.mode, chat.think) };
        let server = use_server(&model, &live.stop, &|text| live.status(text))?;
        live.status("생각하는 중");
        let folder = plain_path(&live.root.to_string_lossy());
        let rules = rules(&live.root, server.context / 8);
        let today = crate::http::now_text().chars().take(10).collect::<String>();
        let system = core::system_prompt(&folder, mode != Mode::Plan, server.tools, &today, rules.as_ref().map(|(name, text)| (*name, text.as_str())));
        // 똑같은 호출만 되풀이하면(작은 모델에서 흔하다) 도구를 거두어 답하게 한다. 답 없이 끝내면 다음 질문에서도 하던 일을 이어 하려 든다.
        let withheld = server.tools && same.1 >= 3;
        let tools = if server.tools && !withheld { core::tools(mode != Mode::Plan) } else { json!([]) };
        let messages = lock(&live.chat).messages(false);
        let fixed = core::estimate_tokens(&system) + core::estimate_tokens(&tools.to_string());
        let size = expected(live, &messages, fixed);
        let reserve = (server.context / 4).min(6000);
        if size + reserve > server.context && !squeezed {
            squeezed = true;
            compact(live, &server, true)?;
            continue;
        }
        let mut all = vec![json!({ "role": "system", "content": system })];
        all.extend(messages);
        let mut body = json!({
            "messages": all, "stream": true, "stream_options": { "include_usage": true }, "return_progress": true,
            "max_tokens": server.context.saturating_sub(size).clamp(512, MAX_OUTPUT), "chat_template_kwargs": { "enable_thinking": think },
        });
        if tools.as_array().is_some_and(|tools| !tools.is_empty()) {
            body["tools"] = tools;
        }
        let mut reply = match ask_model(live, &server, &body, false) {
            Ok(reply) => reply,
            // 어림이 빗나가 컨텍스트를 넘었으면 한 번 요약하고 다시 해 본다.
            Err(e) if !squeezed && is_too_long(&e) => {
                squeezed = true;
                compact(live, &server, true)?;
                continue;
            }
            Err(e) => return Err(e),
        };
        squeezed = false;
        if withheld {
            let (kept, raw) = core::without_raw_calls(&reply.text);
            if raw {
                reply.text = kept.to_string();
                looped = true;
            }
        }
        let calls = reply.finished_calls(lock(&live.chat).log.len() + round);
        let cut = reply.finish.as_deref() == Some("length");
        {
            let mut now = lock(&live.now);
            (now.text, now.think) = Default::default();
            now.used = reply.used;
            now.context = server.context;
        }
        let empty = reply.text.trim().is_empty() && calls.is_empty();
        if !(empty && reply.think.trim().is_empty()) {
            live.push(Entry::Assistant { text: reply.text.trim().to_string(), think: reply.think.trim().to_string(), calls: calls.clone() });
        }
        lock(&live.now).counted = lock(&live.chat).log.len();
        live.tell(json!({ "type": "meta", "used": reply.used, "context": server.context, "speed": reply.speed }));
        if calls.is_empty() {
            if cut {
                live.push(Entry::Note { text: "답변이 너무 길어 중단했습니다. 이어서 하려면 \"계속\"이라고 보내 주세요.".into(), bad: false });
            } else if looped {
                live.push(Entry::Note { text: LOOPED.into(), bad: false });
            } else if empty {
                live.push(Entry::Note { text: "모델이 빈 답변을 보냈습니다. 다시 요청하거나 다른 모델로 바꿔 주세요.".into(), bad: true });
            }
            return Ok(());
        }
        let budget = (server.context / 6).clamp(1000, 12_000);
        drop(server); // 사용자의 허용을 기다리는 동안 다른 대화가 모델을 쓸 수 있게.
        for (index, call) in calls.iter().enumerate() {
            let key = format!("{}\0{}", call.name, call.arguments);
            same = if same.0 == key { (key, same.1 + 1) } else { (key, 1) };
            let done = if same.1 >= 5 { Err(LOOPED.to_string()) } else { use_tool(live, call, budget, same.1 >= 3) };
            match done {
                Ok(true) => {}
                // 거절·중지: 남은 호출에도 답을 채워 둔다(짝이 없는 호출이 있으면 다음 요청을 서버가 받지 않는다).
                other => {
                    let from = if other.is_err() { index } else { index + 1 };
                    for call in &calls[from..] {
                        live.push(Entry::Tool { id: call.id.clone(), name: call.name.clone(), ok: false, text: "실행하지 않았습니다.".into(), view: View { note: "실행하지 않음".into(), ..View::default() } });
                    }
                    return other.map(|_| ());
                }
            }
        }
    }
    live.push(Entry::Note { text: format!("도구를 {MAX_ROUNDS}번 사용해 중지했습니다. 이어서 하려면 \"계속\"이라고 보내 주세요."), bad: false });
    Ok(())
}

/// 도구 하나를 쓴다. 사용자가 거절했으면 false.
fn use_tool(live: &Live, call: &Call, budget: u64, repeated: bool) -> Result<bool, String> {
    if live.stopped() {
        return Err(STOPPED.into());
    }
    let finish = |outcome: Outcome| live.push(Entry::Tool { id: call.id.clone(), name: call.name.clone(), ok: outcome.ok, text: outcome.text, view: outcome.view });
    let failed = |e: String, title: String| Outcome { ok: false, text: format!("오류: {e}"), view: View { title, note: e, ..View::default() } };
    let given: Value = serde_json::from_str(&call.arguments).unwrap_or(Value::Null);
    let rough = ["path", "command", "pattern"].iter().find_map(|key| given[key].as_str()).map(|text| core::clip(text, 300)).unwrap_or_default();
    let declined = |title: String| Outcome { ok: false, text: "사용자가 거부했습니다. 다른 방법으로 시도하지 말고 사용자의 말을 기다리세요.".into(), view: View { title, note: "거부함".into(), ..View::default() } };
    let mode_now = || lock(&live.chat).mode;
    let mut gate = |place: &Place| -> Result<(), Halt> {
        if mode_now() == Mode::Plan {
            return Err(Halt::Say(READ_ONLY.into()));
        }
        // 새로 만드는 파일은 읽을 것이 없다. 쓸 때 한 번만 묻는다.
        if place.inside || (call.name == "write_file" && !place.path.exists()) {
            return Ok(());
        }
        let card = json!({ "id": format!("{}-read", call.id), "name": "read_file", "title": core::reveal(&place.name).0, "always": "", "warn": "프로젝트 폴더 밖의 파일입니다. 고치려면 먼저 읽어야 합니다." });
        match ask_user(live, &format!("{}-read", call.id), card).map_err(|_| Halt::Stopped)?.as_str() {
            "yes" | "always" => Ok(()),
            _ => Err(Halt::Declined),
        }
    };
    let work = match plan(&live.root, call, &mut gate) {
        Ok(work) => work,
        Err(Halt::Say(e)) => {
            finish(failed(e, rough));
            return Ok(true);
        }
        Err(Halt::Declined) => {
            finish(declined(rough));
            return Ok(false);
        }
        Err(Halt::Stopped) => return Err(STOPPED.into()),
    };
    let title = title_of(&work);
    let permit = { let chat = lock(&live.chat); permit(&work, chat.mode, &chat.allowed) };
    match permit {
        Err(e) => {
            finish(failed(e, title));
            return Ok(true);
        }
        Ok(Permit::Free) => {}
        Ok(Permit::Ask(always)) => {
            let mut card = json!({ "id": call.id, "name": call.name, "title": title, "always": always });
            match &work {
                Work::Change { rows, fresh, warn, .. } => {
                    card["rows"] = json!(rows);
                    card["fresh"] = json!(fresh);
                    card["warn"] = json!(warn);
                }
                Work::Read { .. } => card["warn"] = json!("프로젝트 폴더 밖의 파일입니다."),
                _ => {}
            }
            let choice = ask_user(live, &call.id, card)?;
            // 묻는 동안 읽기만 하는 모드로 바꿨으면 "예"여도 하지 않는다.
            if choice != "no" && mode_now() == Mode::Plan && !matches!(work, Work::Read { .. }) {
                finish(failed(READ_ONLY.into(), title));
                return Ok(true);
            }
            match choice.as_str() {
                "yes" => {}
                "always" => {
                    let mut chat = lock(&live.chat);
                    match (&work, always) {
                        (Work::Run { command, .. }, "command") => chat.allowed.push(command.clone()),
                        (_, "edit") => chat.mode = Mode::Edit,
                        _ => {}
                    }
                    let mode = chat.mode;
                    let _ = chat.save();
                    drop(chat);
                    live.tell(json!({ "type": "mode", "mode": mode }));
                }
                _ => {
                    finish(declined(title));
                    return Ok(false);
                }
            }
        }
    }
    live.tell(json!({ "type": "tool", "name": call.name, "title": title }));
    live.status(&format!("{} 중", tool_label(&call.name)));
    let mut outcome = perform(live, work, budget);
    if repeated {
        outcome.text.push_str("\n(같은 호출을 되풀이해 도구를 더 쓸 수 없습니다. 지금까지 알아낸 것과 하지 못한 것을 사용자에게 답하세요.)");
    }
    finish(outcome);
    // 멈췄는지는 다음 도구나 다음 응답에서 본다: 이미 한 일은 한 것으로 남아야 한다.
    Ok(true)
}

/// 화면에 허용을 묻고 답을 기다린다.
fn ask_user(live: &Live, id: &str, card: Value) -> Result<String, String> {
    let (sender, receiver) = mpsc::channel();
    *lock(&live.answer) = Some((id.to_string(), sender));
    {
        let mut now = lock(&live.now);
        now.asking = Some(card.clone());
        now.status = "허용을 기다리는 중".into();
    }
    live.tell(json!({ "type": "ask", "card": card }));
    let choice = loop {
        match receiver.recv_timeout(Duration::from_millis(200)) {
            Ok(choice) => break Ok(choice),
            Err(mpsc::RecvTimeoutError::Timeout) if !live.stopped() => {}
            Err(_) => break Err(STOPPED.to_string()),
        }
    };
    *lock(&live.answer) = None;
    lock(&live.now).asking = None;
    live.tell(json!({ "type": "asked" }));
    choice
}

/// 요청을 처리할 스레드를 띄운다. 이미 처리하는 중이면 오류.
fn begin(live: &Arc<Live>, job: impl FnOnce(&Live) -> Result<(), String> + Send + 'static) -> Result<(), String> {
    if live.running.swap(true, Ordering::SeqCst) {
        return Err("아직 앞의 요청을 처리하고 있습니다.".into());
    }
    live.stop.store(false, Ordering::SeqCst);
    // 그사이 닫혔으면 멈출 방법이 없는 채로 돌지 않게 한다(닫는 쪽은 closed를 먼저 켜고 멈춘다).
    if live.closed.load(Ordering::SeqCst) {
        live.running.store(false, Ordering::SeqCst);
        return Err("닫힌 대화입니다.".into());
    }
    let live = live.clone();
    std::thread::spawn(move || {
        let _working = llm::Working::new();
        live.tell(json!({ "type": "begin" }));
        let began = Instant::now();
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(&live))).unwrap_or_else(|_| {
            lock(&live.chat).mend();
            Err("예상하지 못한 오류로 중지되었습니다.".into())
        });
        // 도중에 멈췄으면 그때까지 쓴 글을 남긴다.
        let (text, think) = { let mut now = lock(&live.now); now.asking = None; now.status.clear(); (std::mem::take(&mut now.text), std::mem::take(&mut now.think)) };
        if !text.trim().is_empty() {
            live.push(Entry::Assistant { text: text.trim().to_string(), think: think.trim().to_string(), calls: Vec::new() });
        }
        if let Err(e) = &outcome {
            let stopped = e == STOPPED;
            live.push(Entry::Note { text: if stopped { "중지함".into() } else { e.clone() }, bad: !stopped });
        }
        live.running.store(false, Ordering::SeqCst);
        live.tell(json!({ "type": "end", "ok": outcome.is_ok(), "seconds": began.elapsed().as_secs() }));
    });
    Ok(())
}

// ───────────────────────── 명령 ─────────────────────────

#[derive(Serialize)]
pub struct Snapshot {
    chat: String,
    cwd: String,
    title: String,
    model: String,
    model_name: String,
    mode: Mode,
    think: bool,
    log: Vec<Value>,
    running: bool,
    now: Now,
    rules: Option<&'static str>,
}

fn snapshot(live: &Live) -> Snapshot {
    let rules = rules(&live.root, 10).map(|(name, _)| name); // 디스크를 읽으므로 대화를 잠그기 전에 한다.
    let chat = lock(&live.chat);
    let mut now = lock(&live.now).clone();
    if now.context == 0 {
        now.context = llm::context_size();
    }
    Snapshot {
        chat: chat.id.clone(),
        cwd: chat.cwd.clone(),
        title: chat.title.clone(),
        model: chat.model.clone(),
        model_name: llm::model_name(&chat.model),
        mode: chat.mode,
        think: chat.think,
        log: chat.log.iter().map(shown).collect(),
        running: live.running.load(Ordering::SeqCst),
        now,
        rules,
    }
}

/// 대화를 연다. `chat`이 없거나 저장된 것이 없으면 `cwd`에서 새 대화를 시작한다. `seat`는 화면(항목)마다 다른 표:
/// 같은 대화를 두 항목이 함께 열지 못하게 한다.
#[tauri::command]
pub async fn llm_open(chat: Option<String>, cwd: String, seat: String, on_event: Channel<Value>) -> Result<Snapshot, String> {
    blocking(move || {
        if let Some(open) = chat.as_ref().and_then(|id| lock(&LIVES).get(id).cloned()) {
            let mut now = lock(&open.seat);
            if now.1.is_some() && now.0 != seat {
                return Err("이 대화는 다른 항목에서 열려 있습니다.".into());
            }
            *now = (seat, Some(on_event));
            drop(now);
            return Ok(snapshot(&open));
        }
        let saved = match &chat {
            Some(id) => match fs::read(chat_path(id)?) {
                Ok(bytes) => {
                    let mut chat = serde_json::from_slice::<Chat>(&bytes).map_err(|e| format!("저장된 대화를 읽지 못했습니다: {e}"))?;
                    chat.mend();
                    Some(chat)
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(format!("저장된 대화를 읽지 못했습니다: {e}")),
            },
            None => None,
        };
        let chat = saved.unwrap_or_else(|| Chat {
            version: 1,
            id: new_id(),
            cwd,
            model: llm::default_model(),
            mode: Mode::Ask,
            think: true,
            title: String::new(),
            updated: now(),
            log: Vec::new(),
            start: 0,
            summary: String::new(),
            allowed: Vec::new(),
        });
        let root = fs::canonicalize(&chat.cwd).ok().filter(|root| root.is_dir()).ok_or_else(|| format!("폴더가 없습니다: {}", chat.cwd))?;
        let live = Arc::new(Live {
            id: chat.id.clone(),
            root,
            chat: Mutex::new(chat),
            seat: Mutex::new((seat, Some(on_event))),
            running: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            hold: Mutex::default(),
            job: Mutex::default(),
            answer: Mutex::default(),
            now: Mutex::default(),
        });
        let shot = snapshot(&live);
        lock(&LIVES).insert(live.id.clone(), live);
        Ok(shot)
    })
    .await
}

/// `@`로 적은 파일을 찾는다. 뒤에 조사를 붙였으면(`@src/a.js를`) 떼고 다시 찾는다. 파일이 아니면 보통 글로 본다.
fn mentioned(root: &Path, given: &str) -> Option<Place> {
    let there = |given: &str| place(root, given).ok().filter(|place| place.path.is_file());
    let bare = given.trim_end_matches(|c: char| ('가'..='힣').contains(&c));
    there(given).or_else(|| if bare.is_empty() || bare.len() == given.len() { None } else { there(bare) })
}

/// 사용자의 말을 보낸다. `files`는 `@`로 넣은 파일(사용자가 고른 것이라 폴더 밖이어도 읽는다).
#[tauri::command]
pub async fn llm_send(chat: String, text: String, files: Vec<String>) -> Result<(), String> {
    blocking(move || {
        let live = live(&chat)?;
        let text = text.trim().to_string();
        if text.is_empty() || text.len() > MAX_MESSAGE {
            return Err(if text.is_empty() { "보낼 내용이 없습니다." } else { "글이 너무 깁니다. 파일로 저장해 @로 넣어 주세요." }.into());
        }
        let budget = (llm::context_size() / 6).clamp(1000, 12_000);
        let mut extra = String::new();
        let (mut kept, mut missed) = (Vec::new(), Vec::new());
        for file in files.iter().take(10) {
            let Some(place) = mentioned(&live.root, file) else { continue };
            let Ok((_, read)) = read_text(&place) else {
                missed.push(place.name);
                continue;
            };
            extra.push_str(&format!("[{}의 내용]\n{}\n", place.name, cap(&core::numbered(&read.text, 1, 2000, (budget * 2) as usize), budget)));
            kept.push(place.name);
        }
        begin(&live, move |live| {
            {
                let mut chat = lock(&live.chat);
                if chat.title.is_empty() {
                    chat.title = core::clip(text.lines().next().unwrap_or(""), 60);
                    let title = chat.title.clone();
                    drop(chat);
                    live.tell(json!({ "type": "title", "title": title }));
                }
            }
            live.push(Entry::User { text, extra, files: kept });
            if !missed.is_empty() {
                live.push(Entry::Note { text: format!("읽지 못해 첨부하지 않았습니다(너무 크거나 텍스트가 아님): {}", missed.join(", ")), bad: true });
            }
            work(live)
        })
    })
    .await
}

/// `!`로 적은 명령을 바로 실행한다(사용자가 직접 적은 것이라 묻지 않는다). 출력은 대화에 남아 모델이 볼 수 있다.
#[tauri::command]
pub async fn llm_shell(chat: String, command: String) -> Result<(), String> {
    blocking(move || {
        let live = live(&chat)?;
        let command = core::tidy_command(&command)?;
        begin(&live, move |live| {
            live.tell(json!({ "type": "tool", "name": "run_command", "title": command }));
            live.status("실행 중");
            let ran = run_command(live, &command, COMMAND_WAIT_MAX, true)?;
            let output = cap(&ran.output, (llm::context_size() / 6).clamp(1000, 12_000));
            live.push(Entry::Shell {
                text: format!("[내가 직접 실행한 명령]\n{command}\n{}\n{output}", ran.note),
                ok: ran.ok,
                view: View { title: command, note: ran.note, out: core::middle_cut(&ran.output, 6000), rows: Vec::new() },
            });
            if live.stopped() { Err(STOPPED.into()) } else { Ok(()) } // 멈췄으면 기다리던 다음 명령도 보내지 않게.
        })
    })
    .await
}

/// 처리하던 것을 멈춘다.
#[tauri::command]
pub fn llm_stop(chat: String) {
    if let Some(live) = lock(&LIVES).get(&chat).cloned() {
        if live.running.load(Ordering::SeqCst) {
            live.halt();
        }
    }
}

/// 허용을 묻는 것에 답한다: "yes", "always", "no".
#[tauri::command]
pub fn llm_answer(chat: String, id: String, choice: String) -> Result<(), String> {
    let live = live(&chat)?;
    let answer = lock(&live.answer);
    match answer.as_ref() {
        Some((asked, sender)) if *asked == id => sender.send(choice).map_err(|_| "이미 처리된 확인 요청입니다.".to_string()),
        _ => Err("이미 처리된 확인 요청입니다.".into()),
    }
}

/// 모드·생각·모델을 바꾼다. 다음 도구나 응답부터 따른다.
#[tauri::command]
pub async fn llm_set(chat: String, mode: Option<String>, think: Option<bool>, model: Option<String>) -> Result<Snapshot, String> {
    blocking(move || {
        let live = live(&chat)?;
        {
            let mut chat = lock(&live.chat);
            if let Some(mode) = mode {
                chat.mode = match mode.as_str() { "ask" => Mode::Ask, "edit" => Mode::Edit, "plan" => Mode::Plan, _ => return Err("없는 모드입니다.".into()) };
            }
            if let Some(think) = think {
                chat.think = think;
            }
            if let Some(model) = model {
                chat.model = model;
                lock(&live.now).counted = 0; // 모델마다 토큰을 다르게 센다.
            }
            if !chat.log.is_empty() {
                chat.save()?;
            }
        }
        Ok(snapshot(&live))
    })
    .await
}

/// 대화를 요약해 컨텍스트를 비운다(`/compact`).
#[tauri::command]
pub async fn llm_compact(chat: String) -> Result<(), String> {
    blocking(move || {
        let live = live(&chat)?;
        if lock(&live.chat).messages(true).is_empty() {
            return Err("요약할 대화가 없습니다.".into());
        }
        begin(&live, |live| {
            let model = lock(&live.chat).model.clone();
            let server = use_server(&model, &live.stop, &|text| live.status(text))?;
            compact(live, &server, false)
        })
    })
    .await
}

/// 항목을 닫는다. 대화는 저장된 채로 남는다. 열린 대화가 하나도 없으면 모델을 메모리에서 내린다.
#[tauri::command]
pub async fn llm_close(chat: String, seat: String) -> Result<(), String> {
    blocking(move || {
        let gone = {
            let mut lives = lock(&LIVES);
            let mine = lives.get(&chat).is_some_and(|live| lock(&live.seat).0 == seat);
            if mine { lives.remove(&chat) } else { None }
        };
        if let Some(live) = gone {
            lock(&live.seat).1 = None;
            live.closed.store(true, Ordering::SeqCst);
            live.halt();
            for _ in 0..50 {
                if !live.running.load(Ordering::SeqCst) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        if lock(&LIVES).is_empty() {
            let _ = llm::unload();
        }
        Ok(())
    })
    .await
}

/// 화면을 새로 읽었다: 앞선 화면의 자리를 비운다. 처리하던 대화는 계속되고, 항목이 되살아나면 다시 붙는다.
#[tauri::command]
pub fn llm_reset() {
    for live in lock(&LIVES).values() {
        *lock(&live.seat) = Default::default();
    }
}

#[derive(Serialize)]
pub struct ChatLine {
    id: String,
    title: String,
    updated: u64,
    count: usize,
    open: bool,
}

/// 그 폴더에서 한 대화의 목록(최근 것부터, `/resume`).
#[tauri::command]
pub async fn llm_chats(cwd: String) -> Result<Vec<ChatLine>, String> {
    blocking(move || {
        let mut files: Vec<(SystemTime, PathBuf)> = fs::read_dir(chats_dir()?)
            .map_err(err)?
            .flatten()
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
            .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
            .collect();
        files.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
        let mut lines = Vec::new();
        for (_, path) in files.into_iter().take(500) {
            let Some(chat) = fs::read(&path).ok().and_then(|bytes| serde_json::from_slice::<Chat>(&bytes).ok()) else { continue };
            if !crate::paths::same_place(Path::new(&chat.cwd), Path::new(&cwd)) || chat.log.is_empty() {
                continue;
            }
            let count = chat.log.iter().filter(|entry| matches!(entry, Entry::User { .. })).count();
            let open = lock(&LIVES).get(&chat.id).is_some_and(|live| lock(&live.seat).1.is_some());
            lines.push(ChatLine { id: chat.id, title: chat.title, updated: chat.updated, count, open });
            if lines.len() >= 50 {
                break;
            }
        }
        Ok(lines)
    })
    .await
}

/// 저장된 대화를 지운다. 열려 있는 것은 지우지 않는다.
#[tauri::command]
pub async fn llm_chat_remove(chat: String) -> Result<(), String> {
    blocking(move || {
        if lock(&LIVES).contains_key(&chat) {
            return Err("열려 있는 대화입니다.".into());
        }
        fs::remove_file(chat_path(&chat)?).map_err(err)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 시험마다 새 폴더(정규화한 것). 끝나면 지운다.
    struct Dir(PathBuf);
    impl Dir {
        fn new(name: &str) -> Dir {
            let path = std::env::temp_dir().join(format!("cypher-llm-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(path.join("project/src")).unwrap();
            fs::create_dir_all(path.join("outside")).unwrap();
            fs::write(path.join("project/src/a.js"), "one\ntwo\n").unwrap();
            fs::write(path.join("outside/secret.txt"), "비밀\n").unwrap();
            Dir(fs::canonicalize(path).unwrap())
        }
        fn root(&self) -> PathBuf {
            self.0.join("project")
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir(self.0.join("project/link")); // 정션은 가리키는 곳을 두고 그것만 지운다.
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn junction(link: &Path, target: &Path) {
        let done = Command::new("cmd.exe").args(["/d", "/c", "mklink", "/J"]).arg(plain_path(&link.to_string_lossy())).arg(plain_path(&target.to_string_lossy())).creation_flags(CREATE_NO_WINDOW).output().unwrap();
        assert!(done.status.success());
    }

    fn call(name: &str, arguments: Value) -> Call {
        Call { id: "1".into(), name: name.into(), arguments: arguments.to_string() }
    }

    #[test]
    fn a_path_is_judged_by_where_it_really_is() {
        let dir = Dir::new("place");
        let root = dir.root();
        let at = |given: &str| place(&root, given).unwrap();
        assert!(at("src/a.js").inside && at("/src/new/b.js").inside && !at("../outside/secret.txt").inside);
        assert_eq!(at("src\\new\\b.js").name, "src/new/b.js");
        for bad in ["", "\\\\server\\share\\a", "//server/share/a", "\\\\.\\pipe\\a", "C:a.js", "src/a.js:x", "NUL", "src/a\u{202e}.js"] {
            assert!(place(&root, bad).is_err(), "{bad}");
        }
        for guarded in ["AGENTS.md", "sub/.npmrc", ".cargo/config.toml", ".git/hooks/pre-commit", ".Claude/settings.json"] {
            assert!(at(guarded).guarded, "{guarded}");
        }
        // 폴더 밖을 가리키는 정션 안의 파일은 밖의 파일이다. 물은 뒤 정션으로 바뀌면 쓰지 않는다.
        let asked = at("link/secret.txt");
        assert!(asked.inside && still_there(&root, &asked).is_ok());
        junction(&root.join("link"), &dir.0.join("outside"));
        assert!(!at("link/secret.txt").inside);
        assert!(still_there(&root, &asked).is_err());
        // 목록과 찾기는 링크 안으로 들어가지 않는다.
        assert_eq!(crate::code::tool_files(&root, |_| true), ["src/a.js"]);
    }

    #[test]
    fn nothing_outside_is_read_before_asking() {
        let dir = Dir::new("gate");
        let root = dir.root();
        let edit = call("edit_file", json!({ "path": "../outside/secret.txt", "old_text": "없는 글", "new_text": "x" }));
        // 거절하면 "찾지 못했습니다"처럼 내용을 짐작할 답도 나오지 않는다.
        let mut asked = 0;
        let refused = plan(&root, &edit, &mut |place| { asked += 1; if place.inside { Ok(()) } else { Err(Halt::Declined) } });
        assert!(matches!(refused, Err(Halt::Declined)) && asked == 1);
        assert!(matches!(plan(&root, &edit, &mut |_| Ok(())), Err(Halt::Say(_))));
    }

    #[test]
    fn the_card_shows_what_will_be_written() {
        let dir = Dir::new("card");
        let root = dir.root();
        let planned = |arguments: Value| match plan(&root, &call("write_file", arguments), &mut |_| Ok(())) {
            Ok(Work::Change { rows, after, warn, .. }) => (rows, String::from_utf8(after).unwrap(), warn),
            _ => panic!(),
        };
        // 홀로 선 \r 뒤의 글도 한 줄로 따로 보인다.
        let (rows, after, _) = planned(json!({ "path": "b.js", "content": "// 설명\rrun()\n" }));
        assert_eq!((rows.len(), after.as_str()), (2, "// 설명\nrun()\n"));
        let (rows, _, warn) = planned(json!({ "path": "b.js", "content": "a\u{202e}b" }));
        assert!(rows[0].text.contains("‹U+202E›") && warn.contains("보이지 않는 글자"));
        fs::write(root.join("mixed.txt"), "a\r\nb\nc\r\n").unwrap();
        assert!(planned(json!({ "path": "mixed.txt", "content": "a\nb\nd\n" })).2.contains("줄 끝"));
        assert!(planned(json!({ "path": "src/a.js", "content": "one\n" })).2.is_empty());
        assert!(planned(json!({ "path": "src/a.js", "content": "one\ntwo" })).2.contains("줄 바꿈만"));
    }

    #[test]
    fn claude_settings_are_never_written() {
        let home = fs::canonicalize(std::env::var_os("USERPROFILE").unwrap()).unwrap();
        assert!(is_claude_home(&home.join(".claude").join("settings.json")));
        assert!(is_claude_home(&home.join(".claude.json")));
        assert!(!is_claude_home(&home.join("project").join("a.js")));
    }

    #[test]
    fn a_call_cut_off_by_a_shutdown_gets_an_answer() {
        let calls = ["1", "2"].map(|id| Call { id: id.into(), ..call("read_file", json!({ "path": "a" })) }).to_vec();
        let tool = Entry::Tool { id: "1".into(), name: "read_file".into(), ok: true, text: "x".into(), view: View::default() };
        let note = Entry::Note { text: "알림".into(), bad: false };
        let mut chat = Chat {
            version: 1, id: "c1".into(), cwd: String::new(), model: String::new(), mode: Mode::Ask, think: false, title: String::new(), updated: 0,
            log: vec![Entry::Assistant { text: String::new(), think: String::new(), calls }, tool, note], start: 0, summary: String::new(), allowed: Vec::new(),
        };
        chat.mend();
        assert!(matches!(&chat.log[2], Entry::Tool { id, ok: false, .. } if id == "2"));
        assert_eq!(chat.log.len(), 4);
        chat.mend();
        assert_eq!(chat.log.len(), 4);
    }

    #[test]
    fn 조사를_붙인_파일도_찾는다() {
        let dir = Dir::new("mentioned");
        let root = dir.root();
        fs::write(root.join("메모"), "2").unwrap();
        let name = |given: &str| mentioned(&root, given).map(|place| place.name.replace('\\', "/"));
        assert_eq!(name("src/a.js").as_deref(), Some("src/a.js"));
        assert_eq!(name("src/a.js를").as_deref(), Some("src/a.js"));
        assert_eq!(name("src/a.js에서는").as_deref(), Some("src/a.js"));
        assert_eq!(name("메모").as_deref(), Some("메모"), "이름이 한글인 파일은 그대로 찾는다");
        for none in ["src", "src를", "없는파일", "b.js를", "Override"] {
            assert_eq!(name(none), None, "{none}");
        }
    }
}
