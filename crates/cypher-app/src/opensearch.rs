//! OpenSearch 항목: 저장한 접속 정보로 서버에 HTTP 요청을 보내고 답을 돌려준다. 현황 화면과 Dev Tools가 함께 쓴다(`ui/opensearch.js`).
//!
//! - 스스로 접속하지 않는다: 사용자가 [접속]을 눌렀을 때 `GET /`를 한 번 보내 서버와 계정을 확인하고, 그 뒤로는 누른 요청만 보낸다.
//!   요청마다 새로 연결하고 끝나면 끊는다(서버에 붙들고 있는 연결이 없다).
//! - 접속해 있는 동안 비밀번호(인증 머리글)는 앱의 메모리에만 있다. 화면에는 넘기지 않는다.
//! - 읽기 전용 접속이면 바꾸는 요청을 보내지 않고, 위험한 요청은 확인을 받은 뒤에 보낸다(가리는 규칙: `cypher_core::opensearch`).
//!   화면이 무엇을 보내든 여기서 다시 본다.
//! - 리다이렉트는 따라가지 않는다(계정이 다른 서버로 나가지 않게).
//! - 중지: 기다리기를 그만두고, 서버에서 돌고 있는 작업을 찾아(`X-Opaque-Id`) 취소를 요청한다.

use crate::opensearch_vault::{self as vault, ConnInfo, ConnInput, Opened};
use base64::Engine;
use cypher_core::opensearch::{self as rules, Product};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

const USER_AGENT: &str = concat!("Cypher/", env!("CARGO_PKG_VERSION"));
/// 연결을 기다리는 시간.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// 받아 오는 응답의 한도. 넘는 부분은 버리고 알린다.
const MAX_BODY: u64 = 16 << 20;
/// 보내는 본문의 한도(서버의 기본 한도와 같다).
const MAX_SEND: usize = 100 << 20;
const METHODS: [&str; 6] = ["GET", "POST", "PUT", "DELETE", "HEAD", "PATCH"];

/// 기다리는 쪽이 받는 것.
enum Event {
    Done(Result<Answer, String>),
    Cancel,
}

struct Pending {
    sender: Sender<Event>,
    stop: Arc<AtomicBool>,
}

struct Session {
    info: ConnInfo,
    /// `Authorization` 머리글의 값. 계정이 없으면 None.
    auth: Option<Zeroizing<String>>,
    agent: ureq::Agent,
    timeout: Duration,
    /// 보내고 답을 기다리는 요청들(화면이 붙인 번호로 중지한다).
    pending: Mutex<HashMap<u32, Pending>>,
}

static SESSIONS: LazyLock<Mutex<HashMap<u32, Arc<Session>>>> = LazyLock::new(Default::default);
static NEXT: AtomicU32 = AtomicU32::new(1);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn session(handle: u32) -> Result<Arc<Session>, String> {
    lock(&SESSIONS).get(&handle).cloned().ok_or_else(|| "접속이 끊겼습니다. 다시 접속해 주세요.".to_string())
}

/// 서버의 답.
#[derive(Debug, Clone, Serialize)]
pub struct Answer {
    pub status: u16,
    pub reason: String,
    pub ms: u64,
    /// 받은 바이트 수(자르기 전에 읽은 만큼).
    pub size: u64,
    pub json: bool,
    /// 응답이 너무 커서 앞부분만 받았는지.
    pub cut: bool,
    pub text: String,
    /// 실패한 답에서 뽑은 까닭.
    pub error: Option<String>,
    /// 서버가 함께 보낸 경고(곧 없어질 기능 등).
    pub warnings: Vec<String>,
}

fn agent(info: &ConnInfo, timeout: Duration) -> Result<ureq::Agent, String> {
    let mut builder = ureq::AgentBuilder::new()
        .timeout_connect(CONNECT_TIMEOUT)
        .timeout_read(timeout)
        .timeout_write(timeout)
        .redirects(0)
        // 놀고 있던 연결을 다시 쓰다 끊기면 바꾸는 요청이 갔는지 알 수 없게 된다: 요청마다 새로 연결한다.
        .max_idle_connections(0)
        .user_agent(USER_AGENT);
    if info.url.starts_with("https:") {
        builder = builder.tls_config(crate::s3::tls_config(info.insecure)?);
    }
    Ok(builder.build())
}

