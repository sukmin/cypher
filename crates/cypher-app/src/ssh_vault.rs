//! 저장한 SSH 서버: 주소·포트·이름과 계정(사용자 이름, 암호화한 비밀번호)을 `%APPDATA%\cypher\ssh\hosts.json`에 둔다.
//!
//! - 사용자 이름과 비밀번호는 선택이다. 비워 두면 지금처럼 접속할 때 세션 화면에서 묻는다.
//! - 비밀번호는 파일에 그대로 적지 않는다: S3 키와 같은 Windows 계정 잠금(DPAPI)으로 암호화해 적는다(`s3_vault::dpapi`).
//!   그 서버의 번호에 묶어 잠그므로 다른 서버의 덩어리를 옮겨 붙여 쓰지 못하고, 파일만 복사해 가서는(다른 PC, 다른 계정) 풀 수 없다.
//! - 화면에는 비밀번호를 돌려주지 않는다. 화면은 저장할 때 한 번 넘겨줄 뿐이고, 고칠 때 비워 두면 그대로 둔다.
//!   접속할 때는 앱이 이 파일에서 직접 꺼내 쓴다(`password_for`: 주소·포트·사용자 이름이 저장한 것과 같을 때만).
//! - 예전 판은 서버 목록을 화면의 저장 공간(localStorage)에 두었다. 이 파일이 아직 없으면 화면이 그 목록을 한 번 옮겨 온다(`migrate_at`).

use base64::Engine;
use crate::s3_vault::{pair_rows, secret_tie};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use zeroize::{Zeroize, Zeroizing};

/// 파일의 판.
const VERSION: u32 = 1;
/// 저장하는 서버 수(예전 목록과 같다).
pub const MAX_HOSTS: usize = 100;
/// 암호화한 비밀번호의 머리(형식과 판).
const MAGIC: &[u8; 4] = b"CYH1";
/// 사용자 이름·비밀번호·이름의 가장 긴 길이(글자 수).
const MAX_FIELD: usize = 256;

/// 파일을 읽고 쓰는 동안 잡는다(읽고 → 고치고 → 쓰는 사이에 다른 저장이 끼지 않게).
static LOCK: Mutex<()> = Mutex::new(());

pub fn vault_path() -> PathBuf {
    crate::user_dir().join("ssh").join("hosts.json")
}

/// 파일에 적는 서버 하나.
#[derive(Clone, Serialize, Deserialize)]
struct Stored {
    id: String,
    #[serde(default)]
    name: String,
    target: String,
    /// 0이면 정하지 않은 것(~/.ssh/config의 Port나 22).
    #[serde(default)]
    port: u16,
    /// 사용자 이름(비어 있으면 접속할 때 묻는다).
    #[serde(default)]
    user: String,
    /// 암호화한 비밀번호(Base64). 비어 있으면 저장하지 않은 것.
    #[serde(default)]
    password: String,
}

#[derive(Default, Serialize, Deserialize)]
struct Vault {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    hosts: Vec<Stored>,
}

/// 화면에 보여 줄 서버(비밀번호는 없다).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HostInfo {
    pub id: String,
    pub name: String,
    pub target: String,
    pub port: u16,
    pub user: String,
    /// 비밀번호를 저장해 두었는지.
    pub has_password: bool,
}

impl From<&Stored> for HostInfo {
    fn from(stored: &Stored) -> HostInfo {
        HostInfo {
            id: stored.id.clone(),
            name: stored.name.clone(),
            target: stored.target.clone(),
            port: stored.port,
            user: stored.user.clone(),
            has_password: !stored.password.trim().is_empty(),
        }
    }
}

/// 저장한 서버 목록과, 파일이 아직 없는지(없으면 화면이 예전 목록을 옮겨 온다).
#[derive(Debug, Serialize)]
pub struct Listed {
    pub hosts: Vec<HostInfo>,
    pub fresh: bool,
}

