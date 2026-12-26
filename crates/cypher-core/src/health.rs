//! 헬스체크(L7 체크)의 순수 로직: 주소 검사, 정상으로 볼 상태 코드 읽기, 응답 판정.
//!
//! 요청을 보내는 일은 앱(`cypher-app`의 `health.rs`)이 한다. 여기는 프로세스·네트워크와 무관한 것만 둔다.

/// 정상으로 볼 상태 코드의 범위들. `"200"`, `"200-299"`, `"200, 204, 301-302"`처럼 적는다. 비우면 200~299.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expect(Vec<(u16, u16)>);

impl Expect {
    /// 적은 글을 읽는다. 읽을 수 없으면 까닭.
    pub fn parse(text: &str) -> Result<Expect, String> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(Expect(vec![(200, 299)]));
        }
        let code = |part: &str| -> Result<u16, String> {
            let part = part.trim();
            match part.parse::<u16>() {
                Ok(n) if (100..=599).contains(&n) => Ok(n),
                _ => Err(format!("상태 코드는 100~599의 숫자로 입력하세요: \"{part}\" (예: 200, 200-299, 200,204)")),
            }
        };
        let mut ranges = Vec::new();
        for part in text.split([',', ' ']).filter(|p| !p.trim().is_empty()) {
            let range = match part.split_once(['-', '~']) {
                Some((from, to)) => (code(from)?, code(to)?),
                None => {
                    let one = code(part)?;
                    (one, one)
                }
            };
            if range.0 > range.1 {
                return Err(format!("범위는 작은 수부터 입력하세요: \"{}\"", part.trim()));
            }
            ranges.push(range);
        }
        if ranges.is_empty() {
            return Ok(Expect(vec![(200, 299)]));
        }
        Ok(Expect(ranges))
    }

    pub fn matches(&self, code: u16) -> bool {
        self.0.iter().any(|(from, to)| (*from..=*to).contains(&code))
    }
}

/// 헬스체크를 보낼 수 있는 주소인지: `http://`·`https://`로 시작하고 호스트가 있어야 한다. 문제가 있으면 까닭.
pub fn check_url(text: &str) -> Result<(), String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("주소를 입력해 주세요. 예: https://example.com/health".into());
    }
    let parsed = url::Url::parse(text).map_err(|_| "주소를 읽지 못했습니다. http:// 또는 https://로 시작하는 전체 주소를 입력해 주세요.".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("http:// 또는 https:// 주소만 확인할 수 있습니다.".into());
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err("주소에 호스트가 없습니다.".into());
    }
    Ok(())
}

/// 받은 응답이 정상인지. 정상이면 None, 아니면 까닭(화면에 그대로 보인다).
/// `body`는 `contains`가 비어 있지 않을 때만 본다(앞부분만 읽었을 수 있다 — `cut`이 참이면 잘린 것).
pub fn judge(expect: &Expect, contains: &str, code: u16, body: Option<&str>, cut: bool) -> Option<String> {
    if !expect.matches(code) {
        return Some(format!("HTTP {code}"));
    }
    let contains = contains.trim();
    if contains.is_empty() {
        return None;
    }
    match body {
        Some(body) if body.contains(contains) => None,
        _ if cut => Some(format!("HTTP {code} · 본문 앞부분(1MB)에 찾는 텍스트 없음")),
        _ => Some(format!("HTTP {code} · 본문에 찾는 텍스트 없음")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_expect_means_2xx() {
        let expect = Expect::parse("  ").unwrap();
        assert!(expect.matches(200) && expect.matches(204) && expect.matches(299));
        assert!(!expect.matches(199) && !expect.matches(301) && !expect.matches(500));
    }

    #[test]
    fn expect_reads_codes_ranges_and_lists() {
        let expect = Expect::parse("200, 204,301-302 404").unwrap();
        for code in [200, 204, 301, 302, 404] {
            assert!(expect.matches(code), "{code}");
        }
        for code in [201, 300, 303, 500] {
            assert!(!expect.matches(code), "{code}");
        }
        assert!(Expect::parse("200~399").unwrap().matches(302));
    }

    #[test]
    fn expect_rejects_what_it_cannot_read() {
        for bad in ["ok", "2xx", "99", "600", "300-200", "200-", "-200", "200-abc"] {
            assert!(Expect::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn url_must_be_http_with_a_host() {
        assert!(check_url("https://example.com/health").is_ok());
        assert!(check_url(" http://10.0.0.5:8080/monitor/l7check ").is_ok());
        assert!(check_url("http://[::1]:8080/").is_ok());
        for bad in ["", "example.com/health", "ftp://example.com/", "file:///C:/a.txt", "http://", "javascript:alert(1)"] {
            assert!(check_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn judge_checks_code_then_body() {
        let expect = Expect::parse("").unwrap();
        assert_eq!(judge(&expect, "", 200, None, false), None);
        assert_eq!(judge(&expect, "", 503, None, false), Some("HTTP 503".into()));
        assert_eq!(judge(&expect, "OK", 200, Some("status: OK"), false), None);
        assert_eq!(judge(&expect, " OK ", 200, Some("status: OK"), false), None);
        assert_eq!(judge(&expect, "OK", 200, Some("status: DOWN"), false), Some("HTTP 200 · 본문에 찾는 텍스트 없음".into()));
        assert_eq!(judge(&expect, "OK", 200, Some("…"), true), Some("HTTP 200 · 본문 앞부분(1MB)에 찾는 텍스트 없음".into()));
        // 상태 코드가 틀리면 본문은 보지 않는다.
        assert_eq!(judge(&expect, "OK", 500, Some("OK"), false), Some("HTTP 500".into()));
    }
}
