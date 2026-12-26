//! OpenSearch 항목의 규칙: 서버 주소와 경로를 요청할 주소로 만들고, 요청이 읽기만 하는지·확인을 받아야 하는지를 가리고,
//! 응답(JSON)을 보기 좋게 정리하고, 서버의 오류를 한 줄로 줄인다. 네트워크는 쓰지 않는다(`cypher-app`의 `opensearch.rs`가 보낸다).

use url::Url;

/// 서버 주소의 가장 긴 길이(글자 수).
const MAX_BASE: usize = 2000;

// ───────────────────────── 주소 ─────────────────────────

/// 사용자가 적은 서버 주소를 다듬는다: `https://search.example.com:9200` 꼴(앞의 경로는 받는다). 끝의 `/`는 뗀다.
/// 포트는 짐작하지 않는다: 적지 않으면 http는 80, https는 443이다.
pub fn normalize_base(text: &str) -> Result<String, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("서버 주소가 비어 있습니다.".into());
    }
    if text.chars().count() > MAX_BASE || text.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("서버 주소가 올바르지 않습니다(공백 없이 입력하세요).".into());
    }
    let lower = text.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err("서버 주소는 http:// 또는 https://로 시작해야 합니다(예: https://search.example.com:9200).".into());
    }
    let url = Url::parse(text).map_err(|_| "서버 주소를 읽을 수 없습니다(예: https://search.example.com:9200).".to_string())?;
    if url.host_str().is_none_or(str::is_empty) {
        return Err("서버 주소에 호스트가 없습니다.".into());
    }
    // 주소에 적은 계정은 암호화되지 않은 채 저장되고 화면에도 보인다: 제 칸으로만 받는다.
    if !url.username().is_empty() || url.password().is_some() {
        return Err("서버 주소에는 계정을 넣을 수 없습니다. 사용자 이름과 비밀번호 칸에 입력해 주세요.".into());
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("서버 주소에는 `?`, `#` 문자를 넣을 수 없습니다.".into());
    }
    Ok(url.as_str().trim_end_matches('/').to_string())
}

/// 경로의 한 글자를 그대로 두어도 되는지(나머지는 `%XX`로 적는다).
fn plain_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:@/".contains(&byte)
}

fn push_encoded(out: &mut String, byte: u8) {
    use std::fmt::Write;
    let _ = write!(out, "%{byte:02X}");
}

/// 이미 `%XX`로 적은 것은 두고, 주소에 그대로 쓸 수 없는 글자(공백, 한글, `<`·`{` 등)를 `%XX`로 적는다.
fn encode(text: &str, query: bool) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len() + 16);
    // `<logs-{now/d}>`(날짜 계산 이름) 안의 `/`는 경로를 나누는 것이 아니다.
    let mut in_date = false;
    for (i, &byte) in bytes.iter().enumerate() {
        match byte {
            b'%' if bytes.get(i + 1).is_some_and(u8::is_ascii_hexdigit) && bytes.get(i + 2).is_some_and(u8::is_ascii_hexdigit) => out.push('%'),
            b'?' if query => out.push('?'),
            b'<' if !query => {
                in_date = text[i..].contains('>');
                push_encoded(&mut out, byte);
            }
            b'>' if !query => {
                in_date = false;
                push_encoded(&mut out, byte);
            }
            b'/' if in_date => push_encoded(&mut out, byte),
            _ if plain_byte(byte) => out.push(byte as char),
            _ => push_encoded(&mut out, byte),
        }
    }
    out
}

