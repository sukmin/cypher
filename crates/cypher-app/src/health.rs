//! 헬스체크(L7 체크): 화면이 1분마다 부르면 주소에 GET을 한 번 보내고 정상인지 판정해 돌려준다.
//!
//! 주기와 알림은 화면(`ui/health.js`)이 맡는다. 여기는 요청 한 번만 한다. 리다이렉트는 따라가지 않는다(부하 분산기의 L7 체크와 같다):
//! 3xx를 정상으로 보려면 "정상 상태 코드"에 넣는다.

use std::io::Read;
use std::time::{Duration, Instant};

use cypher_core::health::{check_url, judge, Expect};
use serde::Serialize;

const USER_AGENT: &str = concat!("Cypher-HealthCheck/", env!("CARGO_PKG_VERSION"));
/// 본문에 있어야 할 글을 찾을 때 읽는 본문의 한도. 넘는 부분은 보지 않는다.
const MAX_BODY_BYTES: u64 = 1024 * 1024;
const DEFAULT_TIMEOUT_SECS: u64 = 10;
const MAX_TIMEOUT_SECS: u64 = 60;

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct HealthResult {
    /// 정상인지.
    pub ok: bool,
    /// 받은 상태 코드(응답을 받지 못했으면 없음).
    pub code: Option<u16>,
    /// 걸린 시간(밀리초).
    pub ms: u64,
    /// 정상이 아니면 그 까닭(짧게).
    pub problem: String,
}

/// 적은 것이 쓸 만한지(추가·고침 전에 화면이 부른다). 문제가 있으면 까닭.
#[tauri::command]
pub fn health_validate(url: String, expect: String) -> Result<(), String> {
    check_url(&url)?;
    Expect::parse(&expect).map(|_| ())
}

/// 주소에 GET을 한 번 보내고 판정한다. 적은 것(주소·상태 코드)이 틀렸을 때만 Err이고, 실패한 확인은 `ok: false`로 돌려준다.
#[tauri::command]
pub async fn health_check(
    url: String, expect: String, contains: String, timeout_secs: Option<u64>, insecure: Option<bool>,
) -> Result<HealthResult, String> {
    check_url(&url)?;
    let expect = Expect::parse(&expect)?;
    let timeout = Duration::from_secs(timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS).clamp(1, MAX_TIMEOUT_SECS));
    let insecure = insecure.unwrap_or(false);
    tauri::async_runtime::spawn_blocking(move || probe(url.trim(), &expect, &contains, timeout, insecure))
        .await
        .map_err(|e| format!("확인하지 못했습니다: {e}"))
}

fn probe(url: &str, expect: &Expect, contains: &str, timeout: Duration, insecure: bool) -> HealthResult {
    let started = Instant::now();
    let failed = |problem: String, code: Option<u16>, started: Instant| HealthResult {
        ok: false, code, ms: started.elapsed().as_millis() as u64, problem,
    };
    let mut builder = ureq::AgentBuilder::new().timeout(timeout).redirects(0).user_agent(USER_AGENT);
    if url.get(..6).is_some_and(|head| head.eq_ignore_ascii_case("https:")) {
        match crate::s3::tls_config(insecure) {
            Ok(tls) => builder = builder.tls_config(tls),
            Err(e) => return failed(e, None, started),
        }
    }
    let response = match builder.build().get(url).call() {
        Ok(response) | Err(ureq::Error::Status(_, response)) => response,
        Err(ureq::Error::Transport(e)) => return failed(transport_text(&e, timeout), None, started),
    };
    let code = response.status();
    // 본문은 찾을 글이 있고 상태 코드가 맞을 때만 읽는다(앞부분만).
    let (body, cut) = if !contains.trim().is_empty() && expect.matches(code) {
        let mut bytes = Vec::new();
        match response.into_reader().take(MAX_BODY_BYTES + 1).read_to_end(&mut bytes) {
            Ok(_) => {
                let cut = bytes.len() as u64 > MAX_BODY_BYTES;
                bytes.truncate(MAX_BODY_BYTES as usize);
                (Some(String::from_utf8_lossy(&bytes).into_owned()), cut)
            }
            Err(e) => {
                let problem = if is_timeout(&e) { timeout_text(timeout) } else { format!("HTTP {code} · 본문을 받는 중에 연결이 끊겼습니다") };
                return failed(problem, Some(code), started);
            }
        }
    } else {
        (None, false)
    };
    let ms = started.elapsed().as_millis() as u64;
    match judge(expect, contains, code, body.as_deref(), cut) {
        None => HealthResult { ok: true, code: Some(code), ms, problem: String::new() },
        Some(problem) => HealthResult { ok: false, code: Some(code), ms, problem },
    }
}

fn timeout_text(timeout: Duration) -> String {
    format!("시간 초과({}초)", timeout.as_secs())
}

fn is_timeout(error: &std::io::Error) -> bool {
    // Windows는 읽기 시간 초과를 10060(WSAETIMEDOUT)으로 알린다.
    matches!(error.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) || error.raw_os_error() == Some(10060)
}