fn new_session(opened: Opened, typed: Option<&str>) -> Result<Session, String> {
    let Opened { info, password } = opened;
    let auth = if info.user.is_empty() {
        None
    } else {
        let password = typed.filter(|p| !p.is_empty()).or(password.as_deref().map(String::as_str)).ok_or("비밀번호를 입력하세요.")?;
        let account = Zeroizing::new(format!("{}:{password}", info.user));
        Some(Zeroizing::new(format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(account.as_bytes()))))
    };
    let timeout = Duration::from_secs(u64::from(info.timeout));
    Ok(Session { agent: agent(&info, timeout)?, info, auth, timeout, pending: Mutex::default() })
}

/// 답을 받지 못한 까닭에 흔한 실수의 도움말을 붙인다.
fn transport_text(error: &ureq::Transport, session: &Session) -> String {
    let text = crate::health::transport_text(error, session.timeout);
    let https = session.info.url.starts_with("https:");
    let detail = error.to_string();
    let hint = if text.starts_with("인증서 확인 실패") {
        "\n사내 인증서를 Windows에 설치하거나, 신뢰할 수 있는 서버라면 접속 정보에서 [인증서 확인 안 함]을 켜세요."
    } else if https && detail.contains("InvalidContentType") {
        "\n이 포트는 https가 아닌 것 같습니다. 주소를 http://로 바꿔 보세요."
    } else if !https && !text.starts_with("시간 초과") && matches!(error.kind(), ureq::ErrorKind::BadStatus | ureq::ErrorKind::BadHeader | ureq::ErrorKind::HTTP | ureq::ErrorKind::Io) {
        "\n서버가 https만 받을 수도 있습니다. 주소를 https://로 바꿔 보세요."
    } else {
        ""
    };
    format!("{text}{hint}")
}

/// 요청 하나를 보내고 답을 끝까지(한도까지) 읽는다.
fn send(session: &Session, agent: &ureq::Agent, method: &str, path: &str, body: &str, opaque: &str, stop: &AtomicBool) -> Result<Answer, String> {
    let url = rules::target(&session.info.url, path)?;
    let mut request = agent.request(method, &url).set("X-Opaque-Id", opaque);
    if let Some(auth) = &session.auth {
        request = request.set("Authorization", auth);
    }
    let started = Instant::now();
    let sent = if body.trim().is_empty() {
        request.call()
    } else if rules::is_ndjson(path) {
        // 줄마다 JSON 하나이고, 마지막 줄도 줄바꿈으로 끝나야 한다.
        request.set("Content-Type", "application/x-ndjson").send_string(&format!("{}\n", body.trim_end()))
    } else {
        request.set("Content-Type", "application/json").send_string(body)
    };
    let response = match sent {
        Ok(response) | Err(ureq::Error::Status(_, response)) => response,
        Err(ureq::Error::Transport(error)) => return Err(transport_text(&error, session)),
    };
    let (status, reason) = (response.status(), response.status_text().to_string());
    let warnings = response.all("Warning").into_iter().map(warning_text).collect();
    let mut reader = response.into_reader().take(MAX_BODY + 1);
    let mut bytes = Vec::new();
    let mut chunk = vec![0u8; 64 << 10];
    loop {
        if stop.load(Ordering::SeqCst) {
            return Err(STOPPED.into());
        }
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => bytes.extend_from_slice(&chunk[..read]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(format!("응답을 받는 중에 연결이 끊겼습니다(HTTP {status}): {e}")),
        }
    }
    let ms = started.elapsed().as_millis() as u64;
    let cut = bytes.len() as u64 > MAX_BODY;
    if cut {
        bytes.truncate(MAX_BODY as usize);
    }
    let size = bytes.len() as u64;
    let text = String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
    let json = !cut && text.trim_start().starts_with(['{', '[']);
    let error = if status >= 400 { rules::error_reason(&text) } else { None };
    Ok(Answer { status, reason, ms, size, json, cut, text, error, warnings })
}

const STOPPED: &str = "중지했습니다.";