fn decoded(segment: &str) -> String {
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let code = (bytes[i] == b'%').then(|| segment.get(i + 1..i + 3)).flatten().and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match code {
            Some(code) => {
                out.push(code);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 적은 경로(`_cat/indices?v`, `/logs-*/_search`)를 요청할 전체 주소로 만든다.
pub fn target(base: &str, path: &str) -> Result<String, String> {
    let path = path.trim();
    if path.chars().any(char::is_control) {
        return Err("경로에 줄 바꿈이나 제어 문자를 넣을 수 없습니다.".into());
    }
    if path.contains("://") && path.split(['?', '/']).next().is_some_and(|head| head.ends_with(':')) {
        return Err("서버 주소를 빼고 경로만 입력하세요(예: GET _cat/indices?v).".into());
    }
    let (path, query) = path.split_once('?').map_or((path, None), |(path, query)| (path, Some(query)));
    let path = encode(path.trim_start_matches('/'), false);
    // `..`는 주소를 다듬을 때 다른 경로가 된다: 읽기 전용인지 볼 때의 경로와 보내는 경로가 달라지지 않게 막는다.
    if path.split('/').any(|segment| matches!(decoded(segment).as_str(), "." | "..")) {
        return Err("경로에 `.`이나 `..`을 사용할 수 없습니다.".into());
    }
    let mut out = format!("{base}/{path}");
    if let Some(query) = query.filter(|query| !query.is_empty()) {
        out.push('?');
        out.push_str(&encode(query, true));
    }
    Ok(out)
}

// ───────────────────────── 요청 가리기 ─────────────────────────

/// 요청을 보고 가린 것.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Class {
    /// 무언가를 바꾸는 요청(읽기 전용 접속에서는 보내지 않는다). 모르는 것은 바꾸는 것으로 본다.
    pub writes: bool,
    /// 보내기 전에 확인받을 까닭. 없으면 묻지 않는다.
    pub risk: Option<String>,
}

/// 경로를 나눈 조각(`?` 앞, 풀어 쓴 글자).
fn segments(path: &str) -> Vec<String> {
    let path = path.trim().split('?').next().unwrap_or_default();
    encode(path, false).split('/').filter(|segment| !segment.is_empty()).map(decoded).collect()
}

/// 인덱스 이름(앞의 조각)과 그 뒤의 조각들로 나눈다. 인덱스 이름은 `_`로 시작하지 않는다(`_all`만 빼고).
fn split_index(segments: &[String]) -> (Option<&str>, Vec<&str>) {
    let index = segments.first().map(String::as_str).filter(|first| !first.starts_with('_') || *first == "_all");
    (index, segments.iter().skip(usize::from(index.is_some())).map(String::as_str).collect())
}

/// SQL·PPL 본문(`{"query": "…"}`)의 질의.
fn query_text(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body).ok().and_then(|value| value["query"].as_str().map(str::to_string)).unwrap_or_default()
}

/// 요청에 적은 SQL·PPL들: 본문의 `query`와 주소의 `?sql=…`·`?query=…`(주소로도 질의를 받는 서버가 있다).
fn statements(path: &str, body: &str) -> Vec<String> {
    // 서버는 `;`도 매개변수를 나누는 글자로 본다.
    let params = path.trim().split_once('?').map(|(_, query)| query.replace(';', "&")).unwrap_or_default();
    let named = url::form_urlencoded::parse(params.as_bytes()).filter(|(key, _)| matches!(key.as_ref(), "sql" | "query")).map(|(_, value)| value.into_owned());
    named.chain([query_text(body)]).filter(|text| !text.trim().is_empty()).collect()
}

/// 앞의 공백·여는 괄호·주석을 걷는다(주석으로 시작하는 `DELETE`를 놓치지 않게).
fn skip_lead(text: &str) -> &str {
    let mut rest = text;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '(');
        rest = if let Some(comment) = rest.strip_prefix("/*") {
            comment.split_once("*/").map_or("", |(_, after)| after)
        } else if rest.starts_with("--") || rest.starts_with('#') {
            rest.split_once(['\r', '\n']).map_or("", |(_, after)| after)
        } else {
            return rest;
        };
    }
}

fn first_word(text: &str) -> String {
    skip_lead(text).chars().take_while(|c| c.is_ascii_alphabetic()).collect::<String>().to_ascii_lowercase()
}

/// 조회만 하는 SQL 본문인지. 쿼리 없이 커서만 이어 받는 요청도 조회다.
fn reads_sql(body: &str) -> bool {
    let value: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    value["query"].as_str().map_or_else(|| value["cursor"].is_string(), sql_reads)
}

fn sql_reads(query: &str) -> bool {
    matches!(first_word(query).as_str(), "select" | "show" | "describe" | "desc" | "explain" | "with")
}

/// 조회만 하는 PPL인지. 결과를 인덱스에 쓰는 명령이 섞여 있으면 아니다.
fn ppl_reads(query: &str) -> bool {
    const WRITING: [&str; 7] = ["collect", "insert", "delete", "update", "create", "drop", "outputlookup"];
    // 주석이 있으면 명령의 첫 낱말을 가려낼 수 없다(`| /* … */ collect`): 쓰는 명령의 이름이 어디든 있으면 바꾸는 것으로 본다.
    if query.contains("/*") || query.contains("//") {
        let lower = query.to_ascii_lowercase();
        if WRITING.iter().any(|word| lower.contains(word)) {
            return false;
        }
    }
    let mut commands = query.split('|');
    matches!(first_word(commands.next().unwrap_or_default()).as_str(), "source" | "search" | "index" | "describe" | "show" | "explain")
        && commands.all(|command| !WRITING.contains(&first_word(command).as_str()))
}