/// 화면에서 받은 서버. `id`가 있으면 그것을 고친다.
#[derive(Deserialize)]
pub struct HostInput {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: String,
    pub target: String,
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub user: String,
    /// 새로 저장할 비밀번호. 고칠 때 비워 두면 저장해 둔 것을 그대로 둔다.
    #[serde(default)]
    pub password: String,
    /// 저장해 둔 비밀번호를 지운다.
    #[serde(default)]
    pub forget_password: bool,
}

impl Drop for HostInput {
    fn drop(&mut self) {
        self.password.zeroize();
    }
}

/// 예전 판이 화면에 저장해 둔 서버(주소·포트·이름).
#[derive(Deserialize)]
pub struct LegacyHost {
    pub target: String,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub name: String,
}

/// 내보내는 접속 정보의 SSH 서버 하나(비밀번호는 원문. 내보낼 때 암호화 토큰으로 통째로 암호화한다: conn_io.rs).
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlainHost {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub host: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub port: u16,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub user: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub password: String,
}

fn is_zero(port: &u16) -> bool {
    *port == 0
}

impl Drop for PlainHost {
    fn drop(&mut self) {
        self.password.zeroize();
    }
}

// ───────────────────────── 다듬기 ─────────────────────────

/// 주소를 다듬는다: 공백·제어 문자·`@`가 없고 `-`로 시작하지 않는 것만 받는다(`ssh`의 인자로 넘어가도 옵션이 되지 않게).
/// `[IPv6]` 모양의 대괄호는 뗀다.
pub(crate) fn check_target(text: &str) -> Result<String, String> {
    let target = text.trim();
    let target = target.strip_prefix('[').and_then(|t| t.strip_suffix(']')).unwrap_or(target);
    if target.is_empty() {
        return Err("접속할 주소가 비어 있습니다.".into());
    }
    if target.contains('@') {
        return Err(format!("주소에는 사용자 이름을 넣지 않습니다(사용자 이름 칸에 입력하세요): {target}"));
    }
    if target.starts_with('-') || target.chars().any(|c| c.is_whitespace() || c.is_control()) || target.chars().count() > MAX_FIELD {
        return Err(format!("주소가 올바르지 않습니다: {target} (공백 없이 주소만 입력하세요)"));
    }
    Ok(target.to_string())
}

/// 사용자 이름을 다듬는다(앞뒤 빈칸을 뗀다). 제어 문자가 없고 `-`로 시작하지 않는 것만 받는다.
/// `user@domain`·`DOMAIN\user`처럼 `@`·`\`가 든 이름(Windows 서버의 도메인 계정)은 받는다.
pub(crate) fn check_user(text: &str) -> Result<String, String> {
    let user = text.trim();
    if user.starts_with('-') || user.chars().any(char::is_control) || user.chars().count() > MAX_FIELD {
        return Err(format!("사용자 이름이 올바르지 않습니다: {user}"));
    }
    Ok(user.to_string())
}

fn check_name(text: &str) -> String {
    text.trim().chars().filter(|c| !c.is_control()).take(80).collect()
}

fn check_password(text: &str) -> Result<(), String> {
    if text.chars().count() > MAX_FIELD || text.contains(['\r', '\n', '\0']) {
        return Err("비밀번호에는 줄 바꿈을 넣을 수 없습니다(256자까지).".into());
    }
    Ok(())
}

/// 두 서버가 같은 계정인지: 주소(대/소문자 무시)·포트·사용자 이름이 같다.
fn same_account(stored: &Stored, target: &str, port: u16, user: &str) -> bool {
    stored.target.eq_ignore_ascii_case(target) && stored.port == port && stored.user == user
}

// ───────────────────────── 암호화 ─────────────────────────

fn entropy(id: &str) -> Vec<u8> {
    format!("cypher.ssh.v1:{id}").into_bytes()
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
    Ok(format!("h{}", cypher_core::s3::hex(&bytes)))
}

// ───────────────────────── 파일 ─────────────────────────

