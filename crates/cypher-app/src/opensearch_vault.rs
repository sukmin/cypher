//! 저장한 OpenSearch 접속 정보: 서버 주소·계정과 암호화한 비밀번호를 `%APPDATA%\cypher\opensearch\connections.json`에 둔다.
//!
//! - 계정은 선택이다(보안을 켜지 않은 서버도 있다). 비밀번호도 선택이다: 저장하지 않으면 접속할 때마다 묻는다.
//! - 비밀번호는 파일에 그대로 적지 않는다: DB·SSH 비밀번호와 같은 Windows 계정 잠금(DPAPI)으로, 그 접속 정보의 번호에 묶어 암호화한다.
//! - 화면에는 비밀번호를 돌려주지 않는다. 접속할 때 앱이 이 파일에서 직접 꺼내 쓴다(`open_at`).
//! - 주소나 사용자 이름을 고치면 저장해 둔 비밀번호는 버린다: 그 비밀번호는 다른 서버·계정의 것이다.

use base64::Engine;
use crate::s3_vault::{pair_rows, secret_tie};
use cypher_core::opensearch::normalize_base;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use zeroize::{Zeroize, Zeroizing};

/// 파일의 판.
const VERSION: u32 = 1;
pub const MAX_CONNECTIONS: usize = 200;
/// 암호화한 비밀번호의 머리(형식과 판).
const MAGIC: &[u8; 4] = b"CYO1";
/// 사용자 이름·비밀번호의 가장 긴 길이(글자 수).
const MAX_FIELD: usize = 256;
/// 응답을 기다리는 시간(초): 정하지 않았을 때와 가장 긴 것.
pub const DEFAULT_TIMEOUT: u32 = 60;
const MAX_TIMEOUT: u32 = 3600;

/// 파일을 읽고 쓰는 동안 잡는다(읽고 → 고치고 → 쓰는 사이에 다른 저장이 끼지 않게).
static LOCK: Mutex<()> = Mutex::new(());

pub fn vault_path() -> PathBuf {
    crate::user_dir().join("opensearch").join("connections.json")
}

fn is_false(on: &bool) -> bool {
    !*on
}

fn is_zero(number: &u32) -> bool {
    *number == 0
}

/// 파일에 적는 접속 정보 하나.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Stored {
    id: String,
    #[serde(default)]
    name: String,
    /// 서버 주소(`https://search.example.com:9200`).
    url: String,
    /// 비어 있으면 계정 없이 접속한다.
    #[serde(default)]
    user: String,
    /// 암호화한 비밀번호(Base64). 비어 있으면 저장하지 않은 것.
    #[serde(default)]
    password: String,
    /// 서버의 인증서를 확인하지 않는다(자체 서명 인증서).
    #[serde(default)]
    insecure: bool,
    /// 읽기 전용: 바꾸는 요청을 보내지 않는다.
    #[serde(default)]
    read_only: bool,
    /// 응답을 기다리는 시간(초). 0이면 기본값.
    #[serde(default)]
    timeout: u32,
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
    pub url: String,
    pub user: String,
    pub insecure: bool,
    pub read_only: bool,
    /// 응답을 기다리는 시간(초). 0이 아니다(정하지 않았으면 기본값).
    pub timeout: u32,
    pub has_password: bool,
}