/// 읽기만 하는 POST(`_search` 등). 자리까지 본다: `logs/_doc/_search`는 번호가 `_search`인 문서를 넣는 요청이다.
fn reads_by_post(rest: &[&str], body: &str) -> bool {
    match rest {
        ["_search" | "_msearch" | "_count" | "_mget" | "_analyze" | "_field_caps" | "_search_shards" | "_termvectors" | "_mtermvectors" | "_rank_eval"] => true,
        ["_search", "template" | "scroll" | "point_in_time"] | ["_msearch", "template"] | ["_validate", "query"] => true,
        ["_render", "template"] | ["_render", "template", _] | ["_explain", _] | ["_termvectors", _] => true,
        ["_cluster", "allocation", "explain"] | ["_scripts", "painless", "_execute"] => true,
        ["_ingest", "pipeline", "_simulate"] | ["_ingest", "pipeline", _, "_simulate"] => true,
        ["_index_template", "_simulate"] | ["_index_template", "_simulate" | "_simulate_index", _] => true,
        ["_plugins" | "_opendistro", "_sql" | "_ppl", "_explain"] | ["_plugins" | "_opendistro", "_sql", "close"] | ["_sql", "translate"] => true,
        ["_plugins" | "_opendistro", "_sql"] | ["_sql"] => reads_sql(body),
        ["_plugins" | "_opendistro", "_ppl"] => ppl_reads(&query_text(body)),
        _ => false,
    }
}

/// SQL·PPL 요청에 바꾸는 질의가 들어 있는지. GET으로 보낸 것과 주소에 적은 것까지 본다.
fn queries_write(path: &str, rest: &[&str], body: &str) -> bool {
    let reads: fn(&str) -> bool = match rest {
        ["_plugins" | "_opendistro", "_sql"] | ["_sql"] => sql_reads,
        ["_plugins" | "_opendistro", "_ppl"] => ppl_reads,
        _ => return false,
    };
    statements(path, body).iter().any(|query| !reads(query))
}

/// `_bulk` 본문에 든 삭제의 수.
fn bulk_deletes(body: &str) -> usize {
    body.lines().filter(|line| line.trim_start().strip_prefix('{').is_some_and(|rest| rest.trim_start().starts_with("\"delete\""))).count()
}

/// 이름에 와일드카드가 있거나 모두를 가리키는지.
fn is_wide(index: &str) -> bool {
    index == "_all" || index.contains('*') || index.split(',').any(|name| name.starts_with('-'))
}

fn risk_of(method: &str, path: &str, index: Option<&str>, rest: &[&str], body: &str) -> Option<String> {
    let place = index.map_or_else(|| "모든 인덱스".to_string(), |index| if is_wide(index) { format!("{index}에 맞는 모든 인덱스") } else { index.to_string() });
    if method == "DELETE" {
        return match (index, rest) {
            // `_all`은 경로 말고 본문이나 `?scroll_id=`에도 적을 수 있다.
            (None, ["_search", "scroll" | "point_in_time", ids @ ..]) if ids == ["_all"] || path.contains("=_all") || body.contains("\"_all\"") => Some("열려 있는 검색 컨텍스트를 모두 닫습니다. 다른 사용자의 검색도 끊깁니다.".into()),
            // 문서 하나, 검색이 남긴 임시 자원
            (Some(_), ["_doc", _]) | (None, ["_search", "scroll" | "point_in_time"] | ["_search", "scroll" | "point_in_time", _]) => None,
            (Some(_), []) => Some(format!("인덱스를 삭제합니다: {place}. 문서가 모두 삭제되고 되돌릴 수 없습니다.")),
            (_, ["_alias" | "_aliases", name]) => Some(format!("별칭을 삭제합니다: {name} ({place})")),
            _ => Some(format!("삭제합니다: {}. 되돌릴 수 없습니다.", index.into_iter().chain(rest.iter().copied()).collect::<Vec<_>>().join("/"))),
        };
    }
    match rest {
        // 가운데에 타입을 적는 옛 경로(Elasticsearch 7)도 같다.
        ["_delete_by_query"] | [_, "_delete_by_query"] => Some(format!("조건에 맞는 문서를 모두 삭제합니다: {place}. 되돌릴 수 없습니다.")),
        ["_update_by_query"] | [_, "_update_by_query"] => Some(format!("조건에 맞는 문서를 모두 수정합니다: {place}. 되돌릴 수 없습니다.")),
        ["_reindex"] => Some("다른 인덱스로 문서를 복사합니다(reindex). ID가 같은 문서는 덮어씁니다.".into()),
        ["_close"] => Some(format!("인덱스를 닫습니다: {place}. 다시 열 때까지 검색도 쓰기도 할 수 없습니다.")),
        ["_forcemerge"] => Some(format!("세그먼트를 강제로 병합합니다: {place}. 시작하면 중지할 수 없고 서버에 부하를 줍니다.")),
        ["_settings"] | ["_settings", _] => Some(format!("인덱스 설정을 바꿉니다: {place}")),
        ["_cluster", "settings"] => Some("클러스터 설정을 바꿉니다. 모든 노드에 바로 적용됩니다.".into()),
        ["_cluster", "reroute"] => Some("샤드 배치를 직접 바꿉니다.".into()),
        ["_cluster", "decommission", ..] => Some("노드 그룹을 클러스터에서 제외합니다(decommission). 그 노드의 샤드가 모두 옮겨집니다.".into()),
        ["_tasks", "_cancel"] => Some("작업 여러 개를 한꺼번에 취소합니다. 조건(actions, nodes)이 없으면 다른 사용자의 작업까지 모두 취소합니다.".into()),
        ["_block", block] => Some(format!("인덱스에 차단을 설정합니다({block}): {place}. 해제할 때까지 유지됩니다.")),
        ["_snapshot", _, _, "_restore"] => Some("스냅샷에서 인덱스를 복원합니다.".into()),
        ["_aliases"] if body.contains("\"remove_index\"") => Some("별칭을 바꾸면서 인덱스를 삭제합니다(remove_index). 되돌릴 수 없습니다.".into()),
        ["_bulk"] | ["_bulk", "stream"] | [_, "_bulk"] => Some(bulk_deletes(body)).filter(|count| *count > 0).map(|count| format!("문서 {count}개를 삭제하는 요청이 포함되어 있습니다(_bulk).")),
        ["_dangling", _] => Some("디스크에 남아 있던 인덱스를 복구합니다(dangling). 오래된 내용일 수 있습니다.".into()),
        ["_remotestore", "_restore"] => Some("원격 저장소에 저장된 내용으로 인덱스를 복원합니다.".into()),
        // `_security`는 Elasticsearch의 경로다.
        ["_plugins" | "_opendistro", "_security", ..] | ["_security", ..] => Some("보안 설정(사용자·역할·권한)을 바꿉니다.".into()),
        ["_plugins" | "_opendistro", "_sql"] | ["_sql"] if statements(path, body).iter().any(|query| first_word(query) == "delete") => Some("조건에 맞는 문서를 모두 삭제합니다(SQL DELETE). 되돌릴 수 없습니다.".into()),
        _ => None,
    }
}

