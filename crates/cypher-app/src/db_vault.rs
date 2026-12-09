//! 저장한 DB 접속 정보: 종류(Oracle·MySQL)·주소·계정과 암호화한 비밀번호를 `%APPDATA%\cypher\db\connections.json`에 둔다.
//!
//! - 비밀번호는 선택이다. 저장하지 않으면 접속할 때마다 묻는다.
//! - 비밀번호는 파일에 그대로 적지 않는다: S3 키·SSH 비밀번호와 같은 Windows 계정 잠금(DPAPI)으로 암호화해 적는다.
//!   그 접속 정보의 번호에 묶어 잠그므로 다른 줄의 덩어리를 옮겨 붙여 쓰지 못하고, 파일만 복사해 가서는 풀 수 없다.
//! - 화면에는 비밀번호를 돌려주지 않는다. 접속할 때 앱이 이 파일에서 직접 꺼내 쓴다(`open_at`).
//! - 주소나 사용자 이름을 고치면 저장해 둔 비밀번호는 버린다: 그 비밀번호는 다른 서버·계정의 것이다.

use base64::Engine;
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
    /// "oracle" 또는 "mysql".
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
    /// MySQL: 접속하자마자 고를 데이터베이스(선택).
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
        return Err(format!("{what}이(가) 올바르지 않습니다(줄바꿈 없이 {max}자까지)."));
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
            return Err(format!("추가 속성은 '이름=값' 모양으로 한 줄에 하나씩 적습니다: {line}"));
        };
        let (key, value) = (key.trim(), value.trim());
        if key.is_empty() || key.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(format!("추가 속성의 이름이 올바르지 않습니다: {line}"));
        }
        // 계정은 제 칸에 적는다: 속성으로 바꿔 넣으면 저장한 비밀번호가 다른 계정으로 나갈 수 있다.
        // password1~3은 드라이버의 여러 단계 인증용 비밀번호다(password1은 password와 같다).
        let lower = key.to_ascii_lowercase();
        if lower == "user" || matches!(lower.as_str(), "password" | "password1" | "password2" | "password3") {
            return Err("사용자 이름과 비밀번호는 추가 속성이 아니라 제 칸에 적습니다.".into());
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

fn check(input: &ConnInput) -> Result<Stored, String> {
    let kind = input.kind.trim().to_ascii_lowercase();
    if kind != ORACLE && kind != MYSQL {
        return Err("DB 종류는 Oracle이나 MySQL이어야 합니다.".into());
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
            return Err("서비스 이름·데이터베이스에는 공백이나 / ? # @ 를 넣을 수 없습니다.".into());
        }
    } else {
        let scheme = if kind == ORACLE { "jdbc:oracle:" } else { "jdbc:mysql:" };
        // `%70assword`처럼 돌려 적은 것도 같은 글자로 본다.
        let lower = percent_decoded(&url).to_ascii_lowercase();
        if !lower.starts_with(scheme) {
            return Err(format!("접속 주소는 {scheme} 으로 시작해야 합니다."));
        }
        // 주소에 적은 비밀번호는 암호화되지 않은 채 저장되고 화면에도 보인다: 비밀번호 칸으로만 받는다.
        //   jdbc:mysql://user:pw@host/db · …?password=pw · jdbc:oracle:thin:user/pw@host
        let before_at = lower.split_once('@').map_or("", |(head, _)| head);
        let inline = if kind == ORACLE { before_at.rsplit(':').next().is_some_and(|account| account.contains('/')) } else { before_at.split_once("//").is_some_and(|(_, account)| account.contains(':') && !account.contains(['/', '?'])) };
        let tight = lower.replace(' ', "");
        if inline || ["password=", "password1=", "password2=", "password3="].iter().any(|key| tight.contains(key)) {
            return Err("접속 주소에는 비밀번호를 적을 수 없습니다(암호화되지 않고 저장됩니다). 비밀번호 칸에 적어 주세요.".into());
        }
        // 앱이 꺼 두는 속성은 주소로도 켜지 못한다(주소 안의 호스트별 속성은 앱이 넘기는 값보다 앞선다).
        if kind != ORACLE {
            if let Some(name) = ["allowloadlocalinfile", "allowurlinlocalinfile", "autodeserialize", "allowmultiqueries", "useserverprepstmts", "usecursorfetch"].iter().find(|name| tight.contains(**name)) {
                return Err(format!("접속 주소에는 이 속성을 적을 수 없습니다: {name}"));
            }
        }
    }
    if user.is_empty() {
        return Err("사용자 이름이 비어 있습니다.".into());
    }
    if input.password.chars().count() > MAX_FIELD || input.password.contains(['\r', '\n', '\0']) {
        return Err("비밀번호에는 줄바꿈을 넣을 수 없습니다(256자까지).".into());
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
        Some(id) => Some(vault.connections.iter().position(|c| c.id == id).ok_or("고치려는 접속 정보가 없습니다(지워졌습니다).")?),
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
        load(path)?.and_then(|vault| vault.connections.into_iter().find(|c| c.id == id)).ok_or("저장한 접속 정보가 없습니다(지워졌습니다).")?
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
