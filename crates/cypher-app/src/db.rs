//! DB 항목: Oracle·MySQL·SQLite에 접속해 SQL을 돌리고 결과를 본다.
//!
//! - DB와는 JDBC로 말한다. JDBC는 Java 것이라, 함께 배포하는 작은 중계 프로그램(`cypher-db\cypher-db.exe`: 줄인 Java 실행
//!   환경과 드라이버가 든 폴더, 소스는 저장소의 `dbhost`)을 띄워 표준 입출력으로 요청(한 줄에 JSON 하나)을 주고받는다.
//!   중계 프로그램은 DB 항목으로 처음 접속할 때 뜨고, 앱이 끝나면(입력이 닫히면) 접속마다 되돌리고(롤백) 닫은 뒤 끝난다.
//! - 판단은 여기서 한다: 문장을 나누고(cypher-core의 sql), 읽기 전용 접속에서 조회가 아닌 문장을 막고,
//!   위험한 문장(WHERE 없는 UPDATE·DELETE, DROP, TRUNCATE)은 화면이 한 번 더 물은 뒤에만 돌린다.
//! - 자동 커밋은 늘 끈다. 커밋하지 않은 변경이 있는지(`dirty`)를 문장 종류로 따라가고, Oracle은 서버에 물어 바로잡는다.
//!   화면은 이것으로 창의 색을 바꾼다.
//! - MySQL에서 조회만 한 뒤에는 조용히 롤백한다: 자동 커밋을 끈 접속은 조회만 해도 트랜잭션이 열려,
//!   가만히 둔 창이 테이블의 메타데이터 잠금을 쥐고 다른 사람의 ALTER TABLE을 막는다.
//! - SQLite는 서버가 아니라 파일을 연다. 바꾸는 문장 앞에만 트랜잭션을 열어(`begin`) 조회만 한 접속은 파일을 잠그지 않고,
//!   열린 트랜잭션이 있는지를 문장마다 확인해 `dirty`로 삼는다(DDL도 커밋 전에는 롤백으로 되돌아간다).
//! - 스스로 접속하지 않는다: 접속은 사용자가 화면에서 [접속]을 눌렀을 때만 한다.
//! - 접속은 풀이 아니다: DB 항목 하나가 접속 하나를 쥔다. 열어 둔 채 잊어도 서버의 접속 자리와 잠금을 계속 쥐지 않게,
//!   한동안(`IDLE_LIMIT`) 쓰지 않은 접속은 앱이 끊는다. 다만 커밋하지 않은 변경이 있는 접속은 끊지 않는다(사용자가
//!   커밋할지 롤백할지 정해야 한다. 그 뒤부터 다시 센다). 끊긴 접속과 주인 없는 접속도 여기서 치우고,
//!   접속이 하나도 없으면 중계 프로그램도 내린다.
//! - 비밀번호는 `db_vault`가 암호화해 두고, 접속할 때 여기서 꺼내 중계 프로그램의 입력으로만 넘긴다(명령줄·환경 변수 아님).

use crate::db_vault::{self as vault, ConnInfo, ConnInput, MYSQL, ORACLE, SQLITE};
use cypher_core::sql::{self, Dialect, Kind, Risk};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, LazyLock, Mutex, MutexGuard, Once, TryLockError};
use std::time::{Duration, Instant};
use tauri::Emitter;
use zeroize::Zeroize;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// 실행 환경이 든 폴더와 그 안의 실행 파일.
pub const FOLDER: &str = "cypher-db";
const PROGRAM: &str = "cypher-db.exe";
const MISSING: &str = "DB 실행 환경(cypher-db 폴더)이 cypher.exe 옆에 없습니다. 배포 압축 파일(zip)의 cypher-db 폴더를 cypher.exe와 같은 폴더에 풀어 주세요.";

/// 처음 가져오는 줄 수와 한 번에 더 가져오는 줄 수.
const PAGE: u32 = 500;
/// 한 번에 가져올 수 있는 가장 많은 줄 수.
const MAX_PAGE: u32 = 100_000;
/// 왼쪽 목록에 한 번에 보이는 객체 수.
const LIST_ROWS: u32 = 5000;
/// 접속을 기다리는 시간(드라이버의 접속 제한 시간보다 넉넉하게).
const CONNECT_WAIT: Duration = Duration::from_secs(60);
/// 중계 프로그램과 주고받는 말의 판 번호(`dbhost`의 Main.VERSION과 같아야 한다).
const HOST_VERSION: &str = "3";
const CONNECT_TIMEOUT_MS: &str = "15000";
/// 닫기를 기다리는 시간. 넘으면 접속을 버린다.
const CLOSE_WAIT: Duration = Duration::from_secs(5);
/// 한 번에 돌리는 문장 수.
const MAX_STATEMENTS: usize = 5000;
/// DDL 글처럼 통째로 봐야 하는 칸의 글자 수.
const LONG_CELL: u32 = 2_000_000;
/// 쓰지 않는 접속을 끊기까지의 시간. 접속을 열어 둔 채 자리를 비우면 DB 서버의 접속 자리와 (커밋하지 않은 변경이 있으면)
/// 잠금을 계속 쥐게 되므로, 이만큼 아무것도 하지 않으면 되돌리고(롤백) 끊는다. 화면을 보고만 있는 것은 쓰는 것이 아니다:
/// 문장을 돌리거나 목록을 읽거나 그 항목에서 글쇠·마우스를 써야 시간을 다시 센다. 문장이 도는 동안에는 끊지 않는다.
const IDLE_LIMIT: Duration = Duration::from_secs(30 * 60);
/// 접속이 하나도 없으면 중계 프로그램을 내리기까지의 시간.
const HOST_LINGER: Duration = Duration::from_secs(5 * 60);
/// 쓰지 않는 접속을 살피는 간격.
const SWEEP_EVERY: Duration = Duration::from_secs(15);

// ───────────────────────── 실행 환경 ─────────────────────────

/// 실행 환경 폴더. cypher.exe 옆의 `cypher-db`이고, 환경 변수 `CYPHER_DB_HOME`이 있으면 그곳이다.
/// 개발 빌드(`target\debug\cypher.exe`)는 위쪽 폴더(`target\cypher-db`: dbhost\build.ps1이 만드는 곳)에서도 찾는다.
/// 그 폴더가 온전한 실행 환경인지(중계 프로그램과 드라이버 목록이 있다).
pub fn is_runtime(dir: &Path) -> bool {
    dir.join(PROGRAM).is_file() && dir.join("drivers").join("drivers.json").is_file()
}

pub fn runtime_dir() -> Option<PathBuf> {
    let has = |dir: &Path| is_runtime(dir);
    if let Some(dir) = std::env::var_os("CYPHER_DB_HOME").map(PathBuf::from) {
        return has(&dir).then_some(dir);
    }
    let exe = std::env::current_exe().ok()?;
    let depth = if cfg!(debug_assertions) { 3 } else { 1 };
    exe.ancestors().skip(1).take(depth).map(|dir| dir.join(FOLDER)).find(|dir| has(dir))
}

/// 함께 든 드라이버 하나(`drivers\drivers.json`의 한 줄). 앞에 있는 것이 기본이다.
#[derive(Clone, Deserialize)]
struct Driver {
    version: String,
    #[serde(default)]
    note: String,
    class: String,
    files: Vec<String>,
}

fn drivers(dir: &Path) -> Result<HashMap<String, Vec<Driver>>, String> {
    let path = dir.join("drivers").join("drivers.json");
    let bytes = std::fs::read(&path).map_err(|e| format!("드라이버 목록을 읽지 못했습니다({}): {e}", path.display()))?;
    let bytes = bytes.strip_prefix(crate::s3_vault::BOM.as_bytes()).unwrap_or(&bytes);
    serde_json::from_slice(bytes).map_err(|e| format!("드라이버 목록을 읽지 못했습니다({}): {e}", path.display()))
}

/// 그 접속 정보가 쓸 드라이버: 버전을 정했으면 그것, 아니면 가장 새 것.
fn pick_driver(dir: &Path, info: &ConnInfo) -> Result<(Driver, Vec<String>), String> {
    let mut all = drivers(dir)?;
    let list = all.remove(&info.kind).filter(|list| !list.is_empty()).ok_or("이 DB의 드라이버가 실행 환경에 없습니다.")?;
    let driver = if info.driver.is_empty() {
        list[0].clone()
    } else {
        list.iter().find(|d| d.version == info.driver).cloned().ok_or_else(|| {
            format!("드라이버 {} 버전이 없습니다. 접속 정보에서 다른 버전을 선택하세요(있는 버전: {}).", info.driver, list.iter().map(|d| d.version.as_str()).collect::<Vec<_>>().join(", "))
        })?
    };
    let base = dir.join("drivers");
    let jars = driver.files.iter().map(|file| base.join(file).to_string_lossy().into_owned()).collect();
    Ok((driver, jars))
}

#[derive(Serialize)]
pub struct DriverInfo {
    version: String,
    note: String,
}

#[derive(Serialize)]
pub struct Runtime {
    /// 실행 환경이 있어 접속할 수 있다.
    ready: bool,
    problem: String,
    drivers: HashMap<String, Vec<DriverInfo>>,
}

/// 실행 환경이 있는지와 고를 수 있는 드라이버 버전.
#[tauri::command]
pub fn db_runtime() -> Runtime {
    let found = runtime_dir().ok_or_else(|| MISSING.to_string()).and_then(|dir| drivers(&dir));
    match found {
        Ok(all) => Runtime {
            ready: true,
            problem: String::new(),
            drivers: all.into_iter().map(|(kind, list)| (kind, list.into_iter().map(|d| DriverInfo { version: d.version, note: d.note }).collect())).collect(),
        },
        Err(problem) => Runtime { ready: false, problem, drivers: HashMap::new() },
    }
}

// ───────────────────────── 중계 프로그램 ─────────────────────────

/// 중계 프로그램이 알려 준 실패.
#[derive(Debug, Clone, Default)]
struct Failure {
    message: String,
    code: i64,
    /// 접속이 끊겼다(다시 접속해야 한다).
    lost: bool,
    /// 답이 왔지만 읽지 못했다: 시킨 일은 됐을 수도 있다.
    unread: bool,
    /// 오류가 난 자리(문장 안의 글자 번호). Oracle만 알려 준다.
    position: Option<usize>,
}

impl Failure {
    fn host(message: impl Into<String>) -> Failure {
        Failure { message: message.into(), lost: true, ..Failure::default() }
    }
}

struct Host {
    stdin: Mutex<ChildStdin>,
    child: Mutex<Child>,
    waiting: Mutex<HashMap<u64, mpsc::Sender<Value>>>,
    next: AtomicU64,
    dead: AtomicBool,
}

static HOST: LazyLock<Mutex<Option<Arc<Host>>>> = LazyLock::new(Default::default);

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// 중계 프로그램이 보낸 한 줄에서 요청 번호와 답을 꺼낸다. 읽을 수 없는 답은 그 요청의 실패로 바꾼다: 버리면 기다리는 쪽이
/// 끝없이 기다린다. 답이 아닌 글(Java가 표준 출력에 쓰는 경고 등)이면 `None`. 그 글 뒤에 붙어 온 답은 꺼낸다.
fn read_answer(line: &[u8]) -> Option<(u64, Value)> {
    const HEAD: &[u8] = b"{\"id\":";
    let line = &line[line.windows(HEAD.len()).position(|part| part == HEAD)?..];
    if let Ok(answer) = serde_json::from_slice::<Value>(line) {
        return Some((answer["id"].as_u64()?, answer));
    }
    let digits = line[HEAD.len()..].iter().take_while(|b| b.is_ascii_digit()).count();
    let id = std::str::from_utf8(&line[HEAD.len()..HEAD.len() + digits]).ok()?.parse().ok()?;
    Some((id, json!({ "id": id, "ok": false, "error": { "message": "DB의 응답을 읽지 못했습니다. 실행은 끝났을 수 있으니 결과를 확인해 주세요.", "unread": true } })))
}