impl From<&Stored> for ConnInfo {
    fn from(stored: &Stored) -> ConnInfo {
        ConnInfo {
            id: stored.id.clone(),
            name: stored.name.clone(),
            url: stored.url.clone(),
            user: stored.user.clone(),
            insecure: stored.insecure,
            read_only: stored.read_only,
            timeout: if stored.timeout == 0 { DEFAULT_TIMEOUT } else { stored.timeout },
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
    pub insecure: bool,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub timeout: u32,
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

/// 받은 값을 다듬어 저장할 모양으로 만든다(번호와 비밀번호는 비워 둔다).
fn check(input: &ConnInput) -> Result<Stored, String> {
    let url = normalize_base(&input.url)?;
    let user = input.user.trim().to_string();
    if user.chars().any(char::is_control) || user.chars().count() > MAX_FIELD {
        return Err(format!("사용자 이름이 올바르지 않습니다(줄 바꿈 없이 {MAX_FIELD}자까지)."));
    }
    // 기본 인증은 `이름:비밀번호`를 이어 보낸다: 이름에 `:`가 있으면 다른 계정이 된다.
    if user.contains(':') {
        return Err("사용자 이름에는 콜론(:)을 넣을 수 없습니다.".into());
    }
    if input.password.chars().count() > MAX_FIELD || input.password.contains(['\r', '\n', '\0']) {
        return Err(format!("비밀번호에는 줄 바꿈을 넣을 수 없습니다({MAX_FIELD}자까지)."));
    }
    if user.is_empty() && !input.password.is_empty() {
        return Err("비밀번호를 사용하려면 사용자 이름도 입력해 주세요.".into());
    }
    if input.timeout > MAX_TIMEOUT {
        return Err(format!("응답 제한 시간은 {MAX_TIMEOUT}초까지입니다."));
    }
    Ok(Stored {
        id: String::new(),
        name: input.name.trim().chars().filter(|c| !c.is_control()).take(80).collect(),
        url,
        user,
        password: String::new(),
        insecure: input.insecure,
        read_only: input.read_only,
        timeout: if input.timeout == DEFAULT_TIMEOUT { 0 } else { input.timeout },
    })
}

/// 저장해 둔 비밀번호를 그대로 써도 되는 사이인가: 같은 서버의 같은 계정이다.
fn same_account(a: &Stored, b: &Stored) -> bool {
    a.url == b.url && a.user == b.user
}

// ───────────────────────── 암호화 ─────────────────────────

fn entropy(id: &str) -> Vec<u8> {
    format!("cypher.opensearch.v1:{id}").into_bytes()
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
    let body = blob.strip_prefix(MAGIC.as_slice()).ok_or_else(broken)?;
    let mut plain = crate::s3_vault::dpapi(body, &entropy(id), false).map_err(|_| broken())?;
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
    Ok(format!("o{}", cypher_core::s3::hex(&bytes)))
}

// ───────────────────────── 파일 ─────────────────────────

fn load(path: &Path) -> Result<Option<Vault>, String> {
    match std::fs::read(path) {
        Ok(bytes) => {
            let bytes = bytes.strip_prefix(crate::s3_vault::BOM.as_bytes()).unwrap_or(&bytes);
            let vault: Vault = serde_json::from_slice(bytes).map_err(|e| format!("OpenSearch 접속 정보 파일을 읽을 수 없습니다({}): {}", path.display(), crate::s3_vault::json_problem(&e)))?;
            Ok(Some(vault))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("OpenSearch 접속 정보 파일을 읽을 수 없습니다({}): {e}", path.display())),
    }
}

/// 옆에 새로 쓴 뒤 이름을 바꿔 넣는다(쓰다가 꺼져도 앞의 파일이 남는다).
fn store(path: &Path, vault: &Vault) -> Result<(), String> {
    use std::io::Write;
    let fail = |e: std::io::Error| format!("OpenSearch 접속 정보를 저장하지 못했습니다({}): {e}", path.display());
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
                return Err(format!("OpenSearch 접속 정보는 {MAX_CONNECTIONS}개까지 저장합니다."));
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
// 다른 PC로 옮기려고 접속 정보를 내보내고 가져온다(`conn_io.rs`).

/// 내보내는 접속 정보 하나(비밀번호는 원문. 내보낼 때 암호화 토큰으로 통째로 암호화한다: conn_io.rs).
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlainSearch {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub user: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub password: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub insecure: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub read_only: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub timeout: u32,
}

impl Drop for PlainSearch {
    fn drop(&mut self) {
        self.password.zeroize();
    }
}

/// 화면과 기록에 적는 이름: 붙인 이름, 없으면 주소의 호스트.
fn label_of(stored: &Stored) -> String {
    if !stored.name.is_empty() {
        return stored.name.clone();
    }
    let rest = stored.url.split_once("://").map_or(stored.url.as_str(), |(_, rest)| rest);
    rest.split('/').next().unwrap_or(rest).to_string()
}

/// 저장한 접속 정보를 모두 내보낼 모양으로 꺼낸다(비밀번호는 풀어서). 풀 수 없는 비밀번호는 빼고, 그 접속 정보의 이름을 함께 돌려준다.
pub fn export_at(path: &Path) -> Result<(Vec<PlainSearch>, Vec<String>), String> {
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
        out.push(PlainSearch {
            name: stored.name.clone(),
            url: stored.url.clone(),
            user: stored.user.clone(),
            password,
            insecure: stored.insecure,
            read_only: stored.read_only,
            timeout: stored.timeout,
        });
    }
    Ok((out, missing))
}

/// 가져올 접속 정보 하나를 미리 본 것.
#[derive(Debug, Serialize)]
pub struct SearchPreview {
    pub name: String,
    pub url: String,
    pub user: String,
    pub password: bool,
    pub insecure: bool,
    pub read_only: bool,
    /// 같은 것(이름·주소·사용자 이름)이 이미 있어 그 줄을 고치게 되는지.
    pub replaces: bool,
    /// 고치면 그 줄의 읽기 전용이 풀리는지(지금은 읽기 전용인데 가져올 것은 아니다).
    pub loosens: bool,
    /// 고치면 저장해 둔 비밀번호가 지워지는지(가져올 것에 비밀번호가 없고 인증서 확인을 끈다).
    pub drops_password: bool,
}

/// 가져올 것을 다듬는다(화면에서 저장할 때와 같은 검사. 잘못된 줄이 있으면 몇 번째인지 알린다). 번호와 비밀번호는 비어 있다.
fn checked(list: &[PlainSearch]) -> Result<Vec<Stored>, String> {
    let mut out = Vec::with_capacity(list.len());
    for (index, plain) in list.iter().enumerate() {
        let input = ConnInput {
            id: None,
            name: plain.name.clone(),
            url: plain.url.clone(),
            user: plain.user.clone(),
            password: plain.password.clone(),
            forget_password: false,
            insecure: plain.insecure,
            read_only: plain.read_only,
            timeout: plain.timeout,
        };
        out.push(check(&input).map_err(|why| format!("OpenSearch {}번째 접속 정보: {why}", index + 1))?);
    }
    Ok(out)
}

/// 가져올 때 같은 것으로 보는 사이: 이름과 주소와 계정이 같다.
fn same_entry(a: &Stored, b: &Stored) -> bool {
    a.name == b.name && same_account(a, b)
}

/// 가져온 줄이 저장해 둔 비밀번호를 이어 써도 되는지: 인증서 확인을 끄는 쪽으로 바뀌면 안 된다(남이 준 파일로 비밀번호가 새지 않게).
fn keeps_password(old: &Stored, new: &Stored) -> bool {
    same_account(old, new) && (old.insecure || !new.insecure)
}

/// 가져올 것마다 고칠 줄(`pair_rows`). 미리 보기와 가져오기가 함께 쓴다.
/// 이름을 비운 채 같은 계정을 읽기 전용과 보통으로 나눠 둔 줄이 있을 수 있다: 그때는 읽기 전용 여부까지 같아야 틀림없는 짝이다.
fn pairs(existing: &[Stored], rows: &[Stored], list: &[PlainSearch]) -> Vec<Option<usize>> {
    let held: Vec<Option<Zeroizing<String>>> = existing
        .iter()
        .map(|old| rows.iter().any(|row| same_entry(old, row)).then(|| open(&old.id, &old.password).ok()).flatten())
        .collect();
    pair_rows(existing.len(), rows.len(), |at, new| {
        let (old, row) = (&existing[at], &rows[new]);
        let others = old.insecure == row.insecure && old.timeout == row.timeout;
        same_entry(old, row).then(|| (old.read_only == row.read_only, (others, secret_tie(held[at].as_ref().map(|p| p.as_str()), &list[new].password))))
    })
}

pub fn preview_at(path: &Path, list: &[PlainSearch]) -> Result<Vec<SearchPreview>, String> {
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
            SearchPreview {
                name: label_of(row),
                url: row.url.clone(),
                user: row.user.clone(),
                password: !plain.password.is_empty(),
                insecure: row.insecure,
                read_only: row.read_only,
                replaces: old.is_some(),
                loosens: old.is_some_and(|old| old.read_only && !row.read_only),
                drops_password: old.is_some_and(|old| !old.password.trim().is_empty() && plain.password.is_empty() && !keeps_password(old, row)),
            }
        })
        .collect())
}

