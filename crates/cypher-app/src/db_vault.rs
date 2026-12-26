//! 저장한 DB 접속 정보: 종류(Oracle·MySQL·SQLite)·주소·계정과 암호화한 비밀번호를 `%APPDATA%\cypher\db\connections.json`에 둔다.
//!
//! - 비밀번호는 선택이다. 저장하지 않으면 접속할 때마다 묻는다.
//! - 비밀번호는 파일에 그대로 적지 않는다: S3 키·SSH 비밀번호와 같은 Windows 계정 잠금(DPAPI)으로 암호화해 적는다.
//!   그 접속 정보의 번호에 묶어 잠그므로 다른 줄의 덩어리를 옮겨 붙여 쓰지 못하고, 파일만 복사해 가서는 풀 수 없다.
//! - 화면에는 비밀번호를 돌려주지 않는다. 접속할 때 앱이 이 파일에서 직접 꺼내 쓴다(`open_at`).
//! - 주소나 사용자 이름을 고치면 저장해 둔 비밀번호는 버린다: 그 비밀번호는 다른 서버·계정의 것이다.
//! - SQLite는 서버가 아니라 이 PC에서 여는 파일이다: DB 파일의 전체 경로(`database` 칸)만 두고 주소·계정·비밀번호·시간대는 없다.

use base64::Engine;
use crate::s3_vault::{pair_rows, secret_tie};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use zeroize::{Zeroize, Zeroizing};

/// 파일의 판.
const VERSION: u32 = 1;
pub const MAX_CONNECTIONS: usize = 200;
/// 암호화한 비밀번호의 머리(형식과 판).
const MAGIC: &[u8; 4] = b"CYD1";
/// 이름·주소·사용자 이름·비밀번호의 가장 긴 길이(글자 수).
const MAX_FIELD: usize = 256;
/// 접속 주소(JDBC URL)와 추가 속성의 가장 긴 길이(글자 수).
const MAX_LONG: usize = 4000;

pub const ORACLE: &str = "oracle";
pub const MYSQL: &str = "mysql";
pub const SQLITE: &str = "sqlite";
/// 정하지 않았을 때의 세션 시간대.
pub const DEFAULT_ZONE: &str = "Asia/Seoul";

/// 파일을 읽고 쓰는 동안 잡는다(읽고 → 고치고 → 쓰는 사이에 다른 저장이 끼지 않게).
static LOCK: Mutex<()> = Mutex::new(());

pub fn vault_path() -> PathBuf {
    crate::user_dir().join("db").join("connections.json")
}

/// 파일에 적는 접속 정보 하나.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Stored {
    id: String,
    #[serde(default)]
    name: String,
    /// "oracle", "mysql", "sqlite".
    kind: String,
    #[serde(default)]
    host: String,
    /// 0이면 기본 포트(Oracle 1521, MySQL 3306).
    #[serde(default)]
    port: u16,
    /// Oracle: 서비스 이름(`sid`가 참이면 SID).
    #[serde(default)]
    service: String,
    #[serde(default)]
    sid: bool,
    /// MySQL: 접속하자마자 고를 데이터베이스(선택). SQLite: DB 파일의 전체 경로.
    #[serde(default)]
    database: String,
    /// 직접 적은 접속 주소(JDBC URL). 있으면 주소·포트·서비스 대신 이것으로 접속한다.
    #[serde(default)]
    url: String,
    #[serde(default)]
    user: String,
    /// 암호화한 비밀번호(Base64). 비어 있으면 저장하지 않은 것.
    #[serde(default)]
    password: String,
    /// 쓸 드라이버 버전. 비어 있으면 가장 새 것.
    #[serde(default)]
    driver: String,
    /// 읽기 전용: 조회가 아닌 문장을 돌리지 않는다.
    #[serde(default)]
    read_only: bool,
    /// 드라이버에 넘길 추가 속성(`이름=값`을 한 줄에 하나씩).
    #[serde(default)]
    props: String,
    /// 세션 시간대(Asia/Seoul, UTC, +09:00 …). 비어 있으면 기본값(`DEFAULT_ZONE`).
    #[serde(default)]
    time_zone: String,
}

#[derive(Default, Serialize, Deserialize)]
struct Vault {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    connections: Vec<Stored>,
}

/// 화면에 보여 주고 접속에 쓰는 접속 정보(비밀번호는 없다).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ConnInfo {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub host: String,
    pub port: u16,
    pub service: String,
    pub sid: bool,
    pub database: String,
    pub url: String,
    pub user: String,
    pub driver: String,
    pub read_only: bool,
    pub props: String,
    /// 세션 시간대. 비어 있지 않다(정하지 않았으면 기본값).
    pub time_zone: String,
    /// 비밀번호를 저장해 두었는지.
    pub has_password: bool,
}

impl From<&Stored> for ConnInfo {
    fn from(stored: &Stored) -> ConnInfo {
        ConnInfo {
            id: stored.id.clone(),
            name: stored.name.clone(),
            kind: stored.kind.clone(),
            host: stored.host.clone(),
            port: stored.port,
            service: stored.service.clone(),
            sid: stored.sid,
            database: stored.database.clone(),
            url: stored.url.clone(),
            user: stored.user.clone(),
            driver: stored.driver.clone(),
            read_only: stored.read_only,
            props: stored.props.clone(),
            time_zone: if stored.time_zone.is_empty() { DEFAULT_ZONE.to_string() } else { stored.time_zone.clone() },
            has_password: !stored.password.trim().is_empty(),
        }
    }
}

/// 화면에서 받은 접속 정보. `id`가 있으면 그것을 고친다.
#[derive(Deserialize)]
pub struct ConnInput {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: String,
    pub kind: String,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub service: String,
    #[serde(default)]
    pub sid: bool,
    #[serde(default)]
    pub database: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub user: String,
    /// 새로 저장할(또는 이번 한 번 쓸) 비밀번호. 고칠 때 비워 두면 저장해 둔 것을 그대로 둔다.
    #[serde(default)]
    pub password: String,
    /// 저장해 둔 비밀번호를 지운다.
    #[serde(default)]
    pub forget_password: bool,
    #[serde(default)]
    pub driver: String,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub props: String,
    /// 세션 시간대. 비워 두면 기본값.
    #[serde(default)]
    pub time_zone: String,
}

impl Drop for ConnInput {
    fn drop(&mut self) {
        self.password.zeroize();
    }
}

/// 접속에 쓸 접속 정보와 비밀번호(저장해 둔 것이 없으면 None).
pub struct Opened {
    pub info: ConnInfo,
    pub password: Option<Zeroizing<String>>,
}

// ───────────────────────── 다듬기 ─────────────────────────

fn plain(text: &str, what: &str, max: usize) -> Result<String, String> {
    let text = text.trim();
    if text.chars().any(char::is_control) || text.chars().count() > max {
        return Err(format!("{what}이(가) 올바르지 않습니다(줄 바꿈 없이 {max}자까지)."));
    }
    Ok(text.to_string())
}