/// `299 OpenSearch-3.7.0-… "글"`에서 글만 꺼낸다.
fn warning_text(header: &str) -> String {
    let inner = header.split_once('"').and_then(|(_, rest)| rest.rsplit_once('"')).map(|(text, _)| text);
    inner.unwrap_or(header).replace("\\\"", "\"")
}

/// `GET /`로 서버와 계정을 확인한다. 권한이 없어 버전을 볼 수 없는 계정이면 그 안내를 함께 돌려준다.
fn hello(session: &Session) -> Result<(Product, String), String> {
    let answer = send(session, &session.agent, "GET", "/", "", "cypher-hello", &AtomicBool::new(false))?;
    let why = answer.error.as_deref().map(|why| format!(": {why}")).unwrap_or_default();
    match answer.status {
        200..=299 => match rules::product(&answer.text) {
            Some(product) => Ok((product, String::new())),
            None => Err("OpenSearch의 응답이 아닙니다. 주소와 포트를 확인하세요(보통 9200. 대시보드의 5601이 아닙니다).".into()),
        },
        401 if session.auth.is_none() => Err("이 서버는 계정이 있어야 합니다(HTTP 401). 접속 정보에 사용자 이름과 비밀번호를 입력해 주세요.".into()),
        401 => Err("사용자 이름이나 비밀번호가 맞지 않습니다(HTTP 401).".into()),
        403 if session.auth.is_some() => Ok((Product { name: "OpenSearch".into(), ..Product::default() }, "이 계정은 서버 정보를 볼 권한이 없습니다. 권한이 있는 요청만 됩니다.".into())),
        300..=399 => Err(format!("서버가 다른 주소로 이동하라고 응답했습니다(HTTP {}). 주소를 확인하세요.", answer.status)),
        status => Err(format!("서버가 접속을 거부했습니다(HTTP {status}){why}")),
    }
}

/// 접속한 결과.
#[derive(Serialize)]
pub struct Connected {
    pub handle: u32,
    pub info: ConnInfo,
    pub product: Product,
    pub note: String,
}

fn connect(opened: Opened, typed: Option<&str>) -> Result<Connected, String> {
    let session = new_session(opened, typed)?;
    let (product, note) = hello(&session)?;
    let handle = NEXT.fetch_add(1, Ordering::SeqCst);
    let info = session.info.clone();
    lock(&SESSIONS).insert(handle, Arc::new(session));
    Ok(Connected { handle, info, product, note })
}

/// 저장한 접속 정보로 접속한다. `password`는 저장해 두지 않은 비밀번호(이번에만 쓴다).
#[tauri::command]
pub async fn os_connect(id: String, password: Option<String>) -> Result<Connected, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let typed = password.map(Zeroizing::new);
        connect(vault::open_at(&vault::vault_path(), &id)?, typed.as_deref().map(String::as_str))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 저장하지 않고 접속해 본다. 됐으면 서버의 이름과 버전을 적은 글.
#[tauri::command]
pub async fn os_conn_test(input: ConnInput) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let session = new_session(vault::draft_at(&vault::vault_path(), &input)?, None)?;
        let (product, note) = hello(&session)?;
        Ok(if note.is_empty() { format!("접속했습니다: {} {} · 클러스터 {}", product.name, product.version, product.cluster) } else { format!("접속했습니다. {note}") })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 접속을 끝낸다: 비밀번호를 메모리에서 지우고, 기다리던 요청은 중지한다.
#[tauri::command]
pub fn os_disconnect(handle: u32) {
    if let Some(session) = lock(&SESSIONS).remove(&handle) {
        for pending in lock(&session.pending).values() {
            pending.stop.store(true, Ordering::SeqCst);
            let _ = pending.sender.send(Event::Cancel);
        }
    }
}

/// 요청의 결과: 답이거나, 보내기 전에 확인받을 까닭.
#[derive(Debug, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Reply {
    Ask { why: String },
    Done(Answer),
}

/// [중지]를 누른 뒤 서버가 취소했다는 답을 기다리는 시간.
const CANCEL_WAIT: Duration = Duration::from_secs(2);