/// 떠 있는 중계 프로그램. 없거나 죽었으면 새로 띄운다.
fn host() -> Result<Arc<Host>, String> {
    let mut slot = lock(&HOST);
    if let Some(host) = slot.as_ref().filter(|host| !host.dead.load(Ordering::SeqCst)) {
        return Ok(host.clone());
    }
    let dir = runtime_dir().ok_or(MISSING)?;
    let mut child = Command::new(dir.join(PROGRAM))
        .current_dir(&dir)
        // 사용자의 환경 변수로 Java 옵션이나 다른 클래스가 끼어들지 않게 한다.
        .env_remove("JAVA_TOOL_OPTIONS")
        .env_remove("_JAVA_OPTIONS")
        .env_remove("JDK_JAVA_OPTIONS")
        .env_remove("CLASSPATH")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("DB 실행 환경을 시작하지 못했습니다({}): {e}", dir.join(PROGRAM).display()))?;
    let (Some(stdin), Some(stdout), Some(stderr)) = (child.stdin.take(), child.stdout.take(), child.stderr.take()) else {
        let _ = child.kill();
        return Err("DB 실행 환경과 연결하지 못했습니다.".into());
    };
    let host = Arc::new(Host { stdin: Mutex::new(stdin), child: Mutex::new(child), waiting: Mutex::default(), next: AtomicU64::new(1), dead: AtomicBool::new(false) });
    let reader = host.clone();
    std::thread::spawn(move || {
        let mut lines = BufReader::with_capacity(1 << 16, stdout);
        let mut line = Vec::new();
        loop {
            line.clear();
            // 끝까지 오지 않은 줄은 중계 프로그램이 쓰다가 죽은 것이다.
            if lines.read_until(b'\n', &mut line).is_err() || line.last() != Some(&b'\n') {
                break;
            }
            let Some((id, answer)) = read_answer(&line) else { continue };
            if answer["error"]["unread"].as_bool() == Some(true) {
                crate::log(&format!("cypher-db: 요청 {id}의 답({}바이트)을 읽지 못했습니다", line.len()));
            }
            if let Some(waiter) = lock(&reader.waiting).remove(&id) {
                let _ = waiter.send(answer);
            }
        }
        // 중계 프로그램이 끝났다: 기다리던 요청을 모두 깨우고(보내는 쪽이 사라지면 받는 쪽이 실패한다) 접속을 끊긴 것으로 한다.
        reader.dead.store(true, Ordering::SeqCst);
        lock(&reader.waiting).clear();
        for session in lock(&SESSIONS).values().filter(|session| Arc::ptr_eq(&session.host, &reader)) {
            session.lost.store(true, Ordering::SeqCst);
        }
        let _ = lock(&reader.child).wait();
    });
    std::thread::spawn(move || {
        // 드라이버가 찍는 글은 기록에만 남긴다(많이 찍어도 기록이 불어나지 않게 줄 수를 막는다).
        for line in BufReader::new(stderr).lines().map_while(Result::ok).take(2000) {
            if !line.trim().is_empty() {
                crate::log(&format!("cypher-db: {}", line.chars().take(500).collect::<String>()));
            }
        }
    });
    let stop = |host: &Host| {
        host.dead.store(true, Ordering::SeqCst);
        let mut child = lock(&host.child);
        let _ = child.kill();
    };
    let hello = host.call(json!({ "op": "hello" }), Some(Duration::from_secs(30))).map_err(|e| {
        stop(&host);
        format!("DB 실행 환경이 응답하지 않습니다: {}", e.message)
    })?;
    // 앱과 실행 환경은 같은 판이어야 한다. 업데이트를 설치하고 아직 다시 시작하지 않았으면 옛 앱이 새 실행 환경을 띄운다.
    if hello["version"].as_str() != Some(HOST_VERSION) {
        stop(&host);
        return Err("DB 실행 환경이 이 Cypher와 맞지 않습니다. Cypher를 다시 시작해 주세요(업데이트를 설치했으면 다시 시작해야 새 버전이 적용됩니다).".into());
    }
    *slot = Some(host.clone());
    Ok(host)
}

impl Host {
    /// 요청을 보내고 답을 기다린다. `wait`가 없으면 끝날 때까지 기다린다(오래 걸리는 문장).
    fn call(&self, request: Value, wait: Option<Duration>) -> Result<Value, Failure> {
        self.call_holding(request, wait, None)
    }

    /// `held`를 쥔 채 요청을 보내고, 보내면 놓는다(`Session::stop`).
    fn call_holding(&self, mut request: Value, wait: Option<Duration>, held: Option<MutexGuard<'_, bool>>) -> Result<Value, Failure> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        request["id"] = json!(id);
        let mut line = request.to_string();
        let answer = self.send(id, &mut line, wait, held);
        line.zeroize();
        answer
    }

    fn send(&self, id: u64, line: &mut String, wait: Option<Duration>, held: Option<MutexGuard<'_, bool>>) -> Result<Value, Failure> {
        let stopped = || Failure::host("DB 실행 환경이 종료되었습니다. 다시 접속해 주세요.");
        if self.dead.load(Ordering::SeqCst) {
            return Err(stopped());
        }
        let (sender, receiver) = mpsc::channel();
        lock(&self.waiting).insert(id, sender);
        line.push('\n');
        let written = {
            let mut stdin = lock(&self.stdin);
            stdin.write_all(line.as_bytes()).and_then(|()| stdin.flush())
        };
        drop(held);
        if written.is_err() {
            lock(&self.waiting).remove(&id);
            return Err(stopped());
        }
        let answer = match wait {
            Some(wait) => receiver.recv_timeout(wait).map_err(|e| match e {
                mpsc::RecvTimeoutError::Timeout => Failure { message: "DB 서버가 응답하지 않습니다.".into(), ..Failure::default() },
                mpsc::RecvTimeoutError::Disconnected => stopped(),
            }),
            None => receiver.recv().map_err(|_| stopped()),
        };
        let answer = match answer {
            Ok(answer) => answer,
            Err(failure) => {
                lock(&self.waiting).remove(&id);
                return Err(failure);
            }
        };
        if answer["ok"].as_bool() == Some(true) {
            return Ok(answer);
        }
        let error = &answer["error"];
        Err(Failure {
            message: error["message"].as_str().unwrap_or("알 수 없는 오류").trim().to_string(),
            code: error["code"].as_i64().unwrap_or(0),
            lost: error["lost"].as_bool() == Some(true),
            unread: error["unread"].as_bool() == Some(true),
            position: error["position"].as_u64().map(|n| n as usize),
        })
    }
}

/// 접속 요청. 비밀번호가 든 줄은 한 번 만들어 보내고 바로 지운다.
#[derive(Serialize)]
struct OpenRequest<'a> {
    id: u64,
    op: &'static str,
    session: &'a str,
    jars: &'a [String],
    #[serde(rename = "driverClass")]
    driver_class: &'a str,
    url: &'a str,
    user: &'a str,
    password: &'a str,
    props: &'a HashMap<String, String>,
    #[serde(rename = "readOnly")]
    read_only: bool,
    /// 세션 시간대.
    zone: &'a str,
}

// ───────────────────────── 접속 ─────────────────────────

struct Session {
    /// 중계 프로그램 안에서의 이름.
    key: String,
    host: Arc<Host>,
    dialect: Dialect,
    read_only: bool,
    /// 커밋하지 않은 변경이 있다(있을 수 있다).
    dirty: AtomicBool,
    /// MySQL에서 사용자가 `SET autocommit = 1`로 자동 커밋을 켰다.
    autocommit: AtomicBool,
    /// 여러 문장을 돌리는 중에 취소했다: 남은 문장을 돌리지 않는다. 이 표시를 보고 문장을 보낼 때까지, 표시를 세우고 취소를
    /// 보낼 때까지 쥔다: 표시를 본 뒤에 온 취소가 문장보다 먼저 가서 아무것도 멈추지 못하는 일이 없게 한다.
    stop: Mutex<bool>,
    lost: AtomicBool,
    /// 사용자의 문장을 돌리는 중이다(끝나야 커밋하지 않은 변경이 있는지 안다): 앱을 닫기 전에 묻는다.
    busy: AtomicBool,
    /// MySQL의 XA 문장을 돌린 접속이다. 준비된(XA PREPARE) 트랜잭션은 세션에서 떨어져 나가 서버의 "트랜잭션 열림" 표시가
    /// 꺼지지만 변경과 잠금은 서버에 남는다: 이 접속에서는 그 표시로 dirty를 끄지 않는다.
    xa: AtomicBool,
    /// 화면에 보일 세션 시간대와, 서버에 실제로 맞춰진 값(사용자가 SQL로 바꾸면 따라간다).
    zone: Mutex<String>,
    applied_zone: Mutex<String>,
    /// 한 번에 한 가지 일만 한다. 목록을 읽은 뒤의 조용한 롤백(`release`)이 그 사이에 끼어든 사용자의 변경을
    /// 되돌리는 일이 없게, 명령 하나가 "돌리고 → 상태를 정하는" 동안 쥔다. 취소와 끊기는 이 차례를 기다리지 않는다.
    turn: Mutex<()>,
    /// 마지막으로 쓴 때(DB에 요청을 보냈거나 사용자가 그 항목에서 글쇠·마우스를 썼다).
    used: Mutex<Instant>,
}

static SESSIONS: LazyLock<Mutex<HashMap<u32, Arc<Session>>>> = LazyLock::new(Default::default);
static NEXT: AtomicU32 = AtomicU32::new(1);

/// 요청이 쓸 접속을 찾는다. 찾은 때를 "쓴 때"로 적는다: 차례를 기다리는 사이에 쓰지 않는 접속으로 보아 끊지 않게
/// (살핌 스레드는 같은 잠금 아래에서 다시 보고 지운다).
fn session(handle: u32) -> Result<Arc<Session>, String> {
    let sessions = lock(&SESSIONS);
    let session = sessions.get(&handle).cloned().ok_or_else(|| "접속이 끊겼습니다. 다시 접속해 주세요.".to_string())?;
    session.touch();
    Ok(session)
}

/// 화면이 새로 뜬 횟수. 접속하는 사이에 화면이 새로 떴으면 그 접속에는 주인이 없다.
static EPOCH: AtomicU64 = AtomicU64::new(0);

/// 열려 있는 접속 수(업데이트가 실행 환경 폴더를 바꿔도 되는지 볼 때 쓴다).
pub fn connected() -> usize {
    lock(&SESSIONS).len()
}

/// 접속하는 중인 요청 수. 그동안에는 중계 프로그램을 내리지 않는다.
static OPENING: AtomicUsize = AtomicUsize::new(0);

struct Opening;

impl Opening {
    fn begin() -> Opening {
        OPENING.fetch_add(1, Ordering::SeqCst);
        Opening
    }
}

impl Drop for Opening {
    fn drop(&mut self) {
        OPENING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// 중계 프로그램을 내린다. 업데이트가 실행 환경 폴더를 바꾸기 전에 부른다(떠 있으면 그 안의 파일을 바꿀 수 없다).
/// 열린 접속이 있으면 내리지 않고 그 까닭을 돌려준다. 다음에 접속할 때 새로 뜬다.
pub fn stop_host() -> Result<(), String> {
    let mut slot = lock(&HOST);
    if connected() > 0 {
        return Err("DB에 접속해 있습니다. 접속을 끊은 뒤 다시 시도해 주세요.".into());
    }
    // 접속하는 쪽은 이 수를 올린 뒤에 중계 프로그램을 찾으므로(HOST 잠금), 여기서 0이면 내려도 접속이 끊기지 않는다.
    if OPENING.load(Ordering::SeqCst) > 0 {
        return Err("DB에 접속하는 중입니다. 잠시 뒤에 다시 시도해 주세요.".into());
    }
    if let Some(host) = slot.take() {
        host.dead.store(true, Ordering::SeqCst);
        let mut child = lock(&host.child);
        let _ = child.kill();
        let _ = child.wait();
    }
    Ok(())
}

/// 커밋하지 않은 변경이 있거나 문장을 돌리는 중인 접속 수(앱을 닫기 전에 물을지 볼 때 쓴다).
pub fn unsaved() -> usize {
    let open = |session: &&Arc<Session>| (session.dirty.load(Ordering::SeqCst) || session.busy.load(Ordering::SeqCst)) && !session.lost.load(Ordering::SeqCst);
    lock(&SESSIONS).values().filter(open).count()
}

/// 문장을 돌리는 동안 세운 표시를 내린다.
struct Busy<'a>(&'a Session);

impl<'a> Busy<'a> {
    fn of(session: &'a Session) -> Busy<'a> {
        session.busy.store(true, Ordering::SeqCst);
        Busy(session)
    }
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.busy.store(false, Ordering::SeqCst);
    }
}

const LOST: &str = "접속이 끊겼습니다.";

/// 화면에 보일 오류 글. 접속이 끊겨서 난 오류면 그 말을 앞에 적는다(화면은 이 말을 보고 접속 화면으로 돌아간다).
fn told(session: &Session, failure: Failure) -> String {
    if session.dialect == Dialect::Sqlite && !session.lost.load(Ordering::SeqCst) {
        return format!("{}{}", failure.message, sqlite_hint(&failure));
    }
    if session.lost.load(Ordering::SeqCst) && !failure.message.contains(LOST) && !failure.message.contains("실행 환경이 종료되었습니다") {
        format!("{LOST} 커밋하지 않은 변경은 서버가 되돌렸습니다. ({})", failure.message.lines().next().unwrap_or("").trim())
    } else {
        failure.message
    }
}

impl Session {
    fn call(&self, op: &str, request: Value, wait: Option<Duration>) -> Result<Value, Failure> {
        self.call_holding(op, request, wait, None)
    }