/// 추가 속성을 `이름=값` 줄로 읽는다. 빈 줄과 `#` 줄은 건너뛴다.
pub fn parse_props(text: &str) -> Result<Vec<(String, String)>, String> {
    let mut props = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!("추가 속성은 '이름=값' 형식으로 한 줄에 하나씩 입력합니다: {line}"));
        };
        let (key, value) = (key.trim(), value.trim());
        if key.is_empty() || key.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(format!("추가 속성의 이름이 올바르지 않습니다: {line}"));
        }
        // 계정은 제 칸에 적는다: 속성으로 바꿔 넣으면 저장한 비밀번호가 다른 계정으로 나갈 수 있다.
        // password1~3은 드라이버의 여러 단계 인증용 비밀번호다(password1은 password와 같다).
        let lower = key.to_ascii_lowercase();
        if lower == "user" || matches!(lower.as_str(), "password" | "password1" | "password2" | "password3") {
            return Err("사용자 이름과 비밀번호는 추가 속성이 아니라 해당 칸에 입력합니다.".into());
        }
        props.push((key.to_string(), value.to_string()));
    }
    Ok(props)
}

/// 받은 값을 다듬어 저장할 모양으로 만든다(번호와 비밀번호는 비워 둔다).
/// `%41` 같은 표기를 글자로 되돌린다(ASCII만. 검사에만 쓰고 저장하는 주소는 사용자가 적은 그대로다).
fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        let code = (bytes[i] == b'%').then(|| text.get(i + 1..i + 3)).flatten().and_then(|hex| u8::from_str_radix(hex, 16).ok()).filter(u8::is_ascii);
        match code {
            Some(code) => {
                out.push(code as char);
                i += 3;
            }
            None => {
                let c = text[i..].chars().next().unwrap_or(' ');
                out.push(c);
                i += c.len_utf8();
            }
        }
    }
    out
}

/// SQLite DB 파일의 경로를 다듬는다. 탐색기의 "경로로 복사"가 붙이는 따옴표는 뗀다.
fn sqlite_file(text: &str) -> Result<String, String> {
    let text = plain(text, "DB 파일 경로", MAX_LONG)?;
    let path = text.strip_prefix('"').and_then(|rest| rest.strip_suffix('"')).unwrap_or(&text).trim().to_string();
    if path.is_empty() {
        return Err("DB 파일 경로가 비어 있습니다.".into());
    }
    let bytes = path.as_bytes();
    let drive = bytes.len() > 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'\\' | b'/');
    let share = path.starts_with("\\\\") || path.starts_with("//");
    if !drive && !share {
        return Err("DB 파일은 전체 경로로 입력합니다(예: C:\\자료\\app.db).".into());
    }
    // `?` 뒤는 드라이버가 설정으로 읽는다. Windows의 파일 이름에 쓸 수 없는 글자이므로 모두 막는다.
    if path.chars().skip(2).any(|c| matches!(c, '?' | '*' | '<' | '>' | '|' | '"' | ':')) {
        return Err("DB 파일 경로에 사용할 수 없는 문자가 있습니다(? * < > | \" :).".into());
    }
    Ok(path)
}

/// SQLite 접속 정보를 다듬는다: 이름, 파일, 읽기 전용, 드라이버, 추가 속성만 있다(다른 칸에 적힌 것은 버린다).
fn check_sqlite(input: &ConnInput) -> Result<Stored, String> {
    if input.props.chars().count() > MAX_LONG {
        return Err(format!("추가 속성이 너무 깁니다({MAX_LONG}자까지)."));
    }
    parse_props(&input.props)?;
    if !input.password.is_empty() {
        return Err("SQLite 접속 정보에는 비밀번호가 없습니다.".into());
    }
    Ok(Stored {
        name: input.name.trim().chars().filter(|c| !c.is_control()).take(80).collect(),
        kind: SQLITE.into(),
        database: sqlite_file(&input.database)?,
        driver: plain(&input.driver, "드라이버 버전", 40)?,
        read_only: input.read_only,
        props: input.props.trim().to_string(),
        ..Stored::default()
    })
}

fn check(input: &ConnInput) -> Result<Stored, String> {
    let kind = input.kind.trim().to_ascii_lowercase();
    if kind == SQLITE {
        return check_sqlite(input);
    }
    if kind != ORACLE && kind != MYSQL {
        return Err("DB 종류는 Oracle, MySQL, SQLite 가운데 하나여야 합니다.".into());
    }
    let url = plain(&input.url, "접속 주소(JDBC URL)", MAX_LONG)?;
    let host = plain(&input.host, "주소", MAX_FIELD)?;
    let service = plain(&input.service, "서비스 이름", MAX_FIELD)?;
    let database = plain(&input.database, "데이터베이스", MAX_FIELD)?;
    let user = plain(&input.user, "사용자 이름", MAX_FIELD)?;
    let driver = plain(&input.driver, "드라이버 버전", 40)?;
    let time_zone = plain(&input.time_zone, "시간대", 64)?;
    // 이름이 맞는지는 접속할 때 실행 환경이 본다. 여기서는 DB에 보낼 문장을 깨뜨릴 글자만 막는다.
    if !time_zone.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '_' | '+' | '-' | ':' | '.')) {
        return Err(format!("시간대가 올바르지 않습니다: {time_zone} (예: Asia/Seoul, UTC, +09:00)"));
    }
    let name: String = input.name.trim().chars().filter(|c| !c.is_control()).take(80).collect();
    if input.props.chars().count() > MAX_LONG {
        return Err(format!("추가 속성이 너무 깁니다({MAX_LONG}자까지)."));
    }
    parse_props(&input.props)?;
    if url.is_empty() {
        if host.is_empty() {
            return Err("접속할 주소가 비어 있습니다.".into());
        }
        if host.chars().any(|c| c.is_whitespace() || matches!(c, '/' | '@' | '?' | '#')) {
            return Err(format!("주소가 올바르지 않습니다: {host} (공백 없이 서버 이름이나 IP만 입력하세요)"));
        }
        if kind == ORACLE && service.is_empty() {
            return Err(if input.sid { "SID가 비어 있습니다." } else { "서비스 이름이 비어 있습니다." }.into());
        }
        if [&service, &database].iter().any(|text| text.chars().any(|c| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '@'))) {
            return Err("서비스 이름·데이터베이스에는 공백이나 / ? # @ 문자를 넣을 수 없습니다.".into());
        }
    } else {
        let scheme = if kind == ORACLE { "jdbc:oracle:" } else { "jdbc:mysql:" };
        // `%70assword`처럼 돌려 적은 것도 같은 글자로 본다.
        let lower = percent_decoded(&url).to_ascii_lowercase();
        if !lower.starts_with(scheme) {
            return Err(format!("접속 주소는 '{scheme}'(으)로 시작해야 합니다."));
        }
        // 주소에 적은 비밀번호는 암호화되지 않은 채 저장되고 화면에도 보인다: 비밀번호 칸으로만 받는다.
        //   jdbc:mysql://user:pw@host/db · …?password=pw · jdbc:oracle:thin:user/pw@host
        let before_at = lower.split_once('@').map_or("", |(head, _)| head);
        let inline = if kind == ORACLE { before_at.rsplit(':').next().is_some_and(|account| account.contains('/')) } else { before_at.split_once("//").is_some_and(|(_, account)| account.contains(':') && !account.contains(['/', '?'])) };
        let tight = lower.replace(' ', "");
        if inline || ["password=", "password1=", "password2=", "password3="].iter().any(|key| tight.contains(key)) {
            return Err("접속 주소에는 비밀번호를 넣을 수 없습니다(암호화되지 않고 저장됩니다). 비밀번호 칸에 입력해 주세요.".into());
        }
        // 앱이 꺼 두는 속성은 주소로도 켜지 못한다(주소 안의 호스트별 속성은 앱이 넘기는 값보다 앞선다).
        if kind != ORACLE {
            if let Some(name) = ["allowloadlocalinfile", "allowurlinlocalinfile", "autodeserialize", "allowmultiqueries", "useserverprepstmts", "usecursorfetch"].iter().find(|name| tight.contains(**name)) {
                return Err(format!("접속 주소에는 이 속성을 사용할 수 없습니다: {name}"));
            }
        }
    }
    if user.is_empty() {
        return Err("사용자 이름이 비어 있습니다.".into());
    }
    if input.password.chars().count() > MAX_FIELD || input.password.contains(['\r', '\n', '\0']) {
        return Err("비밀번호에는 줄 바꿈을 넣을 수 없습니다(256자까지).".into());
    }
    Ok(Stored {
        id: String::new(),
        name,
        kind,
        host,
        port: input.port,
        service,
        sid: input.sid,
        database,
        url,
        user,
        password: String::new(),
        driver,
        read_only: input.read_only,
        props: input.props.trim().to_string(),
        time_zone: if time_zone == DEFAULT_ZONE { String::new() } else { time_zone },
    })
}