/// 요청이 읽기만 하는지, 보내기 전에 확인받아야 하는지를 본다.
pub fn classify(method: &str, path: &str, body: &str) -> Class {
    let segments = segments(path);
    let (index, rest) = split_index(&segments);
    let writes = match method {
        // 다시 읽기·내려 쓰기는 GET으로도 돌아간다.
        "GET" | "HEAD" => matches!(rest.as_slice(), ["_refresh" | "_flush", ..]) || queries_write(path, &rest, body),
        "POST" => !reads_by_post(&rest, body) || queries_write(path, &rest, body),
        _ => true,
    };
    let risk = if writes { risk_of(method, path, index, &rest, body) } else { None };
    Class { writes, risk }
}

/// 본문을 한 줄에 JSON 하나씩 적는 요청(`_bulk`·`_msearch`)인지.
pub fn is_ndjson(path: &str) -> bool {
    let segments = segments(path);
    matches!(split_index(&segments).1.as_slice(), ["_bulk"] | ["_bulk", "stream"] | ["_msearch"] | ["_msearch", "template"])
}

// ───────────────────────── 응답 ─────────────────────────

/// 한 줄에 적는 배열의 길이(글자).
const LINE: usize = 90;
/// 정리하는 깊이의 한도. 겹마다 들여쓰기가 늘어, 수만 겹인 답은 정리하면 크기가 제곱으로 커진다.
const MAX_DEPTH: usize = 200;
/// 정리한 글의 크기 한도(바이트). 깊이가 한도 안이어도 원소가 아주 많으면 받은 것의 수십 배가 된다.
const MAX_PRETTY: usize = 96 << 20;

/// JSON을 두 칸 들여쓰기로 정리한다. 값은 글자 그대로 옮긴다: 큰 정수(2^53 넘는 번호)와 소수의 자릿수, 키의 순서가 바뀌지 않는다.
/// 값만 든 배열은 짧으면 한 줄에, 숫자가 많으면(벡터) 줄을 채워 적는다. JSON이 아니거나 너무 깊거나 커지면 None(온 그대로 보인다).
pub fn pretty(text: &str) -> Option<String> {
    serde_json::from_str::<serde::de::IgnoredAny>(text).ok()?;
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len() * 2);
    let mut depth = 0usize;
    let mut i = 0;
    let newline = |out: &mut String, depth: usize| {
        out.push('\n');
        out.extend(std::iter::repeat_n("  ", depth));
    };
    while i < bytes.len() {
        if out.len() > MAX_PRETTY {
            return None;
        }
        match bytes[i] {
            b' ' | b'\t' | b'\r' | b'\n' => i += 1,
            open @ (b'{' | b'[') => {
                let close = if open == b'{' { b'}' } else { b']' };
                let next = skip_space(bytes, i + 1);
                if bytes.get(next) == Some(&close) {
                    out.push(open as char);
                    out.push(close as char);
                    i = next + 1;
                } else if let Some((values, end)) = (open == b'[').then(|| scalars(text, i)).flatten() {
                    write_scalars(&mut out, &values, depth);
                    i = end;
                } else {
                    if depth >= MAX_DEPTH {
                        return None;
                    }
                    out.push(open as char);
                    depth += 1;
                    newline(&mut out, depth);
                    i += 1;
                }
            }
            close @ (b'}' | b']') => {
                depth = depth.saturating_sub(1);
                newline(&mut out, depth);
                out.push(close as char);
                i += 1;
            }
            b',' => {
                out.push(',');
                newline(&mut out, depth);
                i += 1;
            }
            b':' => {
                out.push_str(": ");
                i += 1;
            }
            _ => {
                let end = token_end(bytes, i);
                out.push_str(&text[i..end]);
                i = end;
            }
        }
    }
    Some(out)
}