    fn call_holding(&self, op: &str, mut request: Value, wait: Option<Duration>, held: Option<MutexGuard<'_, bool>>) -> Result<Value, Failure> {
        if self.lost.load(Ordering::SeqCst) {
            return Err(Failure::host("접속이 끊겼습니다. 다시 접속해 주세요."));
        }
        request["op"] = json!(op);
        request["session"] = json!(self.key);
        self.touch();
        let answer = self.host.call_holding(request, wait, held);
        // 오래 걸린 문장이 끝난 때부터 다시 센다.
        self.touch();
        if answer.as_ref().is_err_and(|failure| failure.lost) {
            self.lost.store(true, Ordering::SeqCst);
        }
        answer
    }

    fn touch(&self) {
        *lock(&self.used) = Instant::now();
    }

    /// 쓰지 않은 시간.
    fn idle(&self) -> Duration {
        lock(&self.used).elapsed()
    }

    /// 앱이 만든 조회(목록·상태)를 돌려 첫 결과의 줄을 글자로 받는다.
    fn query(&self, sql: &str, params: &[&str], page: u32, cell: Option<u32>) -> Result<(Vec<Vec<Option<String>>>, bool), Failure> {
        let mut request = json!({ "sql": sql, "params": params, "page": page });
        if let Some(cell) = cell {
            request["cell"] = json!(cell);
        }
        let answer = self.call("exec", request, None)?;
        let first = &answer["results"][0];
        let rows = first["rows"].as_array().map(|rows| rows.iter().map(|row| row.as_array().map(|cells| cells.iter().map(cell_text).collect()).unwrap_or_default()).collect()).unwrap_or_default();
        Ok((rows, first["more"].as_bool() == Some(true)))
    }

    /// 조회만 한 뒤 트랜잭션을 놓는다(MySQL). 커밋하지 않은 변경이 있으면 건드리지 않는다.
    fn release(&self) {
        if self.dialect == Dialect::MySql && !self.dirty.load(Ordering::SeqCst) && !self.autocommit.load(Ordering::SeqCst) {
            let _ = self.call("rollback", json!({}), None);
        }
    }

    fn state(&self) -> State {
        State { dirty: self.dirty.load(Ordering::SeqCst), autocommit: self.autocommit.load(Ordering::SeqCst), lost: self.lost.load(Ordering::SeqCst), zone: lock(&self.zone).clone() }
    }

    /// 사용자가 SQL로 세션 시간대를 바꿨으면 화면에 보일 값을 따라 바꾼다.
    fn zone_now(&self, now: &str) {
        let now = now.trim();
        let mut applied = lock(&self.applied_zone);
        if !now.is_empty() && *applied != now {
            *applied = now.to_string();
            *lock(&self.zone) = now.to_string();
        }
    }
}

fn cell_text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        Value::Object(map) => map.get("s").or_else(|| map.get("x")).and_then(Value::as_str).map(str::to_string),
        other => Some(other.to_string()),
    }
}

/// 접속의 지금 상태. 화면은 `dirty`로 창의 색을 바꾼다.
#[derive(Serialize, Clone)]
pub struct State {
    dirty: bool,
    autocommit: bool,
    lost: bool,
    /// 세션 시간대(화면에 보일 글).
    zone: String,
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work).await.map_err(|e| e.to_string())?
}

/// 접속 주소(JDBC URL).
fn target(info: &ConnInfo) -> String {
    if info.kind == SQLITE {
        return format!("jdbc:sqlite:{}", info.database);
    }
    if !info.url.is_empty() {
        return info.url.clone();
    }
    // IPv6 주소는 대괄호로 감싼다.
    let host = if info.host.contains(':') && !info.host.starts_with('[') { format!("[{}]", info.host) } else { info.host.clone() };
    if info.kind == ORACLE {
        let port = if info.port == 0 { 1521 } else { info.port };
        if info.sid {
            format!("jdbc:oracle:thin:@{host}:{port}:{}", info.service)
        } else {
            format!("jdbc:oracle:thin:@//{host}:{port}/{}", info.service)
        }
    } else {
        let port = if info.port == 0 { 3306 } else { info.port };
        format!("jdbc:mysql://{host}:{port}/{}", info.database)
    }
}

/// 드라이버에 넘기는 속성: 앱이 정한 것 위에 사용자가 적은 추가 속성을 덮는다.
fn properties(info: &ConnInfo, driver: &Driver) -> Result<HashMap<String, String>, String> {
    let mut props: HashMap<String, String> = HashMap::new();
    let mut set = |key: &str, value: &str| {
        props.insert(key.to_string(), value.to_string());
    };
    if info.kind == ORACLE {
        set("oracle.net.CONNECT_TIMEOUT", CONNECT_TIMEOUT_MS);
        // DB 관리자가 세션 목록에서 어떤 프로그램인지 알아볼 수 있게 한다.
        set("v$session.program", "Cypher");
    } else if info.kind == SQLITE {
        // 다른 프로그램이 쓰는 동안 잠깐 기다린다.
        set("busy_timeout", "5000");
    } else {
        set("connectTimeout", CONNECT_TIMEOUT_MS);
        set("connectionAttributes", "program_name:Cypher");
        // 저장된 값을 그대로 본다: TINYINT(1)을 참·거짓으로, YEAR를 날짜로 바꾸지 않는다.
        set("tinyInt1isBit", "false");
        set("yearIsDateType", "false");
        // 고친 줄 수를 mysql 명령줄·Workbench처럼 "실제로 바뀐 줄"로 센다(기본은 조건에 맞은 줄).
        set("useAffectedRows", "true");
        // 서버가 이 PC의 파일을 읽어 가는 기능은 끈다.
        set("allowLoadLocalInfile", "false");
        set("allowUrlInLocalInfile", "false");
        set("autoDeserialize", "false");
        set("characterEncoding", "UTF-8");
        if driver.version.starts_with("5.") {
            set("useUnicode", "true");
        }
    }
    for (key, value) in vault::parse_props(&info.props)? {
        props.insert(key, value);
    }
    if info.kind == SQLITE {
        // 여는 방식은 앱이 정한다: 1은 읽기 전용, 2는 읽기·쓰기. 없는 파일을 새로 만드는 표시(4)는 넣지 않는다(경로를 잘못 적으면
        // 빈 DB가 생겨 버린다). 확장(DLL)을 불러오는 기능은 켜지 않는다: 가져온 접속 정보로도 켤 수 없어야 한다.
        for (pinned, value) in [("open_mode", if info.read_only { "1" } else { "2" }), ("enable_load_extension", "false"), ("jdbc.explicit_readonly", "false"), ("jdbc.get_generated_keys", "false")] {
            props.retain(|key, _| !key.eq_ignore_ascii_case(pinned));
            props.insert(pinned.into(), value.into());
        }
    }
    if info.kind == MYSQL {
        // 서버가 이 PC의 파일을 읽어 가거나 받은 값을 객체로 되살리는 기능은 사용자가 적어도 켜지 않는다
        // (나쁜 서버나 가로챈 서버가 PC를 건드리는 길이다).
        // 한 번에 여러 문장을 보내는 기능도 켜지 않는다: 문장 나누기·위험 확인·읽기 전용 막기는 "한 번에 한 문장"을 전제로 한다.
        for pinned in ["allowLoadLocalInfile", "allowUrlInLocalInfile", "autoDeserialize", "allowMultiQueries"] {
            props.retain(|key, _| !key.eq_ignore_ascii_case(pinned));
            props.insert(pinned.into(), "false".into());
        }
        props.retain(|key, _| !key.eq_ignore_ascii_case("allowLoadLocalInfileInPath"));
        // 결과는 글로 받는다(사용자가 바꿀 수 없다): 서버 쪽 준비된 문장을 쓰면 값이 바이너리로 와서, 시간 값을 서버가
        // 적은 그대로(초 아래 자릿수, 24시간을 넘는 TIME) 읽을 수 없고 드라이버마다 다르게 보인다.
        props.retain(|key, _| !key.eq_ignore_ascii_case("useServerPrepStmts") && !key.eq_ignore_ascii_case("useCursorFetch"));
        props.insert("useServerPrepStmts".into(), "false".into());
        props.insert("useCursorFetch".into(), "false".into());
    }
    Ok(props)
}

/// 접속 실패에 덧붙이는 도움말.
fn connect_hint(info: &ConnInfo, failure: &Failure) -> &'static str {
    let text = &failure.message;
    if info.kind == MYSQL && text.contains("Public Key Retrieval") {
        "\n서버가 암호화 접속(TLS)을 받지 않는 경우입니다. 신뢰할 수 있는 네트워크라면 접속 정보의 추가 속성에 allowPublicKeyRetrieval=true를 입력해 보세요."
    } else if info.kind == ORACLE && matches!(failure.code, 28040 | 3134) {
        "\n서버와 드라이버의 버전이 맞지 않는 경우입니다. 접속 정보에서 드라이버 버전을 바꿔 보세요."
    } else if info.kind == ORACLE && matches!(failure.code, 12505 | 12514) {
        "\n서비스 이름과 SID 중 맞는 쪽을 선택했는지 확인하세요."
    } else if info.kind == SQLITE {
        sqlite_hint(failure)
    } else {
        ""
    }
}

/// SQLite의 오류에 덧붙이는 도움말. 오류 번호의 아래 한 바이트가 큰 갈래다(그 위는 자세한 까닭).
fn sqlite_hint(failure: &Failure) -> &'static str {
    match failure.code & 0xff {
        5 | 6 => "\n다른 프로그램(또는 다른 DB 항목)이 이 파일에 쓰고 있거나 커밋하지 않은 변경이 있습니다. 그 작업을 끝낸 뒤 다시 실행하세요.",
        8 => "\n읽기 전용으로 열었거나 파일에 쓸 권한이 없습니다.",
        9 => "\n실행을 중지했습니다.",
        26 => "\nSQLite DB 파일이 아니거나 암호화된 파일입니다.",
        1 if failure.message.contains("within a transaction") || failure.message.contains("within transaction") => "\n먼저 커밋하거나 롤백한 뒤 실행하세요.",
        _ => "",
    }
}

fn dialect_for(kind: &str) -> Dialect {
    match kind {
        ORACLE => Dialect::Oracle,
        SQLITE => Dialect::Sqlite,
        _ => Dialect::MySql,
    }
}

struct Opened {
    session: Arc<Session>,
    product: String,
    driver: String,
    user: String,
    schema: String,
    /// 실제로 맞춘 세션 시간대와, 적은 대로 맞추지 못했을 때의 안내.
    zone: String,
    zone_note: String,
}