/// 서버에서 돌고 있는 그 요청의 작업을 찾아 취소를 요청한다. 취소했으면 참.
fn cancel_on_server(session: &Session, opaque: &str) -> bool {
    let Ok(agent) = agent(&session.info, CONNECT_TIMEOUT) else { return false };
    let go = AtomicBool::new(false);
    let ask = |method: &str, path: &str| send(session, &agent, method, path, "", "cypher-cancel", &go).ok().filter(|answer| answer.status < 300);
    let Some(listed) = ask("GET", "_tasks?group_by=none") else { return false };
    let listed: Value = serde_json::from_str(&listed.text).unwrap_or_default();
    let mut canceled = false;
    for task in listed["tasks"].as_array().into_iter().flatten() {
        let mine = task["headers"]["X-Opaque-Id"].as_str() == Some(opaque) && task["cancellable"].as_bool() == Some(true) && task["parent_task_id"].is_null();
        if let (true, Some(node), Some(id)) = (mine, task["node"].as_str(), task["id"].as_u64()) {
            canceled |= ask("POST", &format!("_tasks/{node}:{id}/_cancel")).is_some();
        }
    }
    canceled
}

fn request(session: &Arc<Session>, ticket: u32, method: &str, path: &str, body: String, pretty: bool, confirmed: bool) -> Result<Reply, String> {
    let method = method.trim().to_ascii_uppercase();
    if !METHODS.contains(&method.as_str()) {
        return Err(format!("지원하지 않는 메서드입니다: {method} ({} 중 하나)", METHODS.join("·")));
    }
    if body.len() > MAX_SEND {
        return Err(format!("본문이 너무 큽니다({}MB까지).", MAX_SEND >> 20));
    }
    rules::target(&session.info.url, path)?;
    let class = rules::classify(&method, path, &body);
    if class.writes && session.info.read_only {
        return Err(format!("읽기 전용 접속이라 보내지 않았습니다: {method} {}", path.trim()));
    }
    if let Some(why) = class.risk.filter(|_| !confirmed) {
        return Ok(Reply::Ask { why });
    }
    let mut noise = [0u8; 4];
    crate::s3_vault::random(&mut noise)?;
    let opaque = format!("cypher-{ticket}-{}", cypher_core::s3::hex(&noise));
    let (sender, receiver) = channel();
    let stop = Arc::new(AtomicBool::new(false));
    lock(&session.pending).insert(ticket, Pending { sender: sender.clone(), stop: stop.clone() });
    {
        let (session, method, path, opaque) = (session.clone(), method.clone(), path.to_string(), opaque.clone());
        std::thread::spawn(move || {
            let mut result = send(&session, &session.agent, &method, &path, &body, &opaque, &stop);
            if let Ok(answer) = &mut result {
                if pretty && answer.json {
                    if let Some(text) = rules::pretty(&answer.text) {
                        answer.text = text;
                    }
                }
            }
            let _ = sender.send(Event::Done(result));
        });
    }
    let event = receiver.recv();
    lock(&session.pending).remove(&ticket);
    match event {
        Ok(Event::Done(result)) => result.map(Reply::Done),
        Ok(Event::Cancel) => {
            // 답이 없는 서버면 취소 요청의 답도 오지 않는다: 잠깐만 기다리고, 취소는 뒤에서 이어 한다.
            let (told, heard) = channel();
            let session = session.clone();
            std::thread::spawn(move || told.send(cancel_on_server(&session, &opaque)));
            let canceled = heard.recv_timeout(CANCEL_WAIT).unwrap_or(false);
            let kept = if class.writes { " 이미 적용된 변경은 그대로 남습니다." } else { "" };
            Err(if canceled { format!("{STOPPED}{kept}") } else { format!("{STOPPED} 서버에서는 요청이 이어질 수 있습니다.{kept}") })
        }
        Err(_) => Err("요청을 보내던 작업이 중단되었습니다. 다시 실행해 주세요.".into()),
    }
}

/// 요청 하나를 보낸다. `ticket`은 화면이 붙인 번호(중지할 때 쓴다), `pretty`면 JSON 답을 들여쓰기로 정리한다(값은 바꾸지 않는다).
/// 위험한 요청은 `confirmed`가 참일 때만 보낸다.
#[tauri::command]
pub async fn os_request(handle: u32, ticket: u32, method: String, path: String, body: String, pretty: bool, confirmed: bool) -> Result<Reply, String> {
    tauri::async_runtime::spawn_blocking(move || request(&session(handle)?, ticket, &method, &path, body, pretty, confirmed)).await.map_err(|e| e.to_string())?
}