fn skip_space(bytes: &[u8], mut i: usize) -> usize {
    while bytes.get(i).is_some_and(|b| b.is_ascii_whitespace()) {
        i += 1;
    }
    i
}

/// 문자열이나 숫자·true·false·null 하나의 끝.
fn token_end(bytes: &[u8], start: usize) -> usize {
    let mut i = start + 1;
    if bytes[start] == b'"' {
        while i < bytes.len() && bytes[i] != b'"' {
            i += if bytes[i] == b'\\' { 2 } else { 1 };
        }
        return (i + 1).min(bytes.len());
    }
    while i < bytes.len() && !matches!(bytes[i], b',' | b':' | b']' | b'}' | b'[' | b'{') && !bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

/// `[`에서 시작하는 배열이 값(문자열·숫자 등)만 담았으면 그 값들과 배열의 끝. 객체나 배열이 섞여 있으면 None.
fn scalars(text: &str, start: usize) -> Option<(Vec<&str>, usize)> {
    let bytes = text.as_bytes();
    let mut values = Vec::new();
    let mut i = skip_space(bytes, start + 1);
    loop {
        match bytes.get(i)? {
            b']' => return Some((values, i + 1)),
            b',' => i = skip_space(bytes, i + 1),
            b'{' | b'[' => return None,
            _ => {
                let end = token_end(bytes, i);
                values.push(&text[i..end]);
                i = skip_space(bytes, end);
            }
        }
    }
}

fn write_scalars(out: &mut String, values: &[&str], depth: usize) {
    let width: usize = values.iter().map(|value| value.len() + 2).sum();
    if width <= LINE {
        out.push('[');
        out.push_str(&values.join(", "));
        out.push(']');
        return;
    }
    let numbers = values.iter().all(|value| !value.starts_with('"'));
    let indent = "  ".repeat(depth + 1);
    out.push('[');
    let mut used = usize::MAX;
    for (at, value) in values.iter().enumerate() {
        if !numbers || used == usize::MAX || used + value.len() + 2 > LINE {
            out.push('\n');
            out.push_str(&indent);
            used = 0;
        } else {
            out.push(' ');
        }
        out.push_str(value);
        used += value.len() + 2;
        if at + 1 < values.len() {
            out.push(',');
        }
    }
    out.push('\n');
    out.push_str(&"  ".repeat(depth));
    out.push(']');
}

/// 서버가 보낸 오류(JSON)에서 까닭만 뽑는다: `[index_not_found_exception] no such index [x]`. 뽑을 것이 없으면 None.
pub fn error_reason(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let error = &value["error"];
    if let Some(text) = error.as_str() {
        return Some(text.to_string());
    }
    // 여러 겹이면 가장 안쪽의 까닭이 진짜다.
    let mut deepest = error["root_cause"].get(0).filter(|cause| cause["reason"].is_string()).unwrap_or(error);
    let mut inner = &error["caused_by"];
    while inner["reason"].is_string() {
        deepest = inner;
        inner = &inner["caused_by"];
    }
    let reason = deepest["reason"].as_str().or_else(|| value["message"].as_str()).or_else(|| value["Message"].as_str())?;
    Some(match deepest["type"].as_str() {
        Some(kind) => format!("[{kind}] {reason}"),
        None => reason.to_string(),
    })
}

/// `GET /`의 답에서 읽은 서버 정보.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct Product {
    /// "OpenSearch" 또는 "Elasticsearch".
    pub name: String,
    pub version: String,
    pub cluster: String,
    pub node: String,
}