/// 오류의 원인 사슬에서 입출력 오류를 찾는다.
fn io_cause<'a>(error: &'a (dyn std::error::Error + 'static)) -> Option<&'a std::io::Error> {
    let mut next = Some(error);
    while let Some(current) = next {
        if let Some(io) = current.downcast_ref::<std::io::Error>() {
            // ureq는 입출력 오류를 한 번 더 싸서 준다: 안쪽 것이 진짜 원인이다.
            return Some(io.get_ref().and_then(|inner| io_cause(inner)).unwrap_or(io));
        }
        next = current.source();
    }
    None
}

/// 응답을 받지 못한 까닭을 짧은 말로. 주소는 넣지 않는다(목록에 이미 보인다).
pub(crate) fn transport_text(error: &ureq::Transport, timeout: Duration) -> String {
    use std::error::Error as _;
    use ureq::ErrorKind;
    let io = error.source().and_then(io_cause);
    let detail = error.source().map(|s| s.to_string()).or_else(|| error.message().map(str::to_string)).unwrap_or_default();
    let lower = detail.to_lowercase();
    if io.is_some_and(is_timeout) || lower.contains("timed out") || lower.contains("timeout") {
        return timeout_text(timeout);
    }
    if io.is_some_and(|e| e.kind() == std::io::ErrorKind::ConnectionRefused) || lower.contains("refused") {
        return "연결이 거부됐습니다".into();
    }
    if lower.contains("certificate") || lower.contains("invalid peer") {
        return format!("인증서 확인 실패: {detail}");
    }
    let with = |head: &str| if detail.is_empty() { head.to_string() } else { format!("{head}: {detail}") };
    match error.kind() {
        ErrorKind::Dns => "호스트를 찾지 못했습니다(DNS)".into(),
        ErrorKind::ConnectionFailed => with("연결하지 못했습니다"),
        ErrorKind::InvalidUrl | ErrorKind::UnknownScheme => "주소를 읽지 못했습니다".into(),
        ErrorKind::BadStatus | ErrorKind::BadHeader | ErrorKind::HTTP => "HTTP 응답이 아닙니다".into(),
        _ => with("응답을 받지 못했습니다"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    /// 요청 하나에 정해 둔 응답을 돌려주는 서버. 받은 요청의 머리줄들을 돌려준다.
    fn serve(response: &'static str, delay: Duration) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/health?x=1", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut lines = Vec::new();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                    break;
                }
                lines.push(line.trim().to_string());
            }
            std::thread::sleep(delay);
            let _ = stream.write_all(response.as_bytes());
            lines
        });
        (url, handle)
    }

    fn check(url: &str, expect: &str, contains: &str, secs: u64) -> HealthResult {
        probe(url, &Expect::parse(expect).unwrap(), contains, Duration::from_secs(secs), false)
    }

    #[test]
    fn a_200_is_healthy_and_the_request_is_a_plain_get() {
        let (url, server) = serve("HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK", Duration::ZERO);
        let result = check(&url, "", "", 5);
        assert!(result.ok, "{result:?}");
        assert_eq!((result.code, result.problem.as_str()), (Some(200), ""));
        let request = server.join().unwrap();
        assert_eq!(request[0], "GET /health?x=1 HTTP/1.1");
        assert!(request.iter().any(|line| line.starts_with("User-Agent: Cypher-HealthCheck/")), "{request:?}");
    }

    #[test]
    fn a_503_fails_with_its_code() {
        let (url, server) = serve("HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", Duration::ZERO);
        let result = check(&url, "", "", 5);
        assert_eq!((result.ok, result.code, result.problem.as_str()), (false, Some(503), "HTTP 503"));
        server.join().unwrap();
    }

    #[test]
    fn a_redirect_is_not_followed() {
        let (url, server) = serve("HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", Duration::ZERO);
        let result = check(&url, "", "", 5);
        assert_eq!((result.ok, result.code, result.problem.as_str()), (false, Some(302), "HTTP 302"));
        server.join().unwrap();
        // 정상 상태 코드에 넣으면 정상이다.
        let (url, server) = serve("HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", Duration::ZERO);
        assert!(check(&url, "200-399", "", 5).ok);
        server.join().unwrap();
    }

    #[test]
    fn the_body_must_contain_the_given_text() {
        let (url, server) = serve("HTTP/1.1 200 OK\r\nContent-Length: 15\r\nConnection: close\r\n\r\n{\"status\":\"UP\"}", Duration::ZERO);
        assert!(check(&url, "", "\"UP\"", 5).ok);
        server.join().unwrap();
        let (url, server) = serve("HTTP/1.1 200 OK\r\nContent-Length: 17\r\nConnection: close\r\n\r\n{\"status\":\"DOWN\"}", Duration::ZERO);
        let result = check(&url, "", "\"UP\"", 5);
        assert_eq!((result.ok, result.code), (false, Some(200)));
        assert!(result.problem.contains("본문에") && result.problem.contains("없음"), "{}", result.problem);
        server.join().unwrap();
    }

    #[test]
    fn a_closed_port_and_a_slow_server_fail_with_a_reason() {
        // 닫힌 포트: 잠깐 열었다 닫은 포트로 보낸다.
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let result = check(&format!("http://127.0.0.1:{port}/"), "", "", 3);
        assert!(!result.ok && result.code.is_none() && !result.problem.is_empty(), "{result:?}");
        // 느린 서버: 제한 시간(1초)을 넘긴다.
        let (url, server) = serve("HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", Duration::from_millis(2500));
        let result = check(&url, "", "", 1);
        assert_eq!((result.ok, result.code, result.problem.as_str()), (false, None, "시간 초과(1초)"));
        assert!(result.ms >= 900 && result.ms < 2400, "{}", result.ms);
        server.join().unwrap();
    }

    #[test]
    fn bad_input_is_rejected_before_any_request() {
        assert!(health_validate("https://example.com/health".into(), "200-299".into()).is_ok());
        assert!(health_validate("example.com".into(), "".into()).is_err());
        assert!(health_validate("https://example.com/".into(), "2xx".into()).is_err());
    }
}