/// 저장해 둔 비밀번호를 그대로 써도 되는 사이인가: 접속하는 서버와 계정이 같다.
fn same_account(a: &Stored, b: &Stored) -> bool {
    a.kind == b.kind
        && a.host.eq_ignore_ascii_case(&b.host)
        && a.port == b.port
        && a.service == b.service
        && a.sid == b.sid
        && a.url == b.url
        && a.user == b.user
        && a.props == b.props
}

// ───────────────────────── 암호화 ─────────────────────────

fn entropy(id: &str) -> Vec<u8> {
    format!("cypher.db.v1:{id}").into_bytes()
}

fn seal(id: &str, password: &str) -> Result<String, String> {
    let wrapped = crate::s3_vault::dpapi(password.as_bytes(), &entropy(id), true)?;
    let mut blob = MAGIC.to_vec();
    blob.extend_from_slice(&wrapped);
    Ok(base64::engine::general_purpose::STANDARD.encode(blob))
}

fn open(id: &str, sealed: &str) -> Result<Zeroizing<String>, String> {
    let broken = || "저장한 비밀번호를 읽을 수 없습니다(파일이 손상됐거나 다른 Windows 계정에서 저장한 것입니다). 비밀번호를 다시 저장해 주세요.".to_string();
    let blob = base64::engine::general_purpose::STANDARD.decode(sealed.trim()).map_err(|_| broken())?;
    if blob.len() < MAGIC.len() || &blob[..MAGIC.len()] != MAGIC {
        return Err(broken());
    }
    let mut plain = crate::s3_vault::dpapi(&blob[MAGIC.len()..], &entropy(id), false).map_err(|_| broken())?;
    let text = String::from_utf8(std::mem::take(&mut plain)).map_err(|e| {
        let mut bytes = e.into_bytes();
        bytes.zeroize();
        broken()
    })?;
    Ok(Zeroizing::new(text))
}

fn new_id() -> Result<String, String> {
    let mut bytes = [0u8; 8];
    crate::s3_vault::random(&mut bytes)?;
    Ok(format!("d{}", cypher_core::s3::hex(&bytes)))
}

// ───────────────────────── 파일 ─────────────────────────

fn load(path: &Path) -> Result<Option<Vault>, String> {
    match std::fs::read(path) {
        Ok(bytes) => {
            let bytes = bytes.strip_prefix(crate::s3_vault::BOM.as_bytes()).unwrap_or(&bytes);
            let vault: Vault = serde_json::from_slice(bytes).map_err(|e| format!("DB 접속 정보 파일을 읽을 수 없습니다({}): {}", path.display(), crate::s3_vault::json_problem(&e)))?;
            Ok(Some(vault))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("DB 접속 정보 파일을 읽을 수 없습니다({}): {e}", path.display())),
    }
}

/// 옆에 새로 쓴 뒤 이름을 바꿔 넣는다(쓰다가 꺼져도 앞의 파일이 남는다).
fn store(path: &Path, vault: &Vault) -> Result<(), String> {
    use std::io::Write;
    let fail = |e: std::io::Error| format!("DB 접속 정보를 저장하지 못했습니다({}): {e}", path.display());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(fail)?;
    }
    let text = serde_json::to_vec_pretty(vault).map_err(|e| e.to_string())?;
    let temp = path.with_extension("json.new");
    {
        let mut file = std::fs::File::create(&temp).map_err(fail)?;
        file.write_all(&text).map_err(fail)?;
        file.sync_all().map_err(fail)?;
    }
    std::fs::rename(&temp, path).map_err(fail)
}

fn guard() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn list_at(path: &Path) -> Result<Vec<ConnInfo>, String> {
    let _guard = guard();
    Ok(load(path)?.map(|vault| vault.connections.iter().map(ConnInfo::from).collect()).unwrap_or_default())
}

/// 접속 정보를 더하거나 고친다.
pub fn save_at(path: &Path, input: &ConnInput) -> Result<ConnInfo, String> {
    let mut stored = check(input)?;
    let _guard = guard();
    let mut vault = load(path)?.unwrap_or_default();
    let at = match input.id.as_deref().filter(|id| !id.is_empty()) {
        Some(id) => Some(vault.connections.iter().position(|c| c.id == id).ok_or("편집하려는 접속 정보가 없습니다(삭제되었습니다).")?),
        None => None,
    };
    stored.id = match at {
        Some(at) => vault.connections[at].id.clone(),
        None => new_id()?,
    };
    stored.password = if !input.password.is_empty() {
        seal(&stored.id, &input.password)?
    } else {
        match at {
            Some(at) if !input.forget_password && same_account(&vault.connections[at], &stored) => vault.connections[at].password.clone(),
            _ => String::new(),
        }
    };
    let info = ConnInfo::from(&stored);
    match at {
        Some(at) => vault.connections[at] = stored,
        None => {
            if vault.connections.len() >= MAX_CONNECTIONS {
                return Err(format!("DB 접속 정보는 {MAX_CONNECTIONS}개까지 저장합니다."));
            }
            vault.connections.insert(0, stored);
        }
    }
    vault.version = VERSION;
    store(path, &vault)?;
    Ok(info)
}