/// 접속한다. 접속 목록에는 아직 넣지 않는다.
fn establish(info: &ConnInfo, password: &str) -> Result<Opened, String> {
    let dialect = dialect_for(&info.kind);
    if dialect == Dialect::Sqlite && !Path::new(&info.database).is_file() {
        return Err(format!("DB 파일이 없습니다: {}", info.database));
    }
    let dir = runtime_dir().ok_or(MISSING)?;
    let (driver, jars) = pick_driver(&dir, info)?;
    let props = properties(info, &driver)?;
    let host = host()?;
    let key = format!("s{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let id = host.next.fetch_add(1, Ordering::Relaxed);
    let url = target(info);
    // SQLite에는 세션 시간대가 없다.
    let wanted_zone = if dialect == Dialect::Sqlite { "" } else { info.time_zone.as_str() };
    let request = OpenRequest { id, op: "open", session: &key, jars: &jars, driver_class: &driver.class, url: &url, user: &info.user, password, props: &props, read_only: info.read_only, zone: wanted_zone };
    let mut line = serde_json::to_string(&request).map_err(|e| e.to_string())?;
    let answer = host.send(id, &mut line, Some(CONNECT_WAIT), None);
    line.zeroize();
    let answer = answer.map_err(|failure| {
        // 기다리다 그만둔 것이면 중계 프로그램은 아직 접속하는 중일 수 있다: 되더라도 바로 닫게 한다(주인 없는 접속을 남기지 않는다).
        let _ = host.call(json!({ "op": "forget", "session": key }), Some(CLOSE_WAIT));
        format!("접속하지 못했습니다: {}{}", failure.message, connect_hint(info, &failure))
    })?;
    let text = |key: &str| answer[key].as_str().unwrap_or("").to_string();
    // 서버가 시간대 이름을 몰라 시차로 맞췄으면 둘 다 보인다: Asia/Seoul (+09:00).
    let applied = text("zone");
    let zone = if applied.is_empty() || applied == wanted_zone { wanted_zone.to_string() } else { format!("{wanted_zone} ({applied})") };
    let session = Arc::new(Session {
        key,
        host,
        dialect,
        read_only: info.read_only,
        dirty: AtomicBool::new(false),
        autocommit: AtomicBool::new(false),
        stop: Mutex::new(false),
        lost: AtomicBool::new(false),
        busy: AtomicBool::new(false),
        xa: AtomicBool::new(false),
        zone: Mutex::new(zone.clone()),
        applied_zone: Mutex::new(if applied.is_empty() { wanted_zone.to_string() } else { applied }),
        turn: Mutex::new(()),
        used: Mutex::new(Instant::now()),
    });
    let mut schema = match dialect {
        Dialect::Oracle => text("schema"),
        Dialect::MySql => text("catalog"),
        Dialect::Sqlite => "main".to_string(),
    };
    if dialect == Dialect::Oracle {
        // PL/SQL의 DBMS_OUTPUT 글을 받을 수 있게 켜 둔다(권한이 없으면 그냥 둔다).
        let _ = session.call("exec", json!({ "sql": "BEGIN DBMS_OUTPUT.ENABLE(NULL); END;" }), None);
        if let Ok((rows, _)) = session.query("SELECT SYS_CONTEXT('USERENV', 'CURRENT_SCHEMA') FROM DUAL", &[], 1, None) {
            if let Some(Some(current)) = rows.first().and_then(|row| row.first()) {
                schema = current.clone();
            }
        }
    }
    session.release();
    let version = text("productVersion");
    let product = text("product");
    // Oracle은 버전 글이 제품 이름을 품고 있다("Oracle Database 19c Enterprise Edition Release 19.0.0.0.0 …").
    let product = if version.to_ascii_lowercase().contains(&product.to_ascii_lowercase()) { version } else { format!("{product} {version}") };
    Ok(Opened { session, product: product.lines().next().unwrap_or("").trim().to_string(), driver: driver.version, user: text("user"), schema, zone, zone_note: text("zoneNote") })
}

/// 접속을 닫고 버린다: 되돌리고(롤백) 닫되, 서버가 답하지 않으면 소켓을 끊는다(서버가 하던 일을 되돌린다).
/// 이미 끊긴 접속도 중계 프로그램에 남은 것(접속 객체와 일꾼 스레드)을 치운다.
fn discard(session: &Session) {
    let closed = !session.lost.load(Ordering::SeqCst) && session.call("close", json!({}), Some(CLOSE_WAIT)).is_ok();
    if !closed && !session.host.dead.load(Ordering::SeqCst) {
        let _ = session.host.call(json!({ "op": "abort", "session": session.key }), Some(CLOSE_WAIT));
    }
    // 이 접속을 쥐고 차례를 기다리던 요청은 서버에 가지 않고 바로 실패한다.
    session.lost.store(true, Ordering::SeqCst);
}

// ───────────────────────── 쓰지 않는 접속 끊기 ─────────────────────────

/// 쓰지 않는 접속을 끊기까지의 시간. 환경 변수 `CYPHER_DB_IDLE_SECS`(초, 5 이상)로 바꿀 수 있다(시험에서 줄여 쓴다).
fn idle_limit() -> Duration {
    static LIMIT: LazyLock<Duration> = LazyLock::new(|| {
        let given = std::env::var("CYPHER_DB_IDLE_SECS").ok().and_then(|text| text.trim().parse::<u64>().ok());
        given.filter(|secs| *secs >= 5).map_or(IDLE_LIMIT, Duration::from_secs)
    });
    *LIMIT
}

/// 앱이 스스로 끊은 접속. 화면에 `db-closed`로 알린다.
#[derive(Serialize, Clone)]
struct Closed {
    handle: u32,
    /// idle(오래 쓰지 않았다), lost(이미 끊겨 있었다)
    why: &'static str,
    /// 쓰지 않는 접속을 끊는 시간(분).
    minutes: u64,
}

/// 오래 쓰지 않은 접속을 끊는다. 이미 끊긴 것으로 드러난 접속(요청이 실패했거나 중계 프로그램이 죽었다)도 목록에서 치운다.
/// 커밋하지 않은 변경이 있는 접속은 아무리 오래 쓰지 않았어도 끊지 않는다: 끊으면 변경이 사라진다.
/// 끊기로 한 접속은 목록에서 지운 바로 뒤, 닫기 전에 `tell`로 알린다(닫는 데 몇 초 걸릴 수 있고, 그 사이 화면이 까닭을 알아야 한다).
fn sweep(limit: Duration, tell: &dyn Fn(Closed)) {
    let held = |session: &Session| !session.lost.load(Ordering::SeqCst) && session.dirty.load(Ordering::SeqCst);
    let due: Vec<(u32, Arc<Session>)> = lock(&SESSIONS)
        .iter()
        .filter(|(_, session)| session.lost.load(Ordering::SeqCst) || (session.idle() >= limit && !held(session)))
        .map(|(handle, session)| (*handle, session.clone()))
        .collect();
    for (handle, session) in due {
        // 일하는 중인 접속(문장을 돌리거나 목록을 읽는 중)은 두었다가 다음에 본다.
        let _turn = match session.turn.try_lock() {
            Ok(turn) => turn,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => continue,
        };
        let lost = session.lost.load(Ordering::SeqCst);
        {
            // 요청은 이 잠금 아래에서 접속을 찾으며 쓴 때를 적는다: 여기서 다시 보고 지우면 그 사이로 요청이 끼어들지 못한다.
            let mut sessions = lock(&SESSIONS);
            // busy: 방금 사용자가 문장을 돌리려고 차례를 기다리고 있다.
            if session.busy.load(Ordering::SeqCst) || (!lost && (session.idle() < limit || held(&session))) {
                continue;
            }
            // 그 사이에 사용자가 끊었으면 할 일이 없다.
            if sessions.remove(&handle).is_none() {
                continue;
            }
        }
        *lock(&session.stop) = true;
        tell(Closed { handle, why: if lost { "lost" } else { "idle" }, minutes: limit.as_secs().div_ceil(60) });
        discard(&session);
    }
}

/// 쓰지 않는 접속을 살피는 스레드를 띄운다(중계 프로그램을 처음 쓸 때 한 번: 접속, 접속 테스트).
fn watch(app: &tauri::AppHandle) {
    static STARTED: Once = Once::new();
    let app = app.clone();
    STARTED.call_once(move || {
        std::thread::spawn(move || {
            let limit = idle_limit();
            let every = (limit / 4).clamp(Duration::from_secs(1), SWEEP_EVERY);
            let linger = HOST_LINGER.min(limit);
            let mut empty: Option<Instant> = None;
            loop {
                std::thread::sleep(every);
                sweep(limit, &|closed| {
                    crate::log(&format!("cypher-db: 접속 {}을(를) 끊었습니다({})", closed.handle, closed.why));
                    let _ = app.emit_to("main", "db-closed", closed);
                });
                // 접속이 하나도 없는 채로 한동안 지나면 중계 프로그램도 내린다(다음에 접속할 때 다시 뜬다).
                if connected() == 0 && OPENING.load(Ordering::SeqCst) == 0 {
                    if empty.get_or_insert_with(Instant::now).elapsed() >= linger {
                        let _ = stop_host();
                        empty = None;
                    }
                } else {
                    empty = None;
                }
            }
        });
    });
}

/// 접속을 스스로 끊기까지 남은 시간(초). `touch`면 사용자가 그 항목을 쓰고 있다는 뜻이라 처음부터 다시 센다.
/// 커밋하지 않은 변경이 있으면 끊지 않으므로 남은 시간이 없다(`None`).
#[tauri::command]
pub fn db_idle(handle: u32, touch: bool) -> Result<Option<u64>, String> {
    // 묻기만 하는 것은 쓰는 것이 아니다(`session()`은 쓴 때를 적는다).
    let session = lock(&SESSIONS).get(&handle).cloned().ok_or_else(|| "접속이 끊겼습니다. 다시 접속해 주세요.".to_string())?;
    if touch {
        session.touch();
    }
    if session.dirty.load(Ordering::SeqCst) && !session.lost.load(Ordering::SeqCst) {
        return Ok(None);
    }
    Ok(Some(idle_limit().saturating_sub(session.idle()).as_secs()))
}

/// 화면이 새로 떴다: 화면이 모르는 접속(화면을 다시 읽기 전에 열어 둔 것)을 모두 되돌리고 끊는다.
#[tauri::command]
pub async fn db_reset() -> Result<usize, String> {
    blocking(|| {
        let orphans: Vec<Arc<Session>> = {
            let mut sessions = lock(&SESSIONS);
            // 지금 접속하는 중인 것도 주인이 없다: 접속이 끝나면 스스로 닫게 한다(`db_connect`).
            EPOCH.fetch_add(1, Ordering::SeqCst);
            sessions.drain().map(|(_, session)| session).collect()
        };
        for session in &orphans {
            *lock(&session.stop) = true;
            discard(session);
        }
        Ok(orphans.len())
    })
    .await
}

#[derive(Serialize)]
pub struct Connected {
    handle: u32,
    info: ConnInfo,
    /// 서버 제품과 버전(한 줄).
    product: String,
    /// 접속에 쓴 드라이버 버전.
    driver: String,
    user: String,
    /// 지금 스키마(Oracle)나 데이터베이스(MySQL). 없으면 빈 글. SQLite는 연 파일을 가리키는 이름(main).
    schema: String,
    /// 세션 시간대(실제로 맞춘 것)와 그 안내. SQLite에는 없다(빈 글).
    zone: String,
    zone_note: String,
    /// 쓰지 않으면 스스로 끊는 시간(분).
    idle_minutes: u64,
}

/// 저장한 접속 정보로 접속한다. `password`는 저장해 둔 비밀번호가 없을 때 화면이 물어서 넘긴다.
#[tauri::command]
pub async fn db_connect(app: tauri::AppHandle, id: String, password: Option<String>) -> Result<Connected, String> {
    blocking(move || {
        let _opening = Opening::begin();
        watch(&app);
        let epoch = EPOCH.load(Ordering::SeqCst);
        let mut typed = password;
        let opened = vault::open_at(&vault::vault_path(), &id);
        let result = opened.and_then(|opened| {
            let password = typed.as_deref().filter(|p| !p.is_empty()).or(opened.password.as_deref().map(String::as_str));
            // SQLite에는 비밀번호가 없다.
            let password = if opened.info.kind == SQLITE { "" } else { password.ok_or("비밀번호를 입력하세요.")? };
            let made = establish(&opened.info, password)?;
            let handle = NEXT.fetch_add(1, Ordering::Relaxed);
            {
                let mut sessions = lock(&SESSIONS);
                if EPOCH.load(Ordering::SeqCst) == epoch {
                    sessions.insert(handle, made.session.clone());
                }
            }
            // 접속하는 사이에 화면이 새로 떴다: 이 접속을 아는 화면이 없으니 닫는다.
            if !lock(&SESSIONS).contains_key(&handle) {
                discard(&made.session);
                return Err("화면이 새로 고쳐져 접속을 끊었습니다. 다시 접속해 주세요.".into());
            }
            let idle_minutes = idle_limit().as_secs().div_ceil(60);
            Ok(Connected { handle, info: opened.info, product: made.product, driver: made.driver, user: made.user, schema: made.schema, zone: made.zone, zone_note: made.zone_note, idle_minutes })
        });
        if let Some(typed) = typed.as_mut() {
            typed.zeroize();
        }
        result
    })
    .await
}

/// 적은 그대로(저장하지 않고) 접속해 본다. 접속되면 바로 끊고 서버 이름을 돌려준다.
#[tauri::command]
pub async fn db_conn_test(app: tauri::AppHandle, input: ConnInput) -> Result<String, String> {
    blocking(move || {
        let _opening = Opening::begin();
        // 접속 테스트만 해도 중계 프로그램이 뜬다: 쓰지 않으면 내리게 살핌 스레드를 띄운다.
        watch(&app);
        let opened = vault::draft_at(&vault::vault_path(), &input)?;
        let password = opened.password.as_deref().map(String::as_str);
        let password = if opened.info.kind == SQLITE { "" } else { password.ok_or("비밀번호를 입력하세요.")? };
        let made = establish(&opened.info, password)?;
        discard(&made.session);
        if opened.info.kind == SQLITE {
            return Ok(format!("열었습니다: {} (드라이버 {})", made.product, made.driver));
        }
        let note = if made.zone_note.is_empty() { String::new() } else { format!("\n{}", made.zone_note) };
        Ok(format!("접속했습니다: {} (드라이버 {}, 시간대 {}){note}", made.product, made.driver, made.zone))
    })
    .await
}

/// 접속을 끊는다. 커밋하지 않은 변경은 되돌린다(화면이 먼저 묻는다).
#[tauri::command]
pub async fn db_disconnect(handle: u32) -> Result<(), String> {
    blocking(move || {
        let Some(session) = lock(&SESSIONS).remove(&handle) else { return Ok(()) };
        *lock(&session.stop) = true;
        discard(&session);
        Ok(())
    })
    .await
}

/// 돌고 있는 문장을 멈춘다. 여러 문장을 돌리는 중이면 남은 문장도 돌리지 않는다.
#[tauri::command]
pub async fn db_cancel(handle: u32) -> Result<(), String> {
    blocking(move || {
        let session = session(handle)?;
        let mut stop = lock(&session.stop);
        *stop = true;
        session.host.call_holding(json!({ "op": "cancel", "session": session.key }), Some(CLOSE_WAIT), Some(stop)).map(|_| ()).map_err(|e| e.message)
    })
    .await
}

#[tauri::command]
pub async fn db_commit(handle: u32) -> Result<State, String> {
    finish(handle, "commit").await
}

#[tauri::command]
pub async fn db_rollback(handle: u32) -> Result<State, String> {
    finish(handle, "rollback").await
}

async fn finish(handle: u32, op: &'static str) -> Result<State, String> {
    blocking(move || {
        let session = session(handle)?;
        let _turn = lock(&session.turn);
        if let Err(failure) = session.call(op, json!({}), None) {
            let message = told(&session, failure);
            // 커밋이 실패하면 서버가 트랜잭션을 통째로 되돌렸을 수 있다(Oracle의 지연 제약 위반 등): 남은 변경이 있는지
            // 서버에 다시 맞춘다. 맞추지 않으면 "미커밋"이 남고, 다시 누른 [커밋]이 빈 트랜잭션을 커밋해 성공으로 보인다.
            settle(&session, false, false);
            return Err(message);
        }
        session.dirty.store(false, Ordering::SeqCst);
        Ok(session.state())
    })
    .await
}

/// 지금 접속 상태(커밋하지 않은 변경, 자동 커밋, 시간대). 커밋·롤백이 실패한 뒤 화면이 상태를 다시 맞출 때 쓴다.
#[tauri::command]
pub async fn db_state(handle: u32) -> Result<State, String> {
    blocking(move || {
        let session = session(handle)?;
        Ok(session.state())
    })
    .await
}

// ───────────────────────── 왼쪽 목록 ─────────────────────────

/// 왼쪽 목록의 한 줄.
#[derive(Serialize)]
pub struct Node {
    /// schema, table, view, column
    kind: &'static str,
    name: String,
    /// 열의 자료형 같은 덧붙임 글.
    detail: String,
    comment: String,
    /// 열: 기본 키다. 스키마: 지금 스키마다.
    key: bool,
}

#[derive(Serialize)]
pub struct Listed {
    nodes: Vec<Node>,
    /// 다 보이지 않았다(너무 많다).
    more: bool,
}

fn listing(handle: u32, work: impl FnOnce(&Session) -> Result<Listed, Failure> + Send + 'static) -> impl FnOnce() -> Result<Listed, String> + Send + 'static {
    move || {
        let session = session(handle)?;
        let _turn = lock(&session.turn);
        let listed = work(&session);
        session.release();
        listed.map_err(|e| told(&session, e))
    }
}

/// 접근할 수 있는 스키마(Oracle)·데이터베이스(MySQL).
#[tauri::command]
pub async fn db_schemas(handle: u32) -> Result<Listed, String> {
    blocking(listing(handle, |session| {
        let sql = match session.dialect {
            // 볼 수 있는 테이블이나 뷰가 하나라도 있는 스키마만.
            Dialect::Oracle => "SELECT owner FROM (SELECT owner FROM all_tables UNION SELECT owner FROM all_views) ORDER BY owner",
            Dialect::MySql => "SELECT schema_name FROM information_schema.schemata ORDER BY schema_name",
            // 연 파일(main), 임시 객체를 만들었으면 temp, ATTACH로 붙인 파일들.
            Dialect::Sqlite => "SELECT name FROM pragma_database_list ORDER BY seq",
        };
        let (rows, more) = session.query(sql, &[], LIST_ROWS, None)?;
        let nodes = rows.into_iter().filter_map(|row| row.into_iter().next().flatten()).map(|name| Node { kind: "schema", name, detail: String::new(), comment: String::new(), key: false }).collect();
        Ok(Listed { nodes, more })
    }))
    .await
}

/// 그 스키마의 테이블과 뷰.
#[tauri::command]
pub async fn db_objects(handle: u32, schema: String) -> Result<Listed, String> {
    blocking(listing(handle, move |session| {
        let master;
        let sql = match session.dialect {
            Dialect::Sqlite => {
                // 스키마 이름은 값으로 묶을 수 없다. 이름이 sqlite_로 시작하는 것은 SQLite가 안에서 쓰는 테이블이다.
                master = format!("SELECT name, type, NULL FROM {}.sqlite_master WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite~_%' ESCAPE '~' ORDER BY type, name", sql::quote_name(&schema, Dialect::Sqlite));
                master.as_str()
            }
            // 휴지통에 든 것(BIN$…)은 뺀다.
            Dialect::Oracle => "SELECT table_name, table_type, comments FROM all_tab_comments WHERE owner = ? AND table_name NOT LIKE 'BIN$%' ORDER BY table_type, table_name",
            Dialect::MySql => "SELECT table_name, table_type, table_comment FROM information_schema.tables WHERE table_schema = ? ORDER BY table_type, table_name",
        };
        let params: &[&str] = if session.dialect == Dialect::Sqlite { &[] } else { &[&schema] };
        let (rows, more) = session.query(sql, params, LIST_ROWS, None)?;
        let nodes = rows
            .into_iter()
            .filter_map(|row| {
                let mut cells = row.into_iter();
                let name = cells.next().flatten()?;
                let kind = if cells.next().flatten().unwrap_or_default().to_ascii_uppercase().contains("VIEW") { "view" } else { "table" };
                // MySQL은 뷰의 설명 칸에 "VIEW"를 적어 둔다.
                let comment = cells.next().flatten().filter(|text| !(kind == "view" && text == "VIEW")).unwrap_or_default();
                Some(Node { kind, name, detail: String::new(), comment, key: false })
            })
            .collect();
        Ok(Listed { nodes, more })
    }))
    .await
}

/// Oracle 열의 자료형을 정의에 쓰는 모양으로 적는다.
fn oracle_type(data_type: &str, length: &str, precision: &str, scale: &str, chars: &str, char_used: &str) -> String {
    if data_type.contains('(') {
        return data_type.to_string(); // TIMESTAMP(6), INTERVAL DAY(2) TO SECOND(6)
    }
    match data_type {
        "VARCHAR2" | "CHAR" if char_used == "C" => format!("{data_type}({chars} CHAR)"),
        "VARCHAR2" | "CHAR" | "NVARCHAR2" | "NCHAR" => format!("{data_type}({chars})"),
        "RAW" => format!("RAW({length})"),
        "NUMBER" if !precision.is_empty() => {
            if scale.is_empty() || scale == "0" {
                format!("NUMBER({precision})")
            } else {
                format!("NUMBER({precision},{scale})")
            }
        }
        "FLOAT" if !precision.is_empty() => format!("FLOAT({precision})"),
        _ => data_type.to_string(),
    }
}

/// 그 테이블(뷰)의 열.
#[tauri::command]
pub async fn db_columns(handle: u32, schema: String, table: String) -> Result<Listed, String> {
    blocking(listing(handle, move |session| {
        let nodes = match session.dialect {
            Dialect::Oracle => {
                let sql = "SELECT c.column_name, c.data_type, c.data_length, c.data_precision, c.data_scale, c.char_length, c.char_used, c.nullable, m.comments, \
                    (SELECT 1 FROM all_constraints k JOIN all_cons_columns kc ON kc.owner = k.owner AND kc.constraint_name = k.constraint_name \
                      WHERE k.owner = c.owner AND k.table_name = c.table_name AND k.constraint_type = 'P' AND kc.column_name = c.column_name AND ROWNUM = 1) \
                    FROM all_tab_columns c LEFT JOIN all_col_comments m ON m.owner = c.owner AND m.table_name = c.table_name AND m.column_name = c.column_name \
                    WHERE c.owner = ? AND c.table_name = ? ORDER BY c.column_id";
                let (rows, _) = session.query(sql, &[&schema, &table], LIST_ROWS, None)?;
                rows.into_iter()
                    .filter_map(|row| {
                        let cell = |at: usize| row.get(at).cloned().flatten().unwrap_or_default();
                        let name = row.first().cloned().flatten()?;
                        let mut detail = oracle_type(&cell(1), &cell(2), &cell(3), &cell(4), &cell(5), &cell(6));
                        if cell(7) == "N" {
                            detail.push_str(" NOT NULL");
                        }
                        Some(Node { kind: "column", name, detail, comment: cell(8), key: !cell(9).is_empty() })
                    })
                    .collect()
            }
            Dialect::MySql => {
                let sql = "SELECT column_name, column_type, is_nullable, column_key, column_comment FROM information_schema.columns WHERE table_schema = ? AND table_name = ? ORDER BY ordinal_position";
                let (rows, _) = session.query(sql, &[&schema, &table], LIST_ROWS, None)?;
                rows.into_iter()
                    .filter_map(|row| {
                        let cell = |at: usize| row.get(at).cloned().flatten().unwrap_or_default();
                        let name = row.first().cloned().flatten()?;
                        let mut detail = cell(1);
                        if cell(2) == "NO" {
                            detail.push_str(" NOT NULL");
                        }
                        Some(Node { kind: "column", name, detail, comment: cell(4), key: cell(3) == "PRI" })
                    })
                    .collect()
            }
            Dialect::Sqlite => {
                // hidden: 1은 가상 테이블의 숨은 열, 2·3은 계산해서 만드는 열(GENERATED)이다.
                let sql = "SELECT name, type, \"notnull\", pk, hidden FROM pragma_table_xinfo(?, ?) WHERE hidden <> 1 ORDER BY cid";
                let (rows, _) = session.query(sql, &[&table, &schema], LIST_ROWS, None)?;
                rows.into_iter()
                    .filter_map(|row| {
                        let cell = |at: usize| row.get(at).cloned().flatten().unwrap_or_default();
                        let name = row.first().cloned().flatten()?;
                        let mut detail = cell(1);
                        if cell(2) == "1" {
                            detail.push_str(" NOT NULL");
                        }
                        if matches!(cell(4).as_str(), "2" | "3") && !detail.to_ascii_uppercase().contains("GENERATED") {
                            detail.push_str(" GENERATED");
                        }
                        Some(Node { kind: "column", name, detail: detail.trim().to_string(), comment: String::new(), key: cell(3) != "0" })
                    })
                    .collect()
            }
        };
        Ok(Listed { nodes, more: false })
    }))
    .await
}

/// 그 테이블(뷰)을 만드는 글(DDL).
#[tauri::command]
pub async fn db_ddl(handle: u32, schema: String, name: String, view: bool) -> Result<String, String> {
    blocking(move || {
        let session = session(handle)?;
        let _turn = lock(&session.turn);
        let found = match session.dialect {
            Dialect::Oracle => session.query("SELECT DBMS_METADATA.GET_DDL(?, ?, ?) FROM DUAL", &[if view { "VIEW" } else { "TABLE" }, &name, &schema], 1, Some(LONG_CELL)).map(|(rows, _)| rows.into_iter().next().and_then(|row| row.into_iter().next()).flatten()),
            Dialect::MySql => {
                let what = if view { "VIEW" } else { "TABLE" };
                let sql = format!("SHOW CREATE {what} {}.{}", sql::quote_name(&schema, Dialect::MySql), sql::quote_name(&name, Dialect::MySql));
                session.query(&sql, &[], 1, Some(LONG_CELL)).map(|(rows, _)| rows.into_iter().next().and_then(|row| row.into_iter().nth(1)).flatten())
            }
            Dialect::Sqlite => {
                // 만들 때 쓴 글이 그대로 남아 있다. 그 테이블의 색인과 트리거도 함께 보인다(저절로 생긴 색인은 글이 없다).
                let sql = format!(
                    "SELECT sql FROM {}.sqlite_master WHERE sql IS NOT NULL AND ((name = ? AND type IN ('table', 'view')) OR (tbl_name = ? AND type IN ('index', 'trigger'))) ORDER BY CASE type WHEN 'index' THEN 1 WHEN 'trigger' THEN 2 ELSE 0 END, name",
                    sql::quote_name(&schema, Dialect::Sqlite)
                );
                session.query(&sql, &[&name, &name], LIST_ROWS, Some(LONG_CELL)).map(|(rows, _)| {
                    let parts: Vec<String> = rows.into_iter().filter_map(|row| row.into_iter().next().flatten()).map(|text| format!("{};", text.trim_end().trim_end_matches(';'))).collect();
                    (!parts.is_empty()).then(|| parts.join("\n\n"))
                })
            }
        };
        session.release();
        let text = found.map_err(|e| told(&session, e))?.ok_or("DDL을 받지 못했습니다.")?;
        Ok(text.trim().to_string())
    })
    .await
}

// ───────────────────────── 실행 ─────────────────────────

/// 돌리기 전에 화면이 한 번 더 물어야 하는 문장.
#[derive(Serialize)]
pub struct Ask {
    /// 문장의 앞부분.
    text: String,
    reason: &'static str,
}

#[derive(Serialize)]
pub struct Problem {
    message: String,
    code: i64,
    /// 오류가 난 자리(편집기 글에서의 UTF-16 자리). 서버가 알려 줄 때만.
    position: Option<usize>,
    /// 답을 읽지 못했을 뿐이다(문장은 됐을 수 있다).
    #[serde(skip)]
    unread: bool,
}

/// 돌린 문장 하나.
#[derive(Serialize)]
pub struct Done {
    /// 편집기 글에서의 자리(UTF-16)와 시작 줄(1부터).
    start: usize,
    end: usize,
    line: usize,
    /// query, dml, ddl, commit, rollback, block, call, session, other
    kind: &'static str,
    /// 서버에 보낸 글.
    sql: String,
    ms: u64,
    /// 결과들: {kind: "rows", columns, rows, more, cursor?} 또는 {kind: "count", count}.
    results: Vec<Value>,
    warnings: Vec<String>,
    /// Oracle의 DBMS_OUTPUT 글.
    output: Option<String>,
    error: Option<Problem>,
    /// 줄이 더 있으면 같은 문장을 더 많은 줄로 다시 돌려 가져올 수 있다(결과를 열어 두지 않는 MySQL의 조회).
    requery: bool,
}

#[derive(Serialize)]
pub struct Ran {
    /// 비어 있지 않으면 아무것도 돌리지 않았다: 화면이 묻고 `confirmed`로 다시 부른다.
    confirm: Vec<Ask>,
    statements: Vec<Done>,
    /// 오류나 취소로 돌리지 않은 문장 수.
    skipped: usize,
    state: State,
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Query => "query",
        Kind::Dml => "dml",
        Kind::Ddl => "ddl",
        Kind::Commit => "commit",
        Kind::Rollback => "rollback",
        Kind::Block => "block",
        Kind::Call => "call",
        Kind::Session => "session",
        Kind::Other => "other",
    }
}

fn head(text: &str) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > 160 {
        format!("{}…", flat.chars().take(160).collect::<String>())
    } else {
        flat
    }
}