fn load(path: &Path) -> Result<Option<Vault>, String> {
    match std::fs::read(path) {
        Ok(bytes) => {
            let bytes = bytes.strip_prefix(crate::s3_vault::BOM.as_bytes()).unwrap_or(&bytes);
            let vault: Vault = serde_json::from_slice(bytes).map_err(|e| format!("SSH 서버 파일을 읽을 수 없습니다({}): {}", path.display(), crate::s3_vault::json_problem(&e)))?;
            Ok(Some(vault))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("SSH 서버 파일을 읽을 수 없습니다({}): {e}", path.display())),
    }
}

/// 옆에 새로 쓴 뒤 이름을 바꿔 넣는다(쓰다가 꺼져도 앞의 파일이 남는다).
fn store(path: &Path, vault: &Vault) -> Result<(), String> {
    use std::io::Write;
    let fail = |e: std::io::Error| format!("SSH 서버를 저장하지 못했습니다({}): {e}", path.display());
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

pub fn list_at(path: &Path) -> Result<Listed, String> {
    let _guard = guard();
    Ok(match load(path)? {
        Some(vault) => Listed { hosts: vault.hosts.iter().map(HostInfo::from).collect(), fresh: false },
        None => Listed { hosts: Vec::new(), fresh: true },
    })
}

/// 서버를 더하거나 고친다. 같은 계정(주소·포트·사용자 이름)이 다른 줄에 이미 있으면 그 줄을 고친다(같은 것이 두 줄 생기지 않게).
pub fn save_at(path: &Path, input: &HostInput) -> Result<HostInfo, String> {
    let target = check_target(&input.target)?;
    let user = check_user(&input.user)?;
    let name = check_name(&input.name);
    check_password(&input.password)?;
    if !input.password.is_empty() && user.is_empty() {
        return Err("비밀번호를 저장하려면 사용자 이름도 입력하세요.".into());
    }
    let _guard = guard();
    let mut vault = load(path)?.unwrap_or_default();
    let at = match input.id.as_deref().filter(|id| !id.is_empty()) {
        Some(id) => Some(vault.hosts.iter().position(|h| h.id == id).ok_or("편집하려는 서버가 없습니다(삭제되었습니다).")?),
        None => vault.hosts.iter().position(|h| same_account(h, &target, input.port, &user)),
    };
    let id = match at {
        Some(at) => vault.hosts[at].id.clone(),
        None => new_id()?,
    };
    let old = at.map(|at| vault.hosts[at].clone());
    // 사용자 이름이나 주소가 바뀌면 저장해 둔 비밀번호는 그 계정의 것이 아니므로 버린다(새로 적은 것만 남긴다).
    let same = old.as_ref().is_some_and(|old| same_account(old, &target, input.port, &user));
    let password = if !input.password.is_empty() {
        seal(&id, &input.password)?
    } else if input.forget_password || !same || user.is_empty() {
        String::new()
    } else {
        old.map(|old| old.password).unwrap_or_default()
    };
    let stored = Stored { id, name, target, port: input.port, user, password };
    let info = HostInfo::from(&stored);
    match at {
        Some(at) => {
            // 고친 결과가 다른 줄과 같은 계정이 됐으면 다른 줄을 지운다. 비밀번호가 그 줄에만 있으면 이 줄로 옮겨 온다
            // (번호에 묶어 잠갔으므로 풀어서 이 줄의 번호로 다시 잠근다).
            let mut stored = stored;
            if stored.password.is_empty() && !input.forget_password {
                let twin = vault.hosts.iter().find(|h| h.id != stored.id && same_account(h, &stored.target, stored.port, &stored.user) && !h.password.trim().is_empty());
                if let Some(password) = twin.and_then(|twin| open(&twin.id, &twin.password).ok()) {
                    stored.password = seal(&stored.id, &password)?;
                }
            }
            let info = HostInfo::from(&stored);
            vault.hosts[at] = stored;
            let keep = vault.hosts[at].id.clone();
            let (t, p, u) = (info.target.clone(), info.port, info.user.clone());
            vault.hosts.retain(|h| h.id == keep || !same_account(h, &t, p, &u));
            vault.version = VERSION;
            store(path, &vault)?;
            return Ok(info);
        }
        None => {
            if vault.hosts.len() >= MAX_HOSTS {
                return Err(format!("SSH 서버는 {MAX_HOSTS}개까지 저장합니다."));
            }
            vault.hosts.insert(0, stored);
        }
    }
    vault.version = VERSION;
    store(path, &vault)?;
    Ok(info)
}

pub fn remove_at(path: &Path, id: &str) -> Result<(), String> {
    let _guard = guard();
    let Some(mut vault) = load(path)? else { return Ok(()) };
    let before = vault.hosts.len();
    vault.hosts.retain(|h| h.id != id);
    if vault.hosts.len() == before {
        return Ok(());
    }
    store(path, &vault)
}

/// 예전 판이 화면에 저장해 둔 목록을 옮겨 온다. 파일이 이미 있으면 아무것도 하지 않는다(한 번만 옮긴다).
/// 쓸 수 없는 줄은 건너뛴다.
pub fn migrate_at(path: &Path, legacy: &[LegacyHost]) -> Result<Listed, String> {
    let _guard = guard();
    if let Some(vault) = load(path)? {
        return Ok(Listed { hosts: vault.hosts.iter().map(HostInfo::from).collect(), fresh: false });
    }
    let mut vault = Vault { version: VERSION, hosts: Vec::new() };
    for host in legacy.iter().take(MAX_HOSTS) {
        let Ok(target) = check_target(&host.target) else { continue };
        let port = host.port.unwrap_or(0);
        let name = check_name(&host.name);
        if vault.hosts.iter().any(|h| same_account(h, &target, port, "") && h.name == name) {
            continue;
        }
        vault.hosts.push(Stored { id: new_id()?, name, target, port, user: String::new(), password: String::new() });
    }
    store(path, &vault)?;
    Ok(Listed { hosts: vault.hosts.iter().map(HostInfo::from).collect(), fresh: false })
}

/// 그 계정으로 저장해 둔 비밀번호(주소·포트·사용자 이름이 같은 줄의 것). 없거나 풀 수 없으면 None.
pub fn password_for(path: &Path, target: &str, port: u16, user: &str) -> Option<Zeroizing<String>> {
    if user.is_empty() {
        return None;
    }
    let stored = {
        let _guard = guard();
        load(path).ok()??.hosts.into_iter().find(|h| same_account(h, target, port, user) && !h.password.trim().is_empty())?
    };
    match open(&stored.id, &stored.password) {
        Ok(password) => Some(password),
        Err(why) => {
            crate::log(&format!("SSH 비밀번호를 풀지 못했습니다({}@{}): {why}", stored.user, stored.target));
            None
        }
    }
}

// ───────────────────────── 내보내기·가져오기 ─────────────────────────

/// 저장한 서버를 모두 내보낼 모양으로 꺼낸다(비밀번호는 풀어서). 풀 수 없는 비밀번호는 빼고, 그 서버의 이름을 함께 돌려준다.
pub fn export_at(path: &Path) -> Result<(Vec<PlainHost>, Vec<String>), String> {
    let hosts = {
        let _guard = guard();
        load(path)?.unwrap_or_default().hosts
    };
    let mut out = Vec::with_capacity(hosts.len());
    let mut missing = Vec::new();
    for stored in hosts {
        let password = if stored.password.trim().is_empty() {
            String::new()
        } else {
            match open(&stored.id, &stored.password) {
                Ok(password) => password.to_string(),
                Err(_) => {
                    missing.push(label_of(&stored.name, &stored.target, &stored.user));
                    String::new()
                }
            }
        };
        out.push(PlainHost { name: stored.name.clone(), host: stored.target.clone(), port: stored.port, user: stored.user.clone(), password });
    }
    Ok((out, missing))
}

fn label_of(name: &str, target: &str, user: &str) -> String {
    let account = if user.is_empty() { target.to_string() } else { format!("{user}@{target}") };
    if name.is_empty() || name == target { account } else { format!("{name}({account})") }
}

/// 가져올 서버 하나를 미리 본 것.
#[derive(Debug, Serialize)]
pub struct HostPreview {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: bool,
    /// 같은 계정(주소·포트·사용자 이름)이 이미 있어 그 줄을 고치게 되는지.
    pub replaces: bool,
}

/// 가져올 것을 다듬는다(잘못된 줄이 있으면 몇 번째인지 알린다).
fn checked(list: &[PlainHost]) -> Result<Vec<(String, String, u16, String)>, String> {
    let mut out = Vec::with_capacity(list.len());
    for (index, host) in list.iter().enumerate() {
        let at = |why: String| format!("SSH {}번째 서버: {why}", index + 1);
        let target = check_target(&host.host).map_err(at)?;
        let user = check_user(&host.user).map_err(at)?;
        check_password(&host.password).map_err(at)?;
        if !host.password.is_empty() && user.is_empty() {
            return Err(at("비밀번호가 있는데 사용자 이름(user)이 없습니다.".into()));
        }
        out.push((check_name(&host.name), target, host.port, user));
    }
    Ok(out)
}

/// 가져올 것마다 고칠 줄(`pair_rows`). 미리 보기와 가져오기가 함께 쓴다.
/// 예전 목록에서 옮겨 온 것에는 사용자 이름이 없어 같은 주소에 이름만 다른 줄이 있을 수 있다: 그때는 이름까지 같아야 틀림없는 짝이다.
fn pairs(existing: &[Stored], rows: &[(String, String, u16, String)], list: &[PlainHost]) -> Vec<Option<usize>> {
    let same = |stored: &Stored, (_, target, port, user): &(String, String, u16, String)| same_account(stored, target, *port, user);
    let held: Vec<Option<Zeroizing<String>>> = existing
        .iter()
        .map(|stored| rows.iter().any(|row| same(stored, row)).then(|| open(&stored.id, &stored.password).ok()).flatten())
        .collect();
    pair_rows(existing.len(), rows.len(), |old, new| {
        same(&existing[old], &rows[new]).then(|| (existing[old].name == rows[new].0, secret_tie(held[old].as_ref().map(|p| p.as_str()), &list[new].password)))
    })
}

pub fn preview_at(path: &Path, list: &[PlainHost]) -> Result<Vec<HostPreview>, String> {
    let rows = checked(list)?;
    let existing = {
        let _guard = guard();
        load(path)?.unwrap_or_default().hosts
    };
    let pairs = pairs(&existing, &rows, list);
    Ok(rows
        .into_iter()
        .zip(list)
        .zip(pairs)
        .map(|(((name, target, port, user), plain), at)| HostPreview {
            replaces: at.is_some(),
            name,
            host: target,
            port,
            user,
            password: !plain.password.is_empty(),
        })
        .collect())
}

/// 미리 확인만 한다(가져오기 전에 줄을 모두 확인해, 일부만 들어가는 일이 없게).
pub fn validate(list: &[PlainHost]) -> Result<(), String> {
    checked(list).map(drop)
}

/// 가져온다: 같은 계정이 있으면 그 줄을 고치고(이름, 비밀번호 — 파일에 비밀번호가 없으면 저장해 둔 것을 둔다), 없으면 더한다.
/// (더한 수, 고친 수)를 돌려준다.
pub fn import_at(path: &Path, list: &[PlainHost]) -> Result<(usize, usize), String> {
    let rows = checked(list)?;
    let _guard = guard();
    let mut vault = load(path)?.unwrap_or_default();
    let (mut added, mut replaced) = (0, 0);
    let pairs = pairs(&vault.hosts, &rows, list);
    for (((name, target, port, user), plain), at) in rows.into_iter().zip(list).zip(pairs) {
        match at {
            Some(at) => {
                let host = &mut vault.hosts[at];
                if !name.is_empty() {
                    host.name = name;
                }
                if !plain.password.is_empty() {
                    host.password = seal(&host.id, &plain.password)?;
                }
                replaced += 1;
            }
            None => {
                if vault.hosts.len() >= MAX_HOSTS {
                    return Err(format!("SSH 서버는 {MAX_HOSTS}개까지 저장합니다. 지금 {}개가 있어 더 가져올 수 없습니다.", vault.hosts.len()));
                }
                let id = new_id()?;
                let password = if plain.password.is_empty() { String::new() } else { seal(&id, &plain.password)? };
                vault.hosts.push(Stored { id, name, target, port, user, password });
                added += 1;
            }
        }
    }
    vault.version = VERSION;
    store(path, &vault)?;
    Ok((added, replaced))
}

// ───────────────────────── 화면이 부르는 명령 ─────────────────────────

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work).await.map_err(|e| e.to_string())?
}