pub fn remove_at(path: &Path, id: &str) -> Result<(), String> {
    let _guard = guard();
    let Some(mut vault) = load(path)? else { return Ok(()) };
    let before = vault.connections.len();
    vault.connections.retain(|c| c.id != id);
    if vault.connections.len() == before {
        return Ok(());
    }
    store(path, &vault)
}

/// 접속에 쓸 접속 정보와 저장해 둔 비밀번호를 꺼낸다.
pub fn open_at(path: &Path, id: &str) -> Result<Opened, String> {
    let stored = {
        let _guard = guard();
        load(path)?.and_then(|vault| vault.connections.into_iter().find(|c| c.id == id)).ok_or("저장한 접속 정보가 없습니다(삭제되었습니다).")?
    };
    let password = if stored.password.trim().is_empty() { None } else { Some(open(&stored.id, &stored.password)?) };
    Ok(Opened { info: ConnInfo::from(&stored), password })
}

/// 저장하지 않고 접속해 볼 때: 받은 값을 다듬고, 비밀번호를 적지 않았으면 고치는 줄에 저장해 둔 것을 쓴다
/// (서버와 계정이 그대로일 때만).
pub fn draft_at(path: &Path, input: &ConnInput) -> Result<Opened, String> {
    let mut stored = check(input)?;
    stored.id = input.id.clone().unwrap_or_default();
    let mut password = if input.password.is_empty() { None } else { Some(Zeroizing::new(input.password.clone())) };
    if password.is_none() && !input.forget_password && !stored.id.is_empty() {
        let old = {
            let _guard = guard();
            load(path)?.and_then(|vault| vault.connections.into_iter().find(|c| c.id == stored.id))
        };
        if let Some(old) = old.filter(|old| same_account(old, &stored) && !old.password.trim().is_empty()) {
            password = Some(open(&old.id, &old.password)?);
        }
    }
    Ok(Opened { info: ConnInfo::from(&stored), password })
}

// ───────────────────────── 내보내기·가져오기 ─────────────────────────
// 다른 PC로 옮기려고 접속 정보를 내보내고 가져온다(`conn_io.rs`). 여기서는 비밀번호를 풀어 꺼내고(내보내기) 받은 비밀번호를
// 이 PC의 Windows 계정으로 다시 암호화해 저장한다(가져오기). 꺼낸 비밀번호는 디스크에 그대로 쓰지 않는다.

/// 내보내는 DB 접속 정보 하나(비밀번호는 원문. 내보낼 때 암호화 토큰으로 통째로 암호화한다: conn_io.rs).
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlainDb {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub host: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub port: u16,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub service: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub sid: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub database: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    pub user: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub password: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub driver: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub read_only: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub props: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub time_zone: String,
}

fn is_zero(port: &u16) -> bool {
    *port == 0
}

fn is_false(on: &bool) -> bool {
    !*on
}

impl Drop for PlainDb {
    fn drop(&mut self) {
        self.password.zeroize();
    }
}

/// 화면과 기록에 적는 이름: 붙인 이름, 없으면 `계정@주소`(SQLite는 파일 이름).
fn label_of(stored: &Stored) -> String {
    if !stored.name.is_empty() {
        stored.name.clone()
    } else if stored.kind == SQLITE {
        stored.database.rsplit(['\\', '/']).next().unwrap_or(&stored.database).to_string()
    } else if stored.host.is_empty() {
        stored.user.clone()
    } else {
        format!("{}@{}", stored.user, stored.host)
    }
}

/// 어디에 누구로 접속하는지(화면의 표기와 같다): 직접 적은 접속 주소, 아니면 `계정@주소:포트/서비스`(SQLite는 파일 경로).
fn place_of(stored: &Stored) -> String {
    if stored.kind == SQLITE {
        return stored.database.clone();
    }
    if !stored.url.is_empty() {
        return stored.url.clone();
    }
    let oracle = stored.kind == ORACLE;
    let port = match stored.port {
        0 if oracle => 1521,
        0 => 3306,
        port => port,
    };
    if oracle {
        format!("{}@{}:{port}{}{}", stored.user, stored.host, if stored.sid { ':' } else { '/' }, stored.service)
    } else if stored.database.is_empty() {
        format!("{}@{}:{port}", stored.user, stored.host)
    } else {
        format!("{}@{}:{port}/{}", stored.user, stored.host, stored.database)
    }
}

/// 저장한 접속 정보를 모두 내보낼 모양으로 꺼낸다(비밀번호는 풀어서). 풀 수 없는 비밀번호는 빼고, 그 접속 정보의 이름을 함께 돌려준다.
pub fn export_at(path: &Path) -> Result<(Vec<PlainDb>, Vec<String>), String> {
    let connections = {
        let _guard = guard();
        load(path)?.unwrap_or_default().connections
    };
    let mut out = Vec::with_capacity(connections.len());
    let mut missing = Vec::new();
    for stored in connections {
        let password = if stored.password.trim().is_empty() {
            String::new()
        } else {
            match open(&stored.id, &stored.password) {
                Ok(password) => password.to_string(),
                Err(_) => {
                    missing.push(label_of(&stored));
                    String::new()
                }
            }
        };
        out.push(PlainDb {
            name: stored.name.clone(),
            kind: stored.kind.clone(),
            host: stored.host.clone(),
            port: stored.port,
            service: stored.service.clone(),
            sid: stored.sid,
            database: stored.database.clone(),
            url: stored.url.clone(),
            user: stored.user.clone(),
            password,
            driver: stored.driver.clone(),
            read_only: stored.read_only,
            props: stored.props.clone(),
            time_zone: stored.time_zone.clone(),
        });
    }
    Ok((out, missing))
}

/// 가져올 접속 정보 하나를 미리 본 것.
#[derive(Debug, Serialize)]
pub struct DbPreview {
    pub name: String,
    pub kind: String,
    /// 어디에 누구로 접속하는지(`계정@주소:포트/서비스`나 직접 적은 접속 주소).
    pub place: String,
    pub password: bool,
    pub read_only: bool,
    /// 드라이버에 넘길 추가 속성이 있는지.
    pub props: bool,
    /// 같은 것(이름·서버·계정)이 이미 있어 그 줄을 고치게 되는지.
    pub replaces: bool,
    /// 고치면 그 줄의 읽기 전용이 풀리는지(지금은 읽기 전용인데 가져올 것은 아니다).
    pub loosens: bool,
    /// 고치면 저장해 둔 비밀번호가 지워지는지(가져올 것에 비밀번호가 없고 추가 속성이 달라졌다).
    pub drops_password: bool,
}