fn has_word(text: &str, word: &str) -> bool {
    text.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|part| part.eq_ignore_ascii_case(word))
}

/// 서버에 보낼 글. Oracle의 `EXEC 프로시저(…)`는 SQL*Plus 명령이라 서버가 모른다: PL/SQL 블록으로 바꿔 보낸다.
fn wire_text(statement: &sql::Statement, dialect: Dialect) -> String {
    if dialect == Dialect::Oracle && statement.kind == Kind::Call {
        let text = statement.text.trim();
        let first = text.split_whitespace().next().unwrap_or("");
        if first.eq_ignore_ascii_case("EXEC") || first.eq_ignore_ascii_case("EXECUTE") {
            let rest = text[first.len()..].trim().trim_end_matches(';').trim();
            if !rest.is_empty() && !rest.to_ascii_uppercase().starts_with("IMMEDIATE") {
                return format!("BEGIN {rest}; END;");
            }
        }
    }
    statement.text.clone()
}

/// 문장이 성공한 뒤 "커밋하지 않은 변경"을 고친다.
fn track(session: &Session, statement: &sql::Statement) {
    let dialect = session.dialect;
    // MySQL의 임시 테이블 만들기·지우기는 다른 DDL과 달리 하던 일을 커밋하지 않는다.
    let temporary = dialect == Dialect::MySql && statement.kind == Kind::Ddl && has_word(&statement.text, "TEMPORARY");
    if statement.ends_transaction(dialect) && !temporary {
        session.dirty.store(false, Ordering::SeqCst);
    }
    if statement.opens_transaction(dialect) {
        session.dirty.store(true, Ordering::SeqCst);
    }
}