/// 보낸 요청을 중지한다(기다리던 `os_request`가 "중지했습니다"로 끝난다).
#[tauri::command]
pub fn os_cancel(handle: u32, ticket: u32) {
    let Ok(session) = session(handle) else { return };
    let pending = lock(&session.pending);
    if let Some(pending) = pending.get(&ticket) {
        pending.stop.store(true, Ordering::SeqCst);
        let _ = pending.sender.send(Event::Cancel);
    }
}

/// 그 경로로 보낼 때의 전체 주소(cURL로 복사할 때 쓴다). 계정은 들어가지 않는다.
#[tauri::command]
pub fn os_url(handle: u32, path: String) -> Result<String, String> {
    rules::target(&session(handle)?.info.url, &path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    /// 요청을 차례로 받아 정해 둔 답을 하나씩 돌려주는 서버. 받은 요청(머리줄 + 빈 줄 + 본문)들을 돌려준다.
    fn serve(answers: Vec<(&'static str, &'static str)>, delay: Duration) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for (status, body) in answers {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let (mut head, mut length) = (String::new(), 0usize);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                        break;
                    }
                    if let Some(size) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = size.trim().parse().unwrap();
                    }
                    head.push_str(&line);
                }
                let mut content = vec![0u8; length];
                reader.read_exact(&mut content).unwrap();
                seen.push(format!("{head}\r\n{}", String::from_utf8_lossy(&content)));
                std::thread::sleep(delay);
                let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nWarning: 299 OpenSearch-3 \"[types] is \\\"deprecated\\\"\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
            seen
        });
        (url, handle)
    }

    fn info(url: &str, user: &str) -> ConnInfo {
        ConnInfo { id: "o1".into(), name: String::new(), url: url.into(), user: user.into(), insecure: false, read_only: false, timeout: 5, has_password: false }
    }

    fn made(info: ConnInfo) -> Arc<Session> {
        Arc::new(new_session(Opened { info, password: None }, Some("pw")).unwrap())
    }

    const ROOT: &str = r#"{"name":"n1","cluster_name":"c","version":{"distribution":"opensearch","number":"3.7.0"}}"#;

    #[test]
    fn 접속하면_서버와_계정을_확인한다() {
        let (url, server) = serve(vec![("200 OK", ROOT)], Duration::ZERO);
        let (product, note) = hello(&made(info(&url, "admin"))).unwrap();
        assert_eq!((product.name.as_str(), product.version.as_str(), note.as_str()), ("OpenSearch", "3.7.0", ""));
        let seen = server.join().unwrap();
        assert!(seen[0].starts_with("GET / HTTP/1.1") && seen[0].contains("Authorization: Basic YWRtaW46cHc="), "{seen:?}");

        let tried = |status, body, user| {
            let (url, server) = serve(vec![(status, body)], Duration::ZERO);
            let result = hello(&made(info(&url, user)));
            server.join().unwrap();
            result
        };
        assert!(tried("401 Unauthorized", "", "admin").unwrap_err().contains("맞지 않습니다"));
        assert!(tried("401 Unauthorized", "", "").unwrap_err().contains("계정이 있어야"));
        assert!(tried("200 OK", "<html></html>", "").unwrap_err().contains("OpenSearch의 응답이 아닙니다"));
        assert!(tried("302 Found", "", "").unwrap_err().contains("다른 주소"));
        assert!(!tried("403 Forbidden", "{}", "admin").unwrap().1.is_empty());
        // 비밀번호를 저장하지 않았고 적지도 않았으면 보내지 않는다.
        assert_eq!(new_session(Opened { info: info(&url, "admin"), password: None }, None).err().unwrap(), "비밀번호를 입력하세요.");
    }

    #[test]
    fn 본문이_있는_get과_줄마다_json을_보낸다() {
        let (url, server) = serve(vec![("200 OK", r#"{"a":9007199254740993}"#), ("200 OK", "{}"), ("404 Not Found", r#"{"error":{"type":"x","reason":"없음"}}"#)], Duration::ZERO);
        let session = made(info(&url, ""));
        let Reply::Done(answer) = request(&session, 1, "get", "logs/_search", r#"{"size":1}"#.into(), true, false).unwrap() else { panic!() };
        assert_eq!((answer.status, answer.text.as_str()), (200, "{\n  \"a\": 9007199254740993\n}"));
        assert_eq!(answer.warnings, ["[types] is \"deprecated\""]);
        request(&session, 2, "POST", "_bulk", "{\"index\":{}}\n{\"a\":1}".into(), true, false).unwrap();
        let Reply::Done(answer) = request(&session, 3, "GET", "none", String::new(), true, false).unwrap() else { panic!() };
        assert_eq!((answer.status, answer.error.as_deref()), (404, Some("[x] 없음")));
        let seen = server.join().unwrap();
        assert!(seen[0].starts_with("GET /logs/_search HTTP/1.1") && seen[0].ends_with("{\"size\":1}") && seen[0].contains("Content-Type: application/json") && !seen[0].contains("Authorization"), "{}", seen[0]);
        assert!(seen[1].contains("application/x-ndjson") && seen[1].ends_with("{\"a\":1}\n"), "{}", seen[1]);
        assert!(lock(&session.pending).is_empty());
    }

    #[test]
    fn 읽기_전용이면_바꾸는_요청을_보내지_않고_위험한_요청은_먼저_묻는다() {
        // 아무도 듣지 않는 주소: 보내려 했으면 연결 오류가 난다.
        let mut only_read = info("http://127.0.0.1:1", "");
        let open = made(only_read.clone());
        only_read.read_only = true;
        let closed = made(only_read);
        assert!(request(&closed, 1, "POST", "logs/_doc", "{}".into(), true, true).unwrap_err().starts_with("읽기 전용"));
        assert!(request(&closed, 1, "GET", "logs/_search", String::new(), true, false).unwrap_err().contains("거부됐습니다"));
        assert!(matches!(request(&open, 1, "DELETE", "logs", String::new(), true, false).unwrap(), Reply::Ask { why } if why.contains("logs")));
        assert!(request(&open, 1, "DELETE", "logs", String::new(), true, true).unwrap_err().contains("거부됐습니다"));
        assert!(request(&open, 1, "TRACE", "", String::new(), true, true).unwrap_err().contains("TRACE"));
        assert!(request(&open, 1, "GET", "../a", String::new(), true, true).is_err());
    }

    #[test]
    fn 늦는_답에는_https를_권하지_않는다() {
        let failed = |status, delay| {
            let (url, server) = serve(vec![(status, "{}")], delay);
            let mut slow = info(&url, "");
            slow.timeout = 1;
            let text = request(&made(slow), 1, "GET", "_search", String::new(), true, false).unwrap_err();
            server.join().unwrap();
            text
        };
        assert_eq!(failed("200 OK", Duration::from_millis(1800)), "시간 초과(1초)");
        // HTTP로 읽을 수 없는 답이면 권한다.
        assert!(failed("이상한 답", Duration::ZERO).contains("https://로 바꿔 보세요"));
    }

    #[test]
    fn 중지하면_답을_기다리지_않는다() {
        let (url, _server) = serve(vec![("200 OK", "{}")], Duration::from_secs(9));
        let session = made(info(&url, ""));
        let waiting = {
            let session = session.clone();
            std::thread::spawn(move || {
                let started = Instant::now();
                (request(&session, 7, "GET", "_search", String::new(), true, false), started.elapsed())
            })
        };
        while lock(&session.pending).is_empty() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = lock(&session.pending)[&7].sender.send(Event::Cancel);
        // 이 서버는 첫 요청에 묶여 취소 요청에 답하지 않는다: 오래 기다리지 않고 그 사실을 알린다.
        let (result, took) = waiting.join().unwrap();
        assert!(result.unwrap_err().starts_with(&format!("{STOPPED} 서버에서는")));
        assert!(took < CANCEL_WAIT + Duration::from_secs(2), "{took:?}");
    }
}