/// 가져올 것을 다듬는다(화면에서 저장할 때와 같은 검사. 잘못된 줄이 있으면 몇 번째인지 알린다). 번호와 비밀번호는 비어 있다.
fn checked(list: &[PlainDb]) -> Result<Vec<Stored>, String> {
    let mut out = Vec::with_capacity(list.len());
    for (index, plain) in list.iter().enumerate() {
        let input = ConnInput {
            id: None,
            name: plain.name.clone(),
            kind: plain.kind.clone(),
            host: plain.host.clone(),
            port: plain.port,
            service: plain.service.clone(),
            sid: plain.sid,
            database: plain.database.clone(),
            url: plain.url.clone(),
            user: plain.user.clone(),
            password: plain.password.clone(),
            forget_password: false,
            driver: plain.driver.clone(),
            read_only: plain.read_only,
            props: plain.props.clone(),
            time_zone: plain.time_zone.clone(),
        };
        out.push(check(&input).map_err(|why| format!("DB {}번째 접속 정보: {why}", index + 1))?);
    }
    Ok(out)
}

/// 가져올 때 같은 것으로 보는 사이: 이름과 접속하는 곳(서버·계정·데이터베이스)이 같다.
/// 같은 서버에 이름만 달리해 둔 것(읽기 전용과 보통 등)은 서로 다른 접속 정보다.
fn same_entry(a: &Stored, b: &Stored) -> bool {
    a.name == b.name
        && a.kind == b.kind
        && a.host.eq_ignore_ascii_case(&b.host)
        && a.port == b.port
        && a.service == b.service
        && a.sid == b.sid
        && a.database == b.database
        && a.url == b.url
        && a.user == b.user
}

/// 가져올 것마다 고칠 줄(`pair_rows`). 미리 보기와 가져오기가 함께 쓴다.
/// 이름을 비운 채 같은 계정을 읽기 전용과 보통으로 나눠 둔 줄이 있을 수 있다: 그때는 읽기 전용 여부까지 같아야 틀림없는 짝이다.
fn pairs(existing: &[Stored], rows: &[Stored], list: &[PlainDb]) -> Vec<Option<usize>> {
    let held: Vec<Option<Zeroizing<String>>> = existing
        .iter()
        .map(|old| rows.iter().any(|row| same_entry(old, row)).then(|| open(&old.id, &old.password).ok()).flatten())
        .collect();
    pair_rows(existing.len(), rows.len(), |at, new| {
        let (old, row) = (&existing[at], &rows[new]);
        let others = old.driver == row.driver && old.props == row.props && old.time_zone == row.time_zone;
        same_entry(old, row).then(|| (old.read_only == row.read_only, (others, secret_tie(held[at].as_ref().map(|p| p.as_str()), &list[new].password))))
    })
}

pub fn preview_at(path: &Path, list: &[PlainDb]) -> Result<Vec<DbPreview>, String> {
    let rows = checked(list)?;
    let existing = {
        let _guard = guard();
        load(path)?.unwrap_or_default().connections
    };
    let pairs = pairs(&existing, &rows, list);
    Ok(rows
        .iter()
        .zip(list)
        .zip(pairs)
        .map(|((row, plain), at)| {
            let old = at.map(|at| &existing[at]);
            DbPreview {
                name: label_of(row),
                kind: row.kind.clone(),
                place: place_of(row),
                password: !plain.password.is_empty(),
                read_only: row.read_only,
                props: !row.props.is_empty(),
                replaces: old.is_some(),
                loosens: old.is_some_and(|old| old.read_only && !row.read_only),
                drops_password: old.is_some_and(|old| !old.password.trim().is_empty() && plain.password.is_empty() && !same_account(old, row)),
            }
        })
        .collect())
}

/// SQLite 접속 정보가 들어 있는지(내보낸 것의 판을 정할 때 본다: SQLite를 모르는 예전 판은 읽지 못한다).
pub fn has_sqlite(list: &[PlainDb]) -> bool {
    list.iter().any(|plain| plain.kind == SQLITE)
}

/// 미리 확인만 한다.
pub fn validate(list: &[PlainDb]) -> Result<(), String> {
    checked(list).map(drop)
}

/// 가져온다: 같은 것이 있으면 그 줄을 고치고, 없으면 더한다. (더한 수, 고친 수)를 돌려준다.
/// 고칠 때 파일에 비밀번호가 없으면 저장해 둔 것을 둔다(추가 속성까지 그대로일 때만: `same_account`).
pub fn import_at(path: &Path, list: &[PlainDb]) -> Result<(usize, usize), String> {
    let rows = checked(list)?;
    let _guard = guard();
    let mut vault = load(path)?.unwrap_or_default();
    let (mut added, mut replaced) = (0, 0);
    let pairs = pairs(&vault.connections, &rows, list);
    for ((mut row, plain), at) in rows.into_iter().zip(list).zip(pairs) {
        match at {
            Some(at) => {
                let old = &vault.connections[at];
                row.id = old.id.clone();
                row.password = if !plain.password.is_empty() {
                    seal(&row.id, &plain.password)?
                } else if same_account(old, &row) {
                    old.password.clone()
                } else {
                    String::new()
                };
                vault.connections[at] = row;
                replaced += 1;
            }
            None => {
                if vault.connections.len() >= MAX_CONNECTIONS {
                    return Err(format!("DB 접속 정보는 {MAX_CONNECTIONS}개까지 저장합니다. 지금 {}개가 있어 더 가져올 수 없습니다.", vault.connections.len()));
                }
                row.id = new_id()?;
                if !plain.password.is_empty() {
                    row.password = seal(&row.id, &plain.password)?;
                }
                vault.connections.push(row);
                added += 1;
            }
        }
    }
    vault.version = VERSION;
    store(path, &vault)?;
    Ok((added, replaced))
}

// ───────────────────────── 명령 ─────────────────────────

#[tauri::command]
pub fn db_conns() -> Result<Vec<ConnInfo>, String> {
    list_at(&vault_path())
}

#[tauri::command]
pub fn db_conn_save(input: ConnInput) -> Result<ConnInfo, String> {
    save_at(&vault_path(), &input)
}

#[tauri::command]
pub fn db_conn_remove(id: String) -> Result<(), String> {
    remove_at(&vault_path(), &id)
}

/// 새 SQLite DB 파일을 만든다. 0바이트 파일이 빈 DB이고, 처음 쓸 때 SQLite가 머리를 적는다. 이미 있는 파일은 건드리지 않는다.
fn create_sqlite(path: &Path) -> Result<(), String> {
    match std::fs::OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(format!("이미 있는 파일입니다: {} — 그 DB를 열려면 [찾아보기]로 선택하세요.", path.display())),
        Err(e) => Err(format!("파일을 만들지 못했습니다({}): {e}", path.display())),
    }
}