/// 문장들을 돌린 뒤 상태를 서버에 맞춘다. `failed_call`은 마지막 문장이 도중에 실패했을 수 있는 프로시저 호출이라는 뜻이다.
/// 그 프로시저가 실패하기 전까지 한 변경을 여기서 되돌렸으면 참.
fn settle(session: &Session, touched_session: bool, failed_call: bool) -> bool {
    if session.lost.load(Ordering::SeqCst) {
        return false;
    }
    let mut undone = false;
    match session.dialect {
        // Oracle은 열린 트랜잭션이 있는지 바로 알려 준다(PL/SQL 블록이 안에서 커밋했는지, 조회만 했는지를 가린다).
        Dialect::Oracle => {
            if let Ok((rows, _)) = session.query("SELECT DBMS_TRANSACTION.LOCAL_TRANSACTION_ID FROM DUAL", &[], 1, None) {
                let open = rows.first().and_then(|row| row.first()).is_some_and(Option::is_some);
                session.dirty.store(open, Ordering::SeqCst);
            }
            if touched_session {
                // ALTER SESSION SET TIME_ZONE을 했을 수 있다: 시간 값을 보이는 시간대를 서버에 맞춘다.
                if let Ok(answer) = session.call("rezone", json!({}), None) {
                    session.zone_now(answer["zone"].as_str().unwrap_or(""));
                }
            }
        }
        Dialect::MySql => {
            // 서버가 마지막 답에 실어 보낸 "트랜잭션이 열려 있다" 표시를 본다. 닫혀 있으면 남은 변경이 없다:
            // 실패한 DDL도 하던 일을 커밋하고, 교착 상태는 통째로 되돌리며, 자동 커밋을 켰으면 문장마다 커밋된다.
            // (열려 있다고 변경이 있는 것은 아니다. 조회만 해도 열린다.)
            // 변경이 없다고 알고 있으면 묻지 않는다(이 요청은 서버의 경고 목록을 비운다).
            if session.dirty.load(Ordering::SeqCst) && !session.xa.load(Ordering::SeqCst) {
                if let Ok(answer) = session.call("state", json!({}), None) {
                    if answer["txn"].as_bool() == Some(false) {
                        session.dirty.store(false, Ordering::SeqCst);
                    }
                }
            }
            if touched_session {
                if let Ok((rows, _)) = session.query("SELECT @@autocommit, @@session.time_zone", &[], 1, None) {
                    let cell = |at: usize| rows.first().and_then(|row| row.get(at)).and_then(|cell| cell.as_deref()).unwrap_or("");
                    session.autocommit.store(cell(0) == "1", Ordering::SeqCst);
                    session.zone_now(cell(1));
                }
            }
            // 변경이 없던 접속에서 실패한 프로시저는 그때까지 한 변경을 열린 트랜잭션에 남긴다. 아래에서 되돌리므로 그 사실을 알린다.
            // 자동 커밋을 켠 접속은 되돌리지 않으므로 커밋하지 않은 변경으로 적는다(프로시저가 START TRANSACTION을 했다).
            if failed_call && !session.dirty.load(Ordering::SeqCst) && session.call("state", json!({}), None).is_ok_and(|answer| answer["txn"].as_bool() == Some(true)) {
                undone = !session.autocommit.load(Ordering::SeqCst);
                session.dirty.store(!undone, Ordering::SeqCst);
            }
            session.release();
        }
        // 열린 트랜잭션이 있으면 커밋하지 않은 변경(이나 사용자가 BEGIN으로 잡은 잠금)이 있다.
        Dialect::Sqlite => {
            if let Ok(answer) = session.call("state", json!({}), None) {
                if let Some(open) = answer["txn"].as_bool() {
                    session.dirty.store(open, Ordering::SeqCst);
                }
            }
        }
    }
    undone
}

fn refuse_read_only(session: &Session, statements: &[sql::Statement]) -> Result<(), String> {
    if !session.read_only {
        return Ok(());
    }
    match statements.iter().find(|statement| !statement.read_only_ok(session.dialect)) {
        Some(statement) => Err(format!("읽기 전용 접속에서는 조회만 실행할 수 있습니다: {}", head(&statement.text))),
        None => Ok(()),
    }
}