/// 저장한 SSH 서버(비밀번호는 없다).
#[tauri::command]
pub async fn ssh_saved() -> Result<Listed, String> {
    blocking(|| list_at(&vault_path())).await
}

/// SSH 서버를 저장하거나 고친다. 비밀번호는 여기서 암호화해 적는다.
#[tauri::command]
pub async fn ssh_saved_save(host: HostInput) -> Result<HostInfo, String> {
    blocking(move || save_at(&vault_path(), &host)).await
}

#[tauri::command]
pub async fn ssh_saved_remove(id: String) -> Result<(), String> {
    blocking(move || remove_at(&vault_path(), &id)).await
}

/// 예전 판이 화면에 저장해 둔 목록을 옮겨 온다(파일이 아직 없을 때 한 번).
#[tauri::command]
pub async fn ssh_saved_migrate(hosts: Vec<LegacyHost>) -> Result<Listed, String> {
    blocking(move || migrate_at(&vault_path(), &hosts)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_file(name: &str) -> PathBuf {
        let dir = std::env::current_exe().unwrap().parent().unwrap().join("test-files").join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("hosts.json")
    }

    fn input(target: &str, user: &str, password: &str) -> HostInput {
        HostInput { id: None, name: " 운영 서버 ".into(), target: target.into(), port: 2222, user: user.into(), password: password.into(), forget_password: false }
    }

    #[test]
    fn 비밀번호는_파일에_그대로_적히지_않고_같은_계정으로만_꺼낸다() {
        let path = test_file("ssh-vault-plain");
        assert!(list_at(&path).unwrap().fresh, "파일이 없으면 처음이다");
        let saved = save_at(&path, &input(" 10.0.0.5 ", "deploy", "p@ss 워드!")).unwrap();
        assert_eq!((saved.name.as_str(), saved.target.as_str(), saved.port, saved.user.as_str(), saved.has_password), ("운영 서버", "10.0.0.5", 2222, "deploy", true));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("p@ss") && !text.contains("워드"), "비밀번호가 파일에 그대로 적혔다");
        assert_eq!(password_for(&path, "10.0.0.5", 2222, "deploy").as_deref().map(String::as_str), Some("p@ss 워드!"));
        // 포트나 사용자 이름이 다르면 꺼내지 않는다.
        assert!(password_for(&path, "10.0.0.5", 22, "deploy").is_none());
        assert!(password_for(&path, "10.0.0.5", 2222, "root").is_none());
        assert!(password_for(&path, "10.0.0.5", 2222, "").is_none());
        let listed = list_at(&path).unwrap();
        assert!(!listed.fresh);
        assert_eq!(listed.hosts, vec![saved]);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn 고칠_때_비밀번호를_비우면_그대로_두고_계정이_바뀌면_버린다() {
        let path = test_file("ssh-vault-edit");
        let saved = save_at(&path, &input("db.example.com", "admin", "secret-1")).unwrap();
        let mut edit = input("db.example.com", "admin", "");
        edit.id = Some(saved.id.clone());
        edit.name = "DB".into();
        let edited = save_at(&path, &edit).unwrap();
        assert_eq!((edited.id.as_str(), edited.name.as_str(), edited.has_password), (saved.id.as_str(), "DB", true));
        assert_eq!(password_for(&path, "db.example.com", 2222, "admin").as_deref().map(String::as_str), Some("secret-1"));
        // 사용자 이름을 바꾸면 그 비밀번호는 버린다.
        let mut other = input("db.example.com", "backup", "");
        other.id = Some(saved.id.clone());
        assert!(!save_at(&path, &other).unwrap().has_password);
        assert!(password_for(&path, "db.example.com", 2222, "admin").is_none());
        // 비밀번호 지우기.
        let mut again = input("db.example.com", "backup", "secret-2");
        again.id = Some(saved.id.clone());
        assert!(save_at(&path, &again).unwrap().has_password);
        let mut forget = input("db.example.com", "backup", "");
        forget.id = Some(saved.id.clone());
        forget.forget_password = true;
        assert!(!save_at(&path, &forget).unwrap().has_password);
        // 사용자 이름 없이 비밀번호만은 받지 않는다. 주소에 사용자 이름이나 옵션을 넣을 수 없다.
        assert!(save_at(&path, &input("db.example.com", "", "x")).is_err());
        assert!(save_at(&path, &input("root@db", "", "")).is_err());
        assert!(save_at(&path, &input("-oProxyCommand=calc", "", "")).is_err());
        assert!(save_at(&path, &input("db", "-l", "")).is_err());
        assert_eq!(list_at(&path).unwrap().hosts.len(), 1);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn 고쳐서_다른_줄과_같은_계정이_되면_한_줄로_합치고_비밀번호는_남긴다() {
        let path = test_file("ssh-vault-merge");
        let with_password = save_at(&path, &input("web", "deploy", "secret-a")).unwrap();
        let mut other = input("web", "root", "");
        other.name = "다른 줄".into();
        let other = save_at(&path, &other).unwrap();
        // 비밀번호 없는 줄을 고쳐 비밀번호 있는 줄과 같은 계정(web·2222·deploy)으로 만든다.
        let mut edit = input("web", "deploy", "");
        edit.id = Some(other.id.clone());
        edit.name = "합친 줄".into();
        let merged = save_at(&path, &edit).unwrap();
        assert_eq!((merged.id.as_str(), merged.name.as_str(), merged.has_password), (other.id.as_str(), "합친 줄", true));
        let listed = list_at(&path).unwrap().hosts;
        assert_eq!(listed.len(), 1, "같은 계정은 한 줄만 남는다");
        assert!(!listed.iter().any(|h| h.id == with_password.id));
        assert_eq!(password_for(&path, "web", 2222, "deploy").as_deref().map(String::as_str), Some("secret-a"));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn 다른_서버의_덩어리를_옮겨_붙이면_풀리지_않는다() {
        let path = test_file("ssh-vault-swap");
        save_at(&path, &input("a.example.com", "u", "a-secret")).unwrap();
        save_at(&path, &input("b.example.com", "u", "b-secret")).unwrap();
        let mut vault = load(&path).unwrap().unwrap();
        let from_a = vault.hosts.iter().find(|h| h.target == "a.example.com").unwrap().password.clone();
        vault.hosts.iter_mut().find(|h| h.target == "b.example.com").unwrap().password = from_a;
        store(&path, &vault).unwrap();
        assert!(password_for(&path, "a.example.com", 2222, "u").is_some());
        assert!(password_for(&path, "b.example.com", 2222, "u").is_none());
        let (exported, missing) = export_at(&path).unwrap();
        assert_eq!(exported.len(), 2);
        assert_eq!(missing.len(), 1, "풀 수 없는 비밀번호는 빼고 알린다");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn 예전_목록은_한_번만_옮겨_온다() {
        let path = test_file("ssh-vault-migrate");
        let legacy = vec![
            LegacyHost { target: "web1".into(), port: Some(22), name: "웹 1".into() },
            LegacyHost { target: "bad host".into(), port: None, name: String::new() },
            LegacyHost { target: "web2".into(), port: None, name: String::new() },
        ];
        let listed = migrate_at(&path, &legacy).unwrap();
        assert_eq!(listed.hosts.iter().map(|h| (h.target.as_str(), h.port, h.name.as_str())).collect::<Vec<_>>(), vec![("web1", 22, "웹 1"), ("web2", 0, "")]);
        // 두 번째는 옮기지 않는다.
        let again = migrate_at(&path, &[LegacyHost { target: "web3".into(), port: None, name: String::new() }]).unwrap();
        assert_eq!(again.hosts.len(), 2);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn 가져오면_같은_계정은_고치고_없는_것은_더한다() {
        let path = test_file("ssh-vault-import");
        save_at(&path, &input("web", "deploy", "old")).unwrap();
        let list = vec![
            PlainHost { name: "웹".into(), host: "web".into(), port: 2222, user: "deploy".into(), password: "new".into() },
            PlainHost { name: String::new(), host: "db".into(), port: 0, user: "root".into(), password: String::new() },
        ];
        let preview = preview_at(&path, &list).unwrap();
        assert_eq!(preview.iter().map(|p| (p.host.as_str(), p.replaces, p.password)).collect::<Vec<_>>(), vec![("web", true, true), ("db", false, false)]);
        assert_eq!(import_at(&path, &list).unwrap(), (1, 1));
        assert_eq!(password_for(&path, "web", 2222, "deploy").as_deref().map(String::as_str), Some("new"));
        let (exported, missing) = export_at(&path).unwrap();
        assert!(missing.is_empty());
        assert_eq!(exported.iter().map(|h| (h.host.as_str(), h.user.as_str(), h.password.as_str())).collect::<Vec<_>>(), vec![("web", "deploy", "new"), ("db", "root", "")]);
        // 잘못된 줄이 있으면 아무것도 가져오지 않는다.
        let bad = vec![PlainHost { name: String::new(), host: "a b".into(), port: 0, user: String::new(), password: String::new() }];
        assert!(import_at(&path, &bad).unwrap_err().contains("1번째"));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn 주소가_같고_이름만_다른_줄은_가져와도_합쳐지지_않는다() {
        let from = test_file("ssh-vault-twins");
        let legacy: Vec<LegacyHost> = ["웹 1", "웹 2"].iter().map(|name| LegacyHost { target: "web".into(), port: Some(22), name: (*name).into() }).collect();
        migrate_at(&from, &legacy).unwrap();
        let (list, _) = export_at(&from).unwrap();
        let reversed: Vec<PlainHost> = list.iter().rev().cloned().collect();
        let rows = |path: &Path| list_at(path).unwrap().hosts.into_iter().map(|h| (h.id, h.name)).collect::<Vec<_>>();
        let replaces = |path: &Path, list: &[PlainHost]| preview_at(path, list).unwrap().iter().map(|p| p.replaces).collect::<Vec<_>>();
        // 빈 금고: 둘 다 더한다.
        let to = test_file("ssh-vault-twins-to");
        assert_eq!(replaces(&to, &list), [false, false]);
        assert_eq!(import_at(&to, &list).unwrap(), (2, 0));
        let before = rows(&to);
        assert_eq!(before.iter().map(|(_, name)| name.as_str()).collect::<Vec<_>>(), ["웹 1", "웹 2"]);
        // 되가져오면(순서가 바뀌었어도) 저마다 제 줄을 고친다.
        for list in [&list, &reversed] {
            assert_eq!(replaces(&to, list), [true, true]);
            assert_eq!(import_at(&to, list).unwrap(), (0, 2));
            assert_eq!(rows(&to), before);
        }
        // 양쪽에 하나뿐이면 이름이 달라도 그 줄을 고친다.
        remove_at(&to, &before[0].0).unwrap();
        assert_eq!(import_at(&to, &list[..1]).unwrap(), (0, 1));
        assert_eq!(rows(&to), [(before[1].0.clone(), "웹 1".to_string())]);
        for path in [&from, &to] {
            std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
        }
    }
}