/// `GET /`의 답을 읽는다. OpenSearch나 Elasticsearch의 답이 아니면 None.
pub fn product(body: &str) -> Option<Product> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let version = value["version"]["number"].as_str()?.to_string();
    let text = |key: &str| value[key].as_str().unwrap_or_default().to_string();
    // OpenSearch는 배포 이름을 적는다. 예전 도구와 맞추려고 버전 번호만 7.10.2로 바꿔 답하는 설정에서도 이 칸은 그대로다.
    let opensearch = value["version"]["distribution"].as_str() == Some("opensearch") || text("tagline").contains("OpenSearch");
    Some(Product { name: if opensearch { "OpenSearch" } else { "Elasticsearch" }.into(), version, cluster: text("cluster_name"), node: text("name") })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 서버_주소를_다듬는다() {
        assert_eq!(normalize_base(" https://search.example.com:9200/ ").unwrap(), "https://search.example.com:9200");
        assert_eq!(normalize_base("HTTP://LocalHost:9200").unwrap(), "http://localhost:9200");
        assert_eq!(normalize_base("https://gate.example.com/search/").unwrap(), "https://gate.example.com/search");
        for wrong in ["", "search.example.com:9200", "ftp://a", "https://", "https://user:pw@host", "https://user@host", "https://host?x=1", "https://host#a", "https://ho st"] {
            assert!(normalize_base(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn 경로를_주소로_만든다() {
        let to = |path: &str| target("https://h:9200/base", path).unwrap();
        assert_eq!(to("_cat/indices?v&s=index"), "https://h:9200/base/_cat/indices?v&s=index");
        assert_eq!(to("/logs-*,app/_search"), "https://h:9200/base/logs-*,app/_search");
        assert_eq!(to("/"), "https://h:9200/base/");
        assert_eq!(to("주문/_search?q=이름:a b"), "https://h:9200/base/%EC%A3%BC%EB%AC%B8/_search?q=%EC%9D%B4%EB%A6%84:a%20b");
        // 이미 적은 %XX는 두고, 홀로 있는 %는 글자로 본다.
        assert_eq!(to("a%2Fb/_doc/50%"), "https://h:9200/base/a%2Fb/_doc/50%25");
        assert_eq!(to("<logs-{now/d}>/_search"), "https://h:9200/base/%3Clogs-%7Bnow%2Fd%7D%3E/_search");
        // 만든 주소를 다시 읽어도 같은 서버의 같은 앞 경로다.
        assert_eq!(Url::parse(&to("//evil.example.com/x")).unwrap().host_str(), Some("h"));
        for wrong in ["../_search", "a/../b", "a/%2e%2E/b", "./a", "http://other/_search", "a\nb"] {
            assert!(target("https://h:9200", wrong).is_err(), "{wrong}");
        }
        assert!(target("https://h", "_search?q=url:\"http://a\"").is_ok());
    }

    #[test]
    fn 읽기만_하는_요청을_가린다() {
        let reads = |method: &str, path: &str, body: &str| !classify(method, path, body).writes;
        for path in ["", "_cat/indices?v", "logs/_search", "logs/_doc/1", "_cluster/settings"] {
            assert!(reads("GET", path, ""), "{path}");
        }
        for path in ["_search", "/logs-*/_search?size=1", "_all/_count", "_msearch", "logs/_msearch/template", "_search/scroll", "logs/_explain/1", "_analyze", "logs/_analyze", "_cluster/allocation/explain", "_ingest/pipeline/p/_simulate", "logs/_field%5Fcaps"] {
            assert!(reads("POST", path, "{}"), "{path}");
        }
        for (method, path) in [
            ("POST", "logs/_doc"), ("POST", "logs/_doc/_search"), ("POST", "logs/_create/_count"), ("POST", "_bulk"), ("POST", "logs/_update/1"), ("PUT", "logs"), ("DELETE", "logs"),
            ("POST", "logs/_delete_by_query"), ("POST", "logs/_refresh"), ("GET", "logs/_refresh"), ("GET", "_flush"), ("PUT", "logs/_search"), ("PATCH", "_plugins/_security/api/roles"), ("POST", "logs/_unknown"), ("POST", ""),
        ] {
            assert!(!reads(method, path, "{}"), "{method} {path}");
        }
        assert!(reads("POST", "_plugins/_sql", r#"{"query":" SELECT * FROM logs"}"#));
        assert!(reads("POST", "_plugins/_sql", r#"{"cursor":"d:abc"}"#));
        assert!(!reads("POST", "_plugins/_sql", r#"{"query":"DELETE FROM logs"}"#));
        assert!(!reads("POST", "_plugins/_sql", "이상한 글"));
        assert!(reads("POST", "_plugins/_ppl", r#"{"query":"source=logs | stats count() by level"}"#));
        assert!(!reads("POST", "_plugins/_ppl", r#"{"query":"source=logs | collect index=copy"}"#));
        assert!(!reads("POST", "_plugins/_ppl", r#"{"query":"source=logs | /* 옮기기 */ collect index=copy"}"#));
        assert!(reads("POST", "_plugins/_ppl", r#"{"query":"source=logs /* 앞 */ | head 5"}"#));
        // 주석으로 시작해도 명령을 알아본다. 닫지 않은 주석처럼 알 수 없는 것은 바꾸는 것으로 본다.
        for query in ["-- 앞\\nSELECT 1", "/* a */ /* b */ (SELECT 1)", "# 앞\\r\\nshow tables like %"] {
            assert!(reads("POST", "_plugins/_sql", &format!(r#"{{"query":"{query}"}}"#)), "{query}");
        }
        for query in ["-- SELECT\\nDELETE FROM logs", "/*/ SELECT */ DELETE FROM logs", "/* SELECT 1", "--SELECT 1", ""] {
            assert!(!reads("POST", "_plugins/_sql", &format!(r#"{{"query":"{query}"}}"#)), "{query}");
        }
        // 주소에 적은 질의와 GET의 본문도 본다.
        for path in ["_sql", "_plugins/_sql", "_opendistro/_sql?format=json", "_sql?sql=SELECT%20*%20FROM%20logs", "_sql?sql=select+1", "_plugins/_sql/stats", "_plugins/_ppl?query=source%3Dlogs"] {
            assert!(reads("GET", path, ""), "{path}");
        }
        for path in ["_opendistro/_sql?sql=DELETE%20FROM%20logs", "_sql?format=json&sql=delete+from+logs", "_sql?a=1;query=%2F*x*%2FDELETE FROM logs", "_sql?%73ql=DELETE FROM logs", "/_plugins/_ppl?query=source=logs | collect index=copy"] {
            assert!(!reads("GET", path, "") && !reads("POST", path, r#"{"query":"SELECT 1"}"#), "{path}");
        }
        assert!(!reads("GET", "_plugins/_sql", r#"{"query":"DELETE FROM logs"}"#));
        assert!(reads("GET", "logs/_search?q=sql:DELETE&query=delete", ""));
    }

    #[test]
    fn 위험한_요청은_까닭을_알린다() {
        let risk = |method: &str, path: &str, body: &str| classify(method, path, body).risk;
        assert_eq!(risk("DELETE", "logs/_doc/1", ""), None);
        assert_eq!(risk("DELETE", "_search/scroll", "{}"), None);
        assert!(risk("DELETE", "/logs", "").unwrap().starts_with("인덱스를 삭제합니다: logs."));
        assert!(risk("DELETE", "logs-*", "").unwrap().contains("logs-*에 맞는 모든 인덱스"));
        assert!(risk("DELETE", "_all", "").unwrap().contains("모든 인덱스"));
        assert!(risk("DELETE", "logs/_alias/a", "").unwrap().starts_with("별칭을"));
        assert!(risk("DELETE", "_index_template/t", "").unwrap().contains("_index_template/t"));
        assert!(risk("POST", "logs/_delete_by_query", "{}").is_some());
        assert!(risk("PUT", "_cluster/settings", "{}").is_some());
        assert!(risk("PUT", "logs/_settings", "{}").is_some());
        assert!(risk("POST", "_bulk", "{\"index\":{}}\n{\"delete\":1}\n").unwrap().contains("1개"));
        assert_eq!(risk("POST", "_bulk", "{\"index\":{}}\n{\"a\":1}\n"), None);
        assert!(risk("POST", "_bulk/stream", "{\"delete\":{\"_id\":\"1\"}}\n").is_some());
        for (method, path) in [
            ("POST", "_tasks/_cancel"), ("POST", "_tasks/_cancel?actions=*reindex"), ("DELETE", "_search/scroll/_all"), ("DELETE", "_search/point_in_time/_all"), ("PUT", "logs/_block/write"),
            ("PUT", "_cluster/decommission/awareness/zone/a"), ("POST", "logs/_doc/_delete_by_query"),
        ] {
            assert!(risk(method, path, "{}").is_some(), "{method} {path}");
        }
        // 검색 파이프라인은 저장된 설정이다: 검색 문맥을 닫는 것과 다르다.
        for path in ["_search/pipeline/p", "_search/pipeline/*", "/_search/pipeline", "_search/scroll/a/b", "_search"] {
            assert!(risk("DELETE", path, "").unwrap().contains("되돌릴 수 없습니다"), "{path}");
        }
        for (path, body) in [("_search/scroll/abc", ""), ("_search/scroll?scroll_id=abc", ""), ("_search/point_in_time", r#"{"pit_id":["abc"]}"#)] {
            assert_eq!(risk("DELETE", path, body), None, "{path}");
        }
        for (path, body) in [("_search/scroll", r#"{"scroll_id":"_all"}"#), ("_search/scroll?scroll_id=_all", ""), ("_search/point_in_time", r#"{"pit_id":["_all"]}"#)] {
            assert!(risk("DELETE", path, body).unwrap().contains("모두 닫습니다"), "{path}");
        }
        for (method, path, body) in [
            ("POST", "_plugins/_sql", r#"{"query":"-- 앞\nDELETE FROM logs"}"#), ("POST", "_sql", r#"{"query":"/* a */ delete from logs"}"#), ("GET", "_opendistro/_sql?sql=DELETE%20FROM%20logs", ""),
            ("POST", "logs/_doc/_bulk", "{\"delete\":{\"_id\":\"1\"}}\n"), ("POST", "_dangling/abc?accept_data_loss=true", ""), ("POST", "_remotestore/_restore", "{}"), ("PUT", "_security/user/kim", "{}"),
        ] {
            assert!(risk(method, path, body).is_some(), "{method} {path}");
        }
        assert_eq!(risk("POST", "_plugins/_sql", r#"{"query":"SELECT 1 -- DELETE"}"#), None);
        assert_eq!(risk("POST", "logs/_doc/_bulk", "{\"a\":1}"), None);
        assert_eq!(risk("POST", "_tasks/node:1/_cancel", ""), None);
        assert!(risk("POST", "_aliases", r#"{"actions":[{"remove_index":{"index":"a"}}]}"#).is_some());
        assert_eq!(risk("PUT", "logs", "{}"), None);
        assert_eq!(risk("PUT", "logs/_doc/1", "{}"), None);
        assert_eq!(risk("GET", "_cluster/settings", ""), None);
    }

    #[test]
    fn 줄마다_json을_적는_요청을_안다() {
        assert!(is_ndjson("_bulk") && is_ndjson("logs/_bulk?refresh=true") && is_ndjson("/_msearch") && !is_ndjson("_search") && !is_ndjson("logs/_doc/_bulk"));
    }

    #[test]
    fn json의_값을_바꾸지_않고_정리한다() {
        let text = r#"{"b":9007199254740993,"a":[1.10, 2],"빈":{ },"e":[],"s":"a\"b, {c}","list":[{"x":null},{"y":true}]}"#;
        let expected = "{\n  \"b\": 9007199254740993,\n  \"a\": [1.10, 2],\n  \"빈\": {},\n  \"e\": [],\n  \"s\": \"a\\\"b, {c}\",\n  \"list\": [\n    {\n      \"x\": null\n    },\n    {\n      \"y\": true\n    }\n  ]\n}";
        assert_eq!(pretty(text).unwrap(), expected);
        assert_eq!(pretty(&pretty(text).unwrap()).unwrap(), expected);
        assert_eq!(pretty(" 12 ").unwrap(), "12");
        assert!(pretty("health status index").is_none());
        // 끝없이 겹친 답은 정리하지 않는다.
        assert!(pretty(&format!("{}{}", "[".repeat(150), "]".repeat(150))).is_some());
        assert!(pretty(&format!("{}{}", "[".repeat(20_000), "]".repeat(20_000))).is_none());
        assert!(pretty("{\"a\":1}\n{\"b\":2}").is_none());
        let vector = format!("[{}]", (0..60).map(|n| format!("0.{n}")).collect::<Vec<_>>().join(","));
        let lines = pretty(&vector).unwrap();
        assert!(lines.lines().count() < 8 && lines.lines().all(|line| line.len() <= LINE + 4), "{lines}");
        let names = format!("[{}]", (0..20).map(|n| format!("\"이름{n}\"")).collect::<Vec<_>>().join(","));
        assert_eq!(pretty(&names).unwrap().lines().count(), 22);
    }

    #[test]
    fn 오류의_까닭을_뽑는다() {
        assert_eq!(error_reason(r#"{"error":{"root_cause":[{"type":"index_not_found_exception","reason":"no such index [x]"}],"type":"index_not_found_exception","reason":"no such index [x]"},"status":404}"#).unwrap(), "[index_not_found_exception] no such index [x]");
        assert_eq!(error_reason(r#"{"error":{"type":"search_phase_execution_exception","reason":"all shards failed","caused_by":{"type":"a","reason":"b","caused_by":{"type":"number_format_exception","reason":"For input string"}}}}"#).unwrap(), "[number_format_exception] For input string");
        assert_eq!(error_reason(r#"{"error":"Content-Type header [text/plain] is not supported"}"#).unwrap(), "Content-Type header [text/plain] is not supported");
        assert_eq!(error_reason(r#"{"message":"no permissions"}"#).unwrap(), "no permissions");
        assert_eq!(error_reason("<html>"), None);
    }

    #[test]
    fn 서버_종류와_버전을_읽는다() {
        let os = product(r#"{"name":"n1","cluster_name":"c","version":{"distribution":"opensearch","number":"3.7.0"},"tagline":"The OpenSearch Project: https://opensearch.org/"}"#).unwrap();
        assert_eq!((os.name.as_str(), os.version.as_str(), os.cluster.as_str(), os.node.as_str()), ("OpenSearch", "3.7.0", "c", "n1"));
        assert_eq!(product(r#"{"name":"n","cluster_name":"c","version":{"number":"7.17.0"},"tagline":"You Know, for Search"}"#).unwrap().name, "Elasticsearch");
        assert!(product(r#"{"status":"ok"}"#).is_none() && product("<html>").is_none());
    }
}