/// `stop`은 멈춤 표시를 보고 쥔 것이다: 문장을 보내면 놓는다.
fn execute(session: &Session, statement: &sql::Statement, places: &mut sql::Places, page: u32, stop: MutexGuard<'_, bool>) -> Done {
    let dialect = session.dialect;
    // Oracle은 결과를 열어 두고 이어 읽는다. MySQL은 서버에 줄 수를 정해 주고 다 받은 뒤 닫는다
    // (열어 두면 그 접속으로 다른 문장을 돌릴 수 없고, 서버 쪽 커서는 결과 전체를 임시 테이블로 만든다).
    let keep = dialect == Dialect::Oracle;
    // DBMS_OUTPUT은 문장마다 걷는다: 블록뿐 아니라 DML의 트리거, 조회가 부른 함수도 줄을 남기고,
    // 걷지 않으면 다음 블록의 출력에 섞여 나온다.
    let output = dialect == Dialect::Oracle;
    // 줄을 잠그는 조회(FOR UPDATE)는 서버에 줄 수를 정해 주지 않는다: MySQL은 읽은 줄만 잠그므로 앞의 몇 줄만 잠기게 된다.
    let whole = dialect == Dialect::MySql && statement.locks(dialect);
    let text = wire_text(statement, dialect);
    let rewritten = text != statement.text;
    let begin = dialect == Dialect::Sqlite && statement.needs_begin();
    let answer = session.call_holding("exec", json!({ "sql": text, "page": page, "keep": keep, "output": output, "whole": whole, "begin": begin }), None, Some(stop));
    let (start, line) = places.at(statement.start);
    let (end, _) = places.at(statement.end);
    let mut done = Done {
        start,
        end,
        line,
        kind: kind_name(statement.kind),
        sql: text,
        ms: 0,
        results: Vec::new(),
        warnings: Vec::new(),
        output: None,
        error: None,
        requery: false,
    };
    match answer {
        Ok(mut answer) => {
            done.ms = answer["ms"].as_u64().unwrap_or(0);
            done.results = answer["results"].as_array_mut().map(std::mem::take).unwrap_or_default();
            done.warnings = answer["warnings"].as_array().map(|list| list.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
            done.output = answer["output"].as_str().map(str::to_string);
            done.requery = !keep && statement.kind == Kind::Query && !statement.locks(dialect);
            if dialect == Dialect::Sqlite && statement.kind != Kind::Dml {
                // SQLite는 "마지막으로 바뀐 줄 수"를 돌려주어, 줄을 바꾸지 않는 문장 뒤에도 앞 문장의 수가 온다.
                for result in done.results.iter_mut().filter(|result| result["kind"] == "count") {
                    result["count"] = json!(0);
                }
            }
            track(session, statement);
        }
        Err(failure) => {
            // 서버가 알려 준 자리는 보낸 글에서의 글자 번호다: 글을 바꿔 보냈으면 맞지 않는다.
            let position = failure.position.filter(|_| !rewritten).map(|at| done.start + at).filter(|at| *at <= done.end);
            let hint = if dialect == Dialect::Sqlite { sqlite_hint(&failure) } else { "" };
            done.error = Some(Problem { message: format!("{}{hint}", failure.message), code: failure.code, position, unread: failure.unread });
            // 답을 읽지 못한 문장은 됐을 수도 있다: 변경이 남았다고 보고 서버에 물어 맞춘다(`settle`). 없다고 보면 되돌려 버릴 수 있다.
            if failure.unread && statement.opens_transaction(dialect) {
                session.dirty.store(true, Ordering::SeqCst);
            }
            // 오류로 끝난 블록이 그 전에 찍은 줄이 정작 필요한 줄이다.
            if output && !session.lost.load(Ordering::SeqCst) {
                done.output = session.call("output", json!({}), None).ok().and_then(|answer| answer["output"].as_str().map(str::to_string));
            }
        }
    }
    done
}

/// 편집기의 글을 돌린다.
///
/// mode: "all"(전체), "selection"(start~end로 고른 부분), "current"(start 자리의 커서가 놓인 문장). 자리는 UTF-16이다.
/// 위험한 문장이 있고 `confirmed`가 아니면 돌리지 않고 `confirm`에 담아 돌려준다.
/// 오류가 난 문장에서 멈춘다(뒤 문장은 돌리지 않는다).
#[tauri::command]
pub async fn db_run(handle: u32, source: String, start: usize, end: usize, mode: String, confirmed: bool, page: Option<u32>) -> Result<Ran, String> {
    blocking(move || {
        let session = session(handle)?;
        let _busy = Busy::of(&session);
        // 차례를 기다리는 동안 누른 [중지]도 듣는다: 표시는 기다리기 전에 내린다.
        *lock(&session.stop) = false;
        let _turn = lock(&session.turn);
        let dialect = session.dialect;
        let page = page.unwrap_or(PAGE).clamp(1, MAX_PAGE);
        let statements: Vec<sql::Statement> = match mode.as_str() {
            "all" => sql::split(&source, dialect),
            "selection" => {
                let from = sql::utf16_to_byte(&source, start.min(end));
                let to = sql::utf16_to_byte(&source, start.max(end));
                let mut picked = sql::split(&source[from..to], dialect);
                for statement in &mut picked {
                    statement.start += from;
                    statement.end += from;
                }
                picked
            }
            _ => {
                let all = sql::split(&source, dialect);
                let at = sql::statement_at(&all, &source, sql::utf16_to_byte(&source, start));
                at.and_then(|at| all.into_iter().nth(at)).into_iter().collect()
            }
        };
        if statements.is_empty() {
            return Err("실행할 문장이 없습니다.".into());
        }
        if statements.len() > MAX_STATEMENTS {
            return Err(format!("한 번에 {MAX_STATEMENTS}개 문장까지 실행합니다(지금 {}개).", statements.len()));
        }
        refuse_read_only(&session, &statements)?;
        if let Some((statement, name)) = statements.iter().find_map(|statement| statement.unbound(dialect).map(|name| (statement, name))) {
            return Err(format!("값이 지정되지 않은 바인드 변수({name})가 있습니다. SQLite는 이것을 NULL로 보므로 실행하지 않았습니다. 값을 직접 입력해 주세요: {}", head(&statement.text)));
        }
        if !confirmed {
            let confirm: Vec<Ask> = statements
                .iter()
                .filter_map(|statement| {
                    let reason = match statement.risk(dialect)? {
                        Risk::NoWhere => "WHERE가 없어 테이블의 모든 행이 변경되거나 삭제됩니다.",
                        Risk::Drop if dialect == Dialect::Sqlite => "객체를 삭제합니다(DROP). 커밋하면 되돌릴 수 없습니다.",
                        Risk::Drop => "객체를 삭제합니다(DROP). 되돌릴 수 없습니다.",
                        Risk::Truncate => "테이블의 모든 행을 삭제합니다(TRUNCATE). 되돌릴 수 없습니다.",
                    };
                    Some(Ask { text: head(&statement.text), reason })
                })
                .collect();
            if !confirm.is_empty() {
                return Ok(Ran { confirm, statements: Vec::new(), skipped: 0, state: session.state() });
            }
        }
        let mut done: Vec<Done> = Vec::with_capacity(statements.len());
        let mut places = sql::Places::new(&source);
        let mut touched_session = false;
        // 오류로 끝난 문장이 커밋하지 않은 변경이 있을 때 돌았으면 그 문장의 종류.
        let mut failed_over: Option<Kind> = None;
        // 변경이 없던 접속에서 프로시저 호출이 오류로 끝났다.
        let mut failed_call = false;
        for statement in &statements {
            let stop = lock(&session.stop);
            if *stop {
                break;
            }
            if dialect == Dialect::MySql && statement.first_word(dialect) == "XA" {
                session.xa.store(true, Ordering::SeqCst);
            }
            let held = session.dirty.load(Ordering::SeqCst);
            let one = execute(&session, statement, &mut places, page, stop);
            let failed = one.error.is_some();
            // 답을 읽지 못한 것은 실패한 것이 아닐 수 있어 앞의 변경이 어떻게 됐다고 말하지 않는다.
            let known = one.error.as_ref().is_some_and(|problem| !problem.unread);
            failed_over = (known && held).then_some(statement.kind);
            failed_call = known && !held && (statement.kind == Kind::Call || statement.first_word(dialect) == "EXECUTE");
            touched_session |= statement.kind == Kind::Session && !failed;
            done.push(one);
            if failed {
                break;
            }
        }
        let undone = settle(&session, touched_session, failed_call);
        if let Some(problem) = done.last_mut().and_then(|one| one.error.as_mut()).filter(|_| undone) {
            problem.message.push_str("\n▲ 오류가 발생하기 전까지 프로시저가 변경한 내용은 롤백했습니다.");
        }
        // 앞서 한 변경까지 없어졌거나 커밋된 것을 말없이 넘기지 않는다: 그 뒤의 [커밋]은 할 일이 없어도 성공으로 보인다.
        if let (Some(kind), Some(problem)) = (failed_over, done.last_mut().and_then(|one| one.error.as_mut())) {
            if !session.dirty.load(Ordering::SeqCst) && !session.lost.load(Ordering::SeqCst) {
                problem.message.push_str(lost_changes(dialect, kind, problem.code));
            }
        }
        Ok(Ran { confirm: Vec::new(), skipped: statements.len() - done.len(), statements: done, state: session.state() })
    })
    .await
}

/// 커밋하지 않은 변경이 있던 접속에서 문장이 오류로 끝난 뒤 열린 트랜잭션이 없을 때의 안내.
/// - SQLite: 쓰는 문장을 중지하거나 디스크가 가득 차면 트랜잭션이 통째로 되돌아간다.
/// - MySQL: 교착 상태도 통째로 되돌린다. DDL은 실패해도 그 앞에서 하던 일을 커밋한다. 프로시저는 안에서 커밋했을 수도 롤백했을
///   수도 있고(START TRANSACTION·DDL도 커밋한다), LOCK TABLES 같은 문장도 스스로 커밋한다: 어느 쪽인지 알 수 없으면 단정하지 않는다.
/// - Oracle: DDL은 실패해도 그 앞에서 커밋한다(다른 문장은 그 문장만 되돌린다).
fn lost_changes(dialect: Dialect, kind: Kind, code: i64) -> &'static str {
    const UNDONE: &str = "\n▲ 앞서 실행한 커밋하지 않은 변경도 함께 되돌아갔습니다. 다시 실행해야 합니다.";
    match (dialect, kind) {
        (Dialect::Oracle | Dialect::MySql, Kind::Ddl) => "\n▲ 앞서 실행한 커밋하지 않은 변경은 커밋됐습니다(DDL은 실패해도 그 앞에서 커밋합니다).",
        (Dialect::Sqlite, _) => UNDONE,
        (Dialect::MySql, Kind::Dml | Kind::Query) if code == MYSQL_DEADLOCK => UNDONE,
        (Dialect::MySql, _) => "\n▲ 앞서 실행한 변경은 이미 커밋됐거나 되돌아갔을 수 있습니다. 다시 실행하기 전에 데이터를 확인하세요.",
        _ => "",
    }
}

/// 교착 상태(ER_LOCK_DEADLOCK): 서버가 트랜잭션을 통째로 되돌린다.
const MYSQL_DEADLOCK: i64 = 1213;

/// 조회 하나만 든 글인지 본다(다시 돌리기·내보내기는 조회에만 쓴다).
fn single_query(session: &Session, text: &str) -> Result<sql::Statement, String> {
    let mut statements = sql::split(text, session.dialect);
    if statements.len() != 1 || statements[0].kind != Kind::Query || statements[0].locks(session.dialect) {
        return Err("조회 문장 하나에만 쓸 수 있습니다.".into());
    }
    Ok(statements.remove(0))
}

/// 조회를 더 많은 줄로 다시 돌린다(MySQL의 "더 가져오기").
#[tauri::command]
pub async fn db_requery(handle: u32, sql: String, page: u32) -> Result<Ran, String> {
    blocking(move || {
        let session = session(handle)?;
        let _busy = Busy::of(&session);
        *lock(&session.stop) = false;
        let _turn = lock(&session.turn);
        let statement = single_query(&session, &sql)?;
        let stop = lock(&session.stop);
        if *stop {
            return Err("실행을 중지했습니다.".into());
        }
        let done = execute(&session, &statement, &mut sql::Places::new(&sql), page.clamp(1, MAX_PAGE), stop);
        settle(&session, false, false);
        Ok(Ran { confirm: Vec::new(), statements: vec![done], skipped: 0, state: session.state() })
    })
    .await
}

#[derive(Serialize)]
pub struct Fetched {
    rows: Value,
    more: bool,
}

/// 열어 둔 결과에서 다음 줄들을 읽는다(Oracle).
#[tauri::command]
pub async fn db_fetch(handle: u32, cursor: u64, page: Option<u32>) -> Result<Fetched, String> {
    blocking(move || {
        let session = session(handle)?;
        let _turn = lock(&session.turn);
        let mut answer = session.call("fetch", json!({ "cursor": cursor, "page": page.unwrap_or(PAGE).clamp(1, MAX_PAGE) }), None).map_err(|e| told(&session, e))?;
        Ok(Fetched { rows: answer["rows"].take(), more: answer["more"].as_bool() == Some(true) })
    })
    .await
}

/// 열어 둔 결과를 닫는다(결과 탭을 닫았다).
#[tauri::command]
pub async fn db_cursor_close(handle: u32, cursor: u64) -> Result<(), String> {
    blocking(move || {
        let Ok(session) = session(handle) else { return Ok(()) };
        let _ = session.call("closeCursor", json!({ "cursor": cursor }), None);
        Ok(())
    })
    .await
}

#[derive(Serialize)]
pub struct Exported {
    path: String,
    rows: u64,
    ms: u64,
}

/// 조회 결과 전체를 CSV 파일로 내보낸다(문장을 다시 돌려 파일로 바로 쓴다). 저장 창을 닫으면 None.
#[tauri::command]
pub async fn db_export(handle: u32, sql: String, name: String) -> Result<Option<Exported>, String> {
    blocking(move || {
        let session = session(handle)?;
        let statement = single_query(&session, &sql)?;
        let name: String = name.chars().filter(|c| !c.is_control() && !"\\/:*?\"<>|".contains(*c)).take(80).collect();
        let name = if name.trim().is_empty() { "결과".to_string() } else { name.trim().to_string() };
        let Some(path) = rfd::FileDialog::new().set_title("결과를 CSV로 내보내기").set_file_name(format!("{name}.csv")).add_filter("CSV", &["csv"]).save_file() else {
            return Ok(None);
        };
        let path = path.to_string_lossy().into_owned();
        // 내보내는 동안은 바쁜 것이다: 창을 닫을 때 묻는다(묻지 않고 닫으면 내보내기가 중간에 끊긴다).
        let _busy = Busy::of(&session);
        *lock(&session.stop) = false;
        let _turn = lock(&session.turn);
        let stop = lock(&session.stop);
        if *stop {
            return Err("내보내기를 중지했습니다.".into());
        }
        let answer = session.call_holding("export", json!({ "sql": statement.text, "path": path, "stream": session.dialect == Dialect::MySql }), None, Some(stop));
        session.release();
        let answer = answer.map_err(|e| told(&session, e))?;
        Ok(Some(Exported { path, rows: answer["rows"].as_u64().unwrap_or(0), ms: answer["ms"].as_u64().unwrap_or(0) }))
    })
    .await
}

// ───────────────────────── 글 다루기 ─────────────────────────

fn dialect_of(kind: &str) -> Dialect {
    match kind {
        MYSQL => Dialect::MySql,
        SQLITE => Dialect::Sqlite,
        _ => Dialect::Oracle,
    }
}