/// 미리 확인만 한다.
pub fn validate(list: &[PlainSearch]) -> Result<(), String> {
    checked(list).map(drop)
}

/// 가져온다: 같은 것이 있으면 그 줄을 고치고, 없으면 더한다. (더한 수, 고친 수)를 돌려준다.
pub fn import_at(path: &Path, list: &[PlainSearch]) -> Result<(usize, usize), String> {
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
                } else if keeps_password(old, &row) {
                    old.password.clone()
                } else {
                    String::new()
                };
                vault.connections[at] = row;
                replaced += 1;
            }
            None => {
                if vault.connections.len() >= MAX_CONNECTIONS {
                    return Err(format!("OpenSearch 접속 정보는 {MAX_CONNECTIONS}개까지 저장합니다. 지금 {}개가 있어 더 가져올 수 없습니다.", vault.connections.len()));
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
pub fn os_conns() -> Result<Vec<ConnInfo>, String> {
    list_at(&vault_path())
}

#[tauri::command]
pub fn os_conn_save(input: ConnInput) -> Result<ConnInfo, String> {
    save_at(&vault_path(), &input)
}

#[tauri::command]
pub fn os_conn_remove(id: String) -> Result<(), String> {
    remove_at(&vault_path(), &id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cypher-os-vault-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("connections.json")
    }

    fn done(path: &Path) {
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    pub(crate) fn input(url: &str, user: &str, password: &str) -> ConnInput {
        ConnInput { id: None, name: String::new(), url: url.into(), user: user.into(), password: password.into(), forget_password: false, insecure: false, read_only: false, timeout: 0 }
    }

    #[test]
    fn 비밀번호는_암호화해_두고_주소나_계정이_바뀌면_버린다() {
        let path = temp("save");
        let info = save_at(&path, &input("https://search.example.com:9200/", "admin", "비밀!pw")).unwrap();
        assert_eq!((info.url.as_str(), info.timeout, info.has_password), ("https://search.example.com:9200", DEFAULT_TIMEOUT, true));
        assert!(!std::fs::read_to_string(&path).unwrap().contains("비밀!pw"));
        assert_eq!(open_at(&path, &info.id).unwrap().password.unwrap().as_str(), "비밀!pw");
        // 이름만 고치면 비밀번호는 남는다.
        let mut edit = input("https://search.example.com:9200", "admin", "");
        (edit.id, edit.name, edit.read_only) = (Some(info.id.clone()), "운영".into(), true);
        assert!(save_at(&path, &edit).unwrap().has_password);
        assert_eq!(draft_at(&path, &edit).unwrap().password.unwrap().as_str(), "비밀!pw");
        // 주소를 고치면 다른 서버로 비밀번호가 나가지 않는다.
        edit.url = "https://evil.example.com".into();
        assert!(draft_at(&path, &edit).unwrap().password.is_none());
        assert!(!save_at(&path, &edit).unwrap().has_password);
        remove_at(&path, &info.id).unwrap();
        assert!(list_at(&path).unwrap().is_empty());
        done(&path);
    }

    #[test]
    fn 잘못_적은_것은_저장하지_않는다() {
        let path = temp("bad");
        for (url, user, password) in [("search:9200", "", ""), ("https://a:b@host", "", ""), ("https://h", "a:b", "x"), ("https://h", "", "pw"), ("https://h", "u", "a\nb")] {
            assert!(save_at(&path, &input(url, user, password)).is_err(), "{url} {user}");
        }
        assert!(save_at(&path, &input("http://localhost:9200", "", "")).is_ok());
        done(&path);
    }

    #[test]
    fn 내보내고_가져온다() {
        let (from, to) = (temp("from"), temp("to"));
        save_at(&from, &input("https://a:9200", "admin", "pw")).unwrap();
        save_at(&from, &input("http://b:9200", "", "")).unwrap();
        let (mut plain, missing) = export_at(&from).unwrap();
        assert!(missing.is_empty() && plain.len() == 2);
        assert_eq!(import_at(&to, &plain).unwrap(), (2, 0));
        let id = list_at(&to).unwrap().into_iter().find(|c| c.url == "https://a:9200").unwrap().id;
        assert_eq!(open_at(&to, &id).unwrap().password.unwrap().as_str(), "pw");
        // 비밀번호 없이 인증서 확인을 끄는 줄로 고치면 저장해 둔 비밀번호를 버린다.
        for row in &mut plain {
            row.password = String::new();
            row.insecure = true;
        }
        let seen = preview_at(&to, &plain).unwrap();
        let row = seen.iter().find(|row| row.url == "https://a:9200").unwrap();
        assert!(row.replaces && row.drops_password && row.insecure && row.name == "a:9200");
        assert_eq!(import_at(&to, &plain).unwrap(), (0, 2));
        assert!(open_at(&to, &id).unwrap().password.is_none());
        done(&from);
        done(&to);
    }

    #[test]
    fn 이름_없이_같은_계정을_둘_둔_것은_가져와도_합쳐지지_않는다() {
        let rows = |path: &Path| -> Vec<(String, bool, String)> {
            list_at(path).unwrap().into_iter().map(|c| { let password = open_at(path, &c.id).unwrap().password.map(|p| p.to_string()).unwrap_or_default(); (c.id, c.read_only, password) }).collect()
        };
        let replaces = |path: &Path, list: &[PlainSearch]| preview_at(path, list).unwrap().iter().map(|p| p.replaces).collect::<Vec<_>>();
        // 비밀번호만 다른 둘, 읽기 전용만 다른 둘.
        for (name, twins) in [("password", [("old", false), ("new", false)]), ("mode", [("pw", true), ("pw", false)])] {
            let (from, to) = (temp(&format!("twins-{name}")), temp(&format!("twins-{name}-to")));
            for (password, read_only) in twins {
                let mut conn = input("https://a:9200", "admin", password);
                conn.read_only = read_only;
                save_at(&from, &conn).unwrap();
            }
            let (list, _) = export_at(&from).unwrap();
            let reversed: Vec<PlainSearch> = list.iter().rev().cloned().collect();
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
}