/// SQLite DB 파일을 고른다. `create`면 새 파일의 자리를 물어 빈 DB를 만든다. 창을 닫으면 None.
#[tauri::command]
pub async fn db_file_pick(create: bool) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let dialog = rfd::FileDialog::new().add_filter("SQLite DB", &["db", "sqlite", "sqlite3", "db3", "s3db"]);
        let picked = if create {
            dialog.set_title("새 SQLite DB 파일").set_file_name("새 DB.db").save_file()
        } else {
            dialog.add_filter("모든 파일", &["*"]).set_title("SQLite DB 파일").pick_file()
        };
        let Some(path) = picked else { return Ok(None) };
        if create {
            create_sqlite(&path)?;
        }
        Ok(Some(path.to_string_lossy().into_owned()))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cypher-db-vault-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("connections.json")
    }

    fn done(path: &Path) {
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    fn sqlite(file: &str) -> ConnInput {
        let mut input = oracle("");
        (input.name, input.kind, input.database) = (String::new(), "sqlite".into(), file.into());
        (input.host, input.user, input.props) = ("버릴 것".into(), "버릴 것".into(), String::new());
        input
    }

    #[test]
    fn sqlite는_파일의_전체_경로만_둔다() {
        let path = temp("sqlite");
        let info = save_at(&path, &sqlite(" \"C:\\자료\\주문 DB.sqlite3\" ")).unwrap();
        assert_eq!((info.kind.as_str(), info.database.as_str(), info.host.as_str(), info.user.as_str(), info.port), ("sqlite", "C:\\자료\\주문 DB.sqlite3", "", "", 0));
        assert!(!info.has_password);
        for file in ["", "app.db", "..\\app.db", "C:app.db", "C:\\a.db?mode=memory", "C:\\a.db:stream", ":memory:", "file:C:/a.db", "C:\\a\nb.db"] {
            assert!(save_at(&path, &sqlite(file)).is_err(), "{file}");
        }
        assert!(save_at(&path, &sqlite("\\\\server\\share\\a.db")).is_ok());
        assert!(save_at(&path, &sqlite("D:/data/a.db")).is_ok());
        let mut with_password = sqlite("C:\\a.db");
        with_password.password = "x".into();
        assert!(save_at(&path, &with_password).is_err());

        // 내보내고 가져온다.
        let (plain, missing) = export_at(&path).unwrap();
        assert!(missing.is_empty() && has_sqlite(&plain));
        let to = temp("sqlite-to");
        let seen = preview_at(&to, &plain).unwrap();
        let old = seen.iter().find(|row| row.place.contains("주문")).unwrap();
        assert_eq!((old.name.as_str(), old.place.as_str(), old.password), ("주문 DB.sqlite3", "C:\\자료\\주문 DB.sqlite3", false));
        assert_eq!(import_at(&to, &plain).unwrap(), (3, 0));
        assert_eq!(import_at(&to, &plain).unwrap(), (0, 3));
        done(&path);
        done(&to);
    }

    #[test]
    fn 새_sqlite_파일은_있는_파일을_덮어쓰지_않는다() {
        let path = temp("sqlite-new").with_file_name("새.db");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        create_sqlite(&path).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);
        std::fs::write(&path, b"data").unwrap();
        assert!(create_sqlite(&path).unwrap_err().contains("이미 있는"));
        assert_eq!(std::fs::read(&path).unwrap(), b"data");
        done(&path);
    }

    fn oracle(password: &str) -> ConnInput {
        ConnInput {
            id: None,
            name: "개발".into(),
            kind: "Oracle".into(),
            host: " db.example.com ".into(),
            port: 1521,
            service: "ORCL".into(),
            sid: false,
            database: String::new(),
            url: String::new(),
            user: "scott".into(),
            password: password.into(),
            forget_password: false,
            driver: String::new(),
            read_only: false,
            props: String::new(),
            time_zone: String::new(),
        }
    }

    #[test]
    fn 저장하면_비밀번호는_암호화되고_접속할_때_풀린다() {
        let path = temp("seal");
        let info = save_at(&path, &oracle("tiger 비밀")).unwrap();
        assert_eq!(info.kind, "oracle");
        assert_eq!(info.host, "db.example.com");
        assert!(info.has_password);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("tiger"), "파일에 비밀번호 원문이 없어야 한다");
        let opened = open_at(&path, &info.id).unwrap();
        assert_eq!(opened.password.as_deref().map(String::as_str), Some("tiger 비밀"));
        assert_eq!(list_at(&path).unwrap(), vec![info]);
        done(&path);
    }

    #[test]
    fn 시간대는_정하지_않으면_서울이고_바꿔도_비밀번호는_남는다() {
        let path = temp("zone");
        let info = save_at(&path, &oracle("tiger")).unwrap();
        assert_eq!(info.time_zone, DEFAULT_ZONE);
        let mut input = oracle("");
        input.id = Some(info.id.clone());
        input.time_zone = " +05:30 ".into();
        let changed = save_at(&path, &input).unwrap();
        assert_eq!(changed.time_zone, "+05:30");
        assert!(changed.has_password, "시간대만 바꿨으면 저장한 비밀번호를 그대로 둔다");
        assert_eq!(open_at(&path, &info.id).unwrap().info.time_zone, "+05:30");
        input.time_zone = "UTC".into();
        assert_eq!(save_at(&path, &input).unwrap().time_zone, "UTC");
        done(&path);
    }

    #[test]
    fn 비밀번호_없이도_저장하고_고칠_때_비우면_그대로_둔다() {
        let path = temp("keep");
        let none = save_at(&path, &oracle("")).unwrap();
        assert!(!none.has_password);
        assert!(open_at(&path, &none.id).unwrap().password.is_none());

        let mut with = oracle("tiger");
        with.id = Some(none.id.clone());
        assert!(save_at(&path, &with).unwrap().has_password);
        // 이름만 고친다: 비밀번호 칸은 비어 있다.
        let mut rename = oracle("");
        rename.id = Some(none.id.clone());
        rename.name = "운영".into();
        let renamed = save_at(&path, &rename).unwrap();
        assert!(renamed.has_password);
        assert_eq!(renamed.name, "운영");
        assert_eq!(open_at(&path, &none.id).unwrap().password.as_deref().map(String::as_str), Some("tiger"));
        assert_eq!(list_at(&path).unwrap().len(), 1);
        done(&path);
    }

    #[test]
    fn 서버나_계정을_고치면_저장한_비밀번호를_버린다() {
        let path = temp("drop");
        let saved = save_at(&path, &oracle("tiger")).unwrap();
        for change in [
            |c: &mut ConnInput| c.host = "other.example.com".into(),
            |c: &mut ConnInput| c.user = "system".into(),
            |c: &mut ConnInput| c.port = 1522,
            |c: &mut ConnInput| c.url = "jdbc:oracle:thin:@//evil.example.com:1521/ORCL".into(),
            |c: &mut ConnInput| c.props = "oracle.net.something=1".into(),
        ] {
            let mut again = oracle("tiger");
            again.id = Some(saved.id.clone());
            save_at(&path, &again).unwrap();
            let mut edit = oracle("");
            edit.id = Some(saved.id.clone());
            change(&mut edit);
            assert!(!save_at(&path, &edit).unwrap().has_password);
        }
        // 지우라고 하면 지운다.
        let mut again = oracle("tiger");
        again.id = Some(saved.id.clone());
        save_at(&path, &again).unwrap();
        let mut forget = oracle("");
        forget.id = Some(saved.id.clone());
        forget.forget_password = true;
        assert!(!save_at(&path, &forget).unwrap().has_password);
        done(&path);
    }

    #[test]
    fn 저장하지_않고_접속해_볼_때는_적은_비밀번호나_저장해_둔_것을_쓴다() {
        let path = temp("draft");
        let saved = save_at(&path, &oracle("tiger")).unwrap();
        // 새로 적은 것이 앞선다.
        let mut typed = oracle("lion");
        typed.id = Some(saved.id.clone());
        assert_eq!(draft_at(&path, &typed).unwrap().password.as_deref().map(String::as_str), Some("lion"));
        // 비워 두면 저장해 둔 것.
        let mut blank = oracle("");
        blank.id = Some(saved.id.clone());
        assert_eq!(draft_at(&path, &blank).unwrap().password.as_deref().map(String::as_str), Some("tiger"));
        // 서버를 바꿨으면 저장해 둔 것을 내주지 않는다.
        blank.host = "other.example.com".into();
        assert!(draft_at(&path, &blank).unwrap().password.is_none());
        // 새 접속 정보에는 저장해 둔 것이 없다.
        assert!(draft_at(&path, &oracle("")).unwrap().password.is_none());
        done(&path);
    }

    #[test]
    fn 올바르지_않은_값은_받지_않는다() {
        let path = temp("bad");
        let bad = |change: fn(&mut ConnInput)| {
            let mut input = oracle("x");
            change(&mut input);
            save_at(&path, &input).is_err()
        };
        assert!(bad(|c| c.kind = "postgres".into()));
        assert!(bad(|c| c.host = String::new()));
        assert!(bad(|c| c.host = "a b".into()));
        assert!(bad(|c| c.host = "host/evil".into()));
        assert!(bad(|c| c.service = String::new()));
        assert!(bad(|c| c.user = String::new()));
        assert!(bad(|c| c.password = "a\nb".into()));
        assert!(bad(|c| c.url = "jdbc:mysql://h/db".into()));
        assert!(bad(|c| c.url = "http://h".into()));
        // 주소에 비밀번호를 적지 못한다(암호화되지 않고 저장된다).
        assert!(bad(|c| c.url = "jdbc:oracle:thin:scott/tiger@//h:1521/ORCL".into()));
        assert!(bad(|c| c.url = "jdbc:oracle:thin:@//h:1521/ORCL?Password=x".into()));
        assert!(bad(|c| c.url = "jdbc:oracle:thin:@//h:1521/ORCL?pass%77ord1=x".into()));
        assert!(bad(|c| c.props = "password1=x".into()));
        assert_eq!(percent_decoded("a%41%zz한%2"), "aA%zz한%2");
        assert!(bad(|c| c.props = "한 줄".into()));
        assert!(bad(|c| c.time_zone = "Asia/Seoul'; DROP".into()));
        assert!(bad(|c| c.time_zone = "Asia Seoul".into()));
        assert!(bad(|c| c.props = "password=1".into()));
        assert!(bad(|c| c.props = "USER=sys".into()));
        assert!(!path.exists());
        // 접속 주소를 직접 적으면 주소·서비스 칸은 비어도 된다.
        let mut url = oracle("x");
        url.host = String::new();
        url.service = String::new();
        url.url = "jdbc:oracle:thin:@(DESCRIPTION=(ADDRESS=(PROTOCOL=TCP)(HOST=h)(PORT=1521))(CONNECT_DATA=(SID=X)))".into();
        assert!(save_at(&path, &url).is_ok());
        // MySQL은 서비스 이름이 없어도 된다.
        let mut mysql = oracle("x");
        mysql.kind = "mysql".into();
        mysql.service = String::new();
        mysql.port = 0;
        assert_eq!(save_at(&path, &mysql).unwrap().kind, "mysql");
        done(&path);
    }

    #[test]
    fn 추가_속성을_읽는다() {
        assert_eq!(
            parse_props("# 설명\n\nallowPublicKeyRetrieval = true\nsslMode=DISABLED\n").unwrap(),
            vec![("allowPublicKeyRetrieval".to_string(), "true".to_string()), ("sslMode".to_string(), "DISABLED".to_string())]
        );
        assert_eq!(parse_props("a=b=c").unwrap(), vec![("a".to_string(), "b=c".to_string())]);
        assert!(parse_props("=x").is_err());
        assert!(parse_props("a b=x").is_err());
    }

    #[test]
    fn 지우고_없는_것을_열면_알린다() {
        let path = temp("remove");
        let a = save_at(&path, &oracle("x")).unwrap();
        remove_at(&path, &a.id).unwrap();
        remove_at(&path, &a.id).unwrap();
        assert!(list_at(&path).unwrap().is_empty());
        assert!(open_at(&path, &a.id).is_err());
        let mut gone = oracle("x");
        gone.id = Some(a.id);
        assert!(save_at(&path, &gone).is_err());
        done(&path);
    }

    #[test]
    fn 내보낸_것을_가져오면_같은_것은_고치고_없는_것은_더한다() {
        let from = temp("export");
        save_at(&from, &oracle("tiger")).unwrap();
        let mut mysql = oracle("");
        mysql.name = "주문".into();
        mysql.kind = "mysql".into();
        mysql.service = String::new();
        mysql.port = 0;
        mysql.database = "shop".into();
        mysql.read_only = true;
        mysql.props = "sslMode=DISABLED".into();
        mysql.time_zone = "UTC".into();
        save_at(&from, &mysql).unwrap();
        let (list, missing) = export_at(&from).unwrap();
        assert!(missing.is_empty());
        assert_eq!(list.len(), 2);
        // save_at은 새 것을 앞에 넣는다: 주문(MySQL), 개발(Oracle) 순서.
        assert_eq!((list[0].name.as_str(), list[0].password.as_str(), list[0].time_zone.as_str()), ("주문", "", "UTC"));
        assert_eq!((list[1].name.as_str(), list[1].password.as_str(), list[1].time_zone.as_str()), ("개발", "tiger", ""));

        let to = temp("import");
        let seen = preview_at(&to, &list).unwrap();
        assert_eq!(seen[0].place, "scott@db.example.com:3306/shop");
        assert_eq!(seen[1].place, "scott@db.example.com:1521/ORCL");
        assert!(!seen[0].password && seen[0].read_only && seen[0].props && !seen[0].replaces);
        assert!(seen[1].password && !seen[1].replaces);
        assert_eq!(import_at(&to, &list).unwrap(), (2, 0));
        let listed = list_at(&to).unwrap();
        assert_eq!(listed.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["주문", "개발"]);
        assert!(listed[0].read_only && listed[0].props == "sslMode=DISABLED" && listed[0].time_zone == "UTC" && !listed[0].has_password);
        assert_eq!(listed[1].time_zone, DEFAULT_ZONE);
        assert_eq!(open_at(&to, &listed[1].id).unwrap().password.as_deref().map(String::as_str), Some("tiger"));
        assert!(!std::fs::read_to_string(&to).unwrap().contains("tiger"));

        // 다시 가져오면 고친다(늘지 않고 번호도 그대로). 파일에 비밀번호가 없는 줄은 저장해 둔 것을 둔다.
        let mut again = list.clone();
        again[1].password = String::new();
        again[1].read_only = true;
        assert!(preview_at(&to, &again).unwrap().iter().all(|p| p.replaces));
        assert_eq!(import_at(&to, &again).unwrap(), (0, 2));
        let after = list_at(&to).unwrap();
        assert_eq!(after.len(), 2);
        assert_eq!(after[1].id, listed[1].id);
        assert!(after[1].read_only);
        assert_eq!(open_at(&to, &after[1].id).unwrap().password.as_deref().map(String::as_str), Some("tiger"));
        // 덮어쓰면 읽기 전용이 풀리는 줄은 미리 보기가 알린다.
        let mut loose = again.clone();
        loose[1].read_only = false;
        let seen = preview_at(&to, &loose).unwrap();
        assert!(seen[1].loosens && !seen[1].drops_password && !seen[0].loosens);
        // 추가 속성이 달라졌으면 저장해 둔 비밀번호를 버린다(그 속성으로 다른 곳에 나갈 수 있다). 미리 보기도 알린다.
        again[1].props = "oracle.net.x=1".into();
        let seen = preview_at(&to, &again).unwrap();
        assert!(seen[1].drops_password && !seen[1].loosens && !seen[0].drops_password);
        assert_eq!(import_at(&to, &again).unwrap(), (0, 2));
        assert!(!list_at(&to).unwrap()[1].has_password);
        // 이름이 다르면 다른 접속 정보다.
        again[1].name = "운영".into();
        assert_eq!(import_at(&to, &again).unwrap(), (1, 1));
        assert_eq!(list_at(&to).unwrap().len(), 3);
        done(&from);
        done(&to);
    }

    #[test]
    fn 이름_없이_같은_계정을_둘_둔_것은_가져와도_합쳐지지_않는다() {
        let rows = |path: &Path| -> Vec<(String, bool, String)> {
            list_at(path).unwrap().into_iter().map(|c| { let password = open_at(path, &c.id).unwrap().password.map(|p| p.to_string()).unwrap_or_default(); (c.id, c.read_only, password) }).collect()
        };
        let replaces = |path: &Path, list: &[PlainDb]| preview_at(path, list).unwrap().iter().map(|p| p.replaces).collect::<Vec<_>>();
        // 비밀번호만 다른 둘, 읽기 전용만 다른 둘.
        for (name, twins) in [("password", [("old", false), ("new", false)]), ("mode", [("pw", true), ("pw", false)])] {
            let (from, to) = (temp(&format!("twins-{name}")), temp(&format!("twins-{name}-to")));
            for (password, read_only) in twins {
                let mut conn = oracle(password);
                (conn.name, conn.read_only) = (String::new(), read_only);
                save_at(&from, &conn).unwrap();
            }
            let (list, _) = export_at(&from).unwrap();
            let reversed: Vec<PlainDb> = list.iter().rev().cloned().collect();
            // 빈 금고: 둘 다 더한다.
            assert_eq!(replaces(&to, &list), [false, false]);
            assert_eq!(import_at(&to, &list).unwrap(), (2, 0));
            let before = rows(&to);
            assert!(twins.iter().all(|(password, read_only)| before.iter().any(|row| row.1 == *read_only && row.2 == *password)));
            // 되가져오면(순서가 바뀌었어도) 저마다 제 줄을 고친다.
            for list in [&list, &reversed] {
                assert_eq!(replaces(&to, list), [true, true]);
                assert_eq!(import_at(&to, list).unwrap(), (0, 2));
                assert_eq!(rows(&to), before);
            }
            // 하나만 있으면 꼭 맞는 줄을 고치고 나머지는 더한다.
            remove_at(&to, &before[0].0).unwrap();
            assert_eq!(import_at(&to, &list).unwrap(), (1, 1));
            assert!(rows(&to).contains(&before[1]));
            done(&from);
            done(&to);
        }
    }

    #[test]
    fn 가져올_것도_저장할_때와_같이_검사하고_하나라도_틀리면_넣지_않는다() {
        let from = temp("bad-export");
        save_at(&from, &oracle("tiger")).unwrap();
        let (good, _) = export_at(&from).unwrap();
        let to = temp("bad-import");
        for change in [
            |c: &mut PlainDb| c.kind = "postgres".into(),
            |c: &mut PlainDb| c.user = String::new(),
            |c: &mut PlainDb| c.url = "jdbc:oracle:thin:scott/tiger@//h:1521/ORCL".into(),
            |c: &mut PlainDb| c.props = "password=x".into(),
            |c: &mut PlainDb| c.password = "a\nb".into(),
            |c: &mut PlainDb| c.time_zone = "x'; drop".into(),
        ] {
            let mut list = vec![good[0].clone(), good[0].clone()];
            change(&mut list[1]);
            assert!(preview_at(&to, &list).unwrap_err().starts_with("DB 2번째 접속 정보: "));
            assert!(validate(&list).is_err());
            assert!(import_at(&to, &list).is_err());
            assert!(!to.exists(), "하나라도 틀리면 아무것도 저장하지 않는다");
        }
        // MySQL 주소에 앱이 꺼 두는 속성을 적은 것도 받지 않는다.
        let mut mysql = good[0].clone();
        mysql.kind = "mysql".into();
        mysql.url = "jdbc:mysql://h:3306/db?allowLoadLocalInfile=true".into();
        assert!(import_at(&to, &[mysql]).is_err());
        // 모르는 칸이 있으면 읽지 않는다.
        assert!(serde_json::from_str::<PlainDb>(r#"{"kind":"mysql","user":"u","host":"h","extra":1}"#).is_err());
        done(&from);
        done(&to);
    }

    #[test]
    fn 다른_줄의_덩어리를_옮겨_붙이면_풀리지_않는다() {
        let path = temp("swap");
        let a = save_at(&path, &oracle("첫째")).unwrap();
        let mut second = oracle("둘째");
        second.host = "b.example.com".into();
        let b = save_at(&path, &second).unwrap();
        let mut vault = load(&path).unwrap().unwrap();
        let sealed_a = vault.connections.iter().find(|c| c.id == a.id).unwrap().password.clone();
        vault.connections.iter_mut().find(|c| c.id == b.id).unwrap().password = sealed_a;
        store(&path, &vault).unwrap();
        assert!(open_at(&path, &b.id).is_err());
        assert!(open_at(&path, &a.id).is_ok());
        done(&path);
    }
}