/// SQL을 보기 좋게 다시 쓴다. 글이 크면(덤프 등) 오래 걸리므로 창의 스레드가 아닌 곳에서 한다.
#[tauri::command]
pub async fn db_format(text: String, kind: String) -> Result<String, String> {
    blocking(move || Ok(sql::format(&text, dialect_of(&kind)))).await
}

/// 편집기의 글 `text` 뒤에 새 문장 `sql`을 붙일 때 사이에 넣을 글(앞 문장이 끝나지 않았으면 끝 표시가 든다).
/// 무엇을 넣어도 새 문장이 따로 떨어지지 않으면(닫지 않은 주석·문자열) `None`.
#[tauri::command]
pub async fn db_joiner(text: String, sql: String, kind: String) -> Result<Option<&'static str>, String> {
    blocking(move || Ok(sql::joiner(&text, &sql, dialect_of(&kind)))).await
}

/// 편집기가 강조할 예약어.
#[tauri::command]
pub fn db_keywords(kind: String) -> Vec<&'static str> {
    sql::keywords(dialect_of(&kind))
}

/// 이름을 그 DB의 따옴표로 감싼다(필요할 때만): 목록에서 고른 이름을 편집기에 넣을 때 쓴다.
#[tauri::command]
pub fn db_quote(names: Vec<String>, kind: String) -> Vec<String> {
    let dialect = dialect_of(&kind);
    names.iter().map(|name| quote_if_needed(name, dialect)).collect()
}

/// 따옴표 없이 써도 같은 이름을 가리키면 그대로 둔다: Oracle은 대문자·숫자·`_$#`만, MySQL은 영문자·숫자·`_$`만,
/// SQLite는 거기에 한글 같은 ASCII 밖의 글자도 된다.
fn quote_if_needed(name: &str, dialect: Dialect) -> String {
    let first = name.chars().next();
    let plain = match dialect {
        Dialect::Oracle => first.is_some_and(|c| c.is_ascii_uppercase()) && name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || matches!(c, '_' | '$' | '#')),
        Dialect::MySql => first.is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '$')),
        Dialect::Sqlite => first.is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c.is_alphabetic()) && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '$') || c.is_alphanumeric()),
    };
    // 예약어와 같은 이름은 감싼다.
    if plain && !sql::keywords(dialect).iter().any(|word| word.eq_ignore_ascii_case(name)) {
        name.to_string()
    } else {
        sql::quote_name(name, dialect)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(kind: &str) -> ConnInfo {
        ConnInfo {
            id: "d1".into(),
            name: String::new(),
            kind: kind.into(),
            host: "db.example.com".into(),
            port: 0,
            service: "ORCL".into(),
            sid: false,
            database: "shop".into(),
            url: String::new(),
            user: "scott".into(),
            driver: String::new(),
            read_only: false,
            props: String::new(),
            time_zone: vault::DEFAULT_ZONE.into(),
            has_password: false,
        }
    }

    #[test]
    fn 접속_주소를_만든다() {
        let mut oracle = info(ORACLE);
        assert_eq!(target(&oracle), "jdbc:oracle:thin:@//db.example.com:1521/ORCL");
        oracle.sid = true;
        oracle.port = 1522;
        assert_eq!(target(&oracle), "jdbc:oracle:thin:@db.example.com:1522:ORCL");
        let mut mysql = info(MYSQL);
        assert_eq!(target(&mysql), "jdbc:mysql://db.example.com:3306/shop");
        mysql.database = String::new();
        mysql.host = "::1".into();
        assert_eq!(target(&mysql), "jdbc:mysql://[::1]:3306/");
        mysql.url = "jdbc:mysql://a,b/shop".into();
        assert_eq!(target(&mysql), "jdbc:mysql://a,b/shop");
    }

    #[test]
    fn 읽지_못한_답도_그_요청을_끝낸다() {
        let read = |line: &[u8]| read_answer(line);
        let (id, answer) = read(b"{\"id\":7,\"ok\":true,\"ms\":3}\n").unwrap();
        assert_eq!((id, answer["ok"].as_bool(), answer["ms"].as_u64()), (7, Some(true), Some(3)));
        // 반쪽 이모지(짝 없는 서로게이트), 깨진 UTF-8, 도중에 끊긴 글.
        for line in [&b"{\"id\":12,\"ok\":true,\"rows\":[[\"a\\ud83d\"]]}\n"[..], b"{\"id\":12,\"ok\":true,\"x\":\"\xf0\x9f\"}\n", b"{\"id\":12,\"ok\":tr\n"] {
            let (id, answer) = read(line).unwrap();
            assert_eq!((id, answer["ok"].as_bool(), answer["error"]["unread"].as_bool()), (12, Some(false), Some(true)));
            // 접속이 끊긴 것은 아니다.
            assert!(answer["error"]["lost"].is_null() && answer["error"]["message"].as_str().unwrap().contains("읽지 못했습니다"));
        }
        // 답이 아닌 글은 건너뛰고, 그 뒤에 붙어 온 답은 꺼낸다. 번호 없는 답은 기다리는 쪽이 없다.
        assert!(read(b"OpenJDK 64-Bit Server VM warning: x\n").is_none() && read(b"\n").is_none() && read(b"{\"id\":null,\"ok\":false}\n").is_none());
        assert_eq!(read("경고{\"id\":3,\"ok\":true}\n".as_bytes()).unwrap().0, 3);
    }

    #[test]
    fn 앞선_변경이_어떻게_됐는지_모르면_단정하지_않는다() {
        let undone = |dialect, kind, code| lost_changes(dialect, kind, code).contains("함께 되돌아갔습니다");
        assert!(undone(Dialect::Sqlite, Kind::Dml, 13) && undone(Dialect::MySql, Kind::Dml, MYSQL_DEADLOCK));
        for (kind, code) in [(Kind::Call, 1644), (Kind::Call, MYSQL_DEADLOCK), (Kind::Other, 1146), (Kind::Dml, 1205)] {
            assert!(!undone(Dialect::MySql, kind, code) && lost_changes(Dialect::MySql, kind, code).contains("확인하세요"), "{kind:?} {code}");
        }
        assert!(lost_changes(Dialect::MySql, Kind::Ddl, 1050).contains("커밋됐습니다") && lost_changes(Dialect::Oracle, Kind::Dml, 1).is_empty());
    }

    #[test]
    fn 사용자가_적은_속성이_앱의_것을_덮는다() {
        let driver = Driver { version: "9.7.0".into(), note: String::new(), class: String::new(), files: Vec::new() };
        let mut mysql = info(MYSQL);
        mysql.props = "connectTimeout=3000\nallowPublicKeyRetrieval=true".into();
        let props = properties(&mysql, &driver).unwrap();
        assert_eq!(props["connectTimeout"], "3000");
        assert_eq!(props["allowPublicKeyRetrieval"], "true");
        assert_eq!(props["allowLoadLocalInfile"], "false");
        assert!(!props.contains_key("useUnicode"));
        let old = Driver { version: "5.1.49".into(), ..driver };
        assert_eq!(properties(&info(MYSQL), &old).unwrap()["useUnicode"], "true");
        let oracle = properties(&info(ORACLE), &old).unwrap();
        assert_eq!(oracle["v$session.program"], "Cypher");
        assert!(!oracle.contains_key("connectTimeout"));
        assert!(!oracle.contains_key("useServerPrepStmts"));
    }

    #[test]
    fn mysql의_결과는_늘_글로_받는다() {
        // 시간 값을 서버가 적은 그대로 읽으려면 바이너리 결과(서버 쪽 준비된 문장)를 쓰지 않아야 한다.
        let driver = Driver { version: "9.7.0".into(), note: String::new(), class: String::new(), files: Vec::new() };
        let mut mysql = info(MYSQL);
        mysql.props = "useserverprepstmts=true
useCursorFetch=true".into();
        let props = properties(&mysql, &driver).unwrap();
        assert_eq!(props["useServerPrepStmts"], "false");
        assert_eq!(props["useCursorFetch"], "false");
        assert!(!props.contains_key("useserverprepstmts"));
    }

    #[test]
    fn sqlite는_파일을_열고_여는_방식은_앱이_정한다() {
        let mut lite = info(SQLITE);
        lite.database = "C:\\자료\\app.db".into();
        assert_eq!(target(&lite), "jdbc:sqlite:C:\\자료\\app.db");
        lite.props = "OPEN_MODE=6\nenable_load_extension=true\nforeign_keys=true\nbusy_timeout=100".into();
        let driver = Driver { version: "3.55.0".into(), note: String::new(), class: String::new(), files: Vec::new() };
        let props = properties(&lite, &driver).unwrap();
        assert_eq!((props["open_mode"].as_str(), props["enable_load_extension"].as_str(), props["foreign_keys"].as_str(), props["busy_timeout"].as_str()), ("2", "false", "true", "100"));
        assert!(!props.contains_key("OPEN_MODE") && !props.contains_key("connectTimeout"));
        lite.read_only = true;
        assert_eq!(properties(&lite, &driver).unwrap()["open_mode"], "1");
        // 없는 파일은 중계 프로그램을 띄우기 전에 알린다.
        assert!(establish(&lite, "").err().unwrap().starts_with("DB 파일이 없습니다"));
    }

    #[test]
    fn oracle_열의_자료형을_적는다() {
        assert_eq!(oracle_type("VARCHAR2", "80", "", "", "20", "C"), "VARCHAR2(20 CHAR)");
        assert_eq!(oracle_type("VARCHAR2", "20", "", "", "20", "B"), "VARCHAR2(20)");
        assert_eq!(oracle_type("NVARCHAR2", "40", "", "", "20", "C"), "NVARCHAR2(20)");
        assert_eq!(oracle_type("NUMBER", "22", "", "", "0", ""), "NUMBER");
        assert_eq!(oracle_type("NUMBER", "22", "10", "0", "0", ""), "NUMBER(10)");
        assert_eq!(oracle_type("NUMBER", "22", "10", "2", "0", ""), "NUMBER(10,2)");
        assert_eq!(oracle_type("TIMESTAMP(6)", "11", "", "6", "0", ""), "TIMESTAMP(6)");
        assert_eq!(oracle_type("DATE", "7", "", "", "0", ""), "DATE");
        assert_eq!(oracle_type("RAW", "16", "", "", "0", ""), "RAW(16)");
    }

    #[test]
    fn oracle의_exec는_블록으로_바꿔_보낸다() {
        let one = |text: &str| sql::split(text, Dialect::Oracle).remove(0);
        assert_eq!(wire_text(&one("exec pkg.run(1, 'a');"), Dialect::Oracle), "BEGIN pkg.run(1, 'a'); END;");
        assert_eq!(wire_text(&one("EXECUTE proc"), Dialect::Oracle), "BEGIN proc; END;");
        assert_eq!(wire_text(&one("CALL proc(1)"), Dialect::Oracle), "CALL proc(1)");
        assert_eq!(wire_text(&one("SELECT 1 FROM dual"), Dialect::Oracle), "SELECT 1 FROM dual");
    }

    #[test]
    fn 이름은_필요할_때만_따옴표로_감싼다() {
        assert_eq!(quote_if_needed("EMP", Dialect::Oracle), "EMP");
        assert_eq!(quote_if_needed("EMP_2$", Dialect::Oracle), "EMP_2$");
        assert_eq!(quote_if_needed("Emp", Dialect::Oracle), "\"Emp\"");
        assert_eq!(quote_if_needed("주문", Dialect::Oracle), "\"주문\"");
        assert_eq!(quote_if_needed("ORDER", Dialect::Oracle), "\"ORDER\"");
        assert_eq!(quote_if_needed("orders", Dialect::MySql), "orders");
        assert_eq!(quote_if_needed("order", Dialect::MySql), "`order`");
        assert_eq!(quote_if_needed("my-table", Dialect::MySql), "`my-table`");
        assert_eq!(quote_if_needed("2024", Dialect::MySql), "`2024`");
        assert_eq!(quote_if_needed("주문_1", Dialect::Sqlite), "주문_1");
        assert_eq!(quote_if_needed("Orders", Dialect::Sqlite), "Orders");
        assert_eq!(quote_if_needed("order", Dialect::Sqlite), "\"order\"");
        assert_eq!(quote_if_needed("a b", Dialect::Sqlite), "\"a b\"");
    }

    #[test]
    fn 문장_앞부분을_한_줄로_줄인다() {
        assert_eq!(head("DELETE\n  FROM   t"), "DELETE FROM t");
        assert_eq!(head(&"가".repeat(300)).chars().count(), 161);
        assert!(has_word("create temporary table t (a int)", "TEMPORARY"));
        assert!(!has_word("create table temporary_x (a int)", "TEMPORARY"));
    }
}
