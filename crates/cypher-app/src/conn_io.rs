//! 접속 정보 내보내기·가져오기: S3 접속 정보와 SSH 서버를 다른 PC로 옮긴다.
//!
//! 내보내기는 두 가지를 만든다(사용자가 정한 방식: 옮기는 동안 키와 비밀번호를 지킨다).
//! - **암호화된 접속 정보 파일**: 접속 정보(키와 비밀번호를 푼 것)를 AES-256-GCM으로 암호화한 JSON 파일.
//! - **암호화 토큰**: 그 파일을 여는 열쇠(무작위 160비트, `XXXX-XXXX-…` 32글자). 어디에도 저장하지 않고 내보내기 창에서 한 번만 보인다.
//! 가져오기는 둘을 함께 받아야 한다: 파일만으로도, 토큰만으로도 키와 비밀번호를 알 수 없다. 그래서 파일과 토큰을 서로 다른 길로
//! 전달하면(파일은 메일, 토큰은 메신저 등) 옮기는 동안 한쪽이 새도 접속 정보는 지켜진다.
//!
//! - 이 PC의 Windows 계정 잠금(DPAPI)은 다른 PC에서 풀리지 않으므로 내보낼 때 풀어서 토큰으로 다시 잠근다. 잠금 비밀번호로 잠근
//!   S3 접속 정보는 화면이 그 비밀번호를 받아 넘겨야 키를 풀어 넣는다(받지 못한 것은 키 없이 내보내고 알린다).
//! - 가져오면 키와 비밀번호를 이 PC의 Windows 계정으로 다시 암호화해 저장한다. 같은 것(S3는 이름과 주소, SSH는 주소·포트·사용자 이름)이
//!   있으면 그것을 고치고, 없으면 더한다. 파일 전체를 먼저 확인해 잘못된 줄이 하나라도 있으면 아무것도 가져오지 않는다.
//! - 이 PC의 파일만 읽고 쓴다(저장소나 서버에는 아무것도 보내지 않는다).

use crate::s3_vault::{self, ConnPreview, PlainConn};
use crate::ssh_vault::{self, HostPreview, PlainHost};
use base64::Engine;
use serde::{Deserialize, Serialize};
use sha2::Digest;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use zeroize::{Zeroize, Zeroizing};

/// 암호화된 파일의 종류와 판.
const FORMAT: &str = "cypher-connections-sealed";
const VERSION: u32 = 1;
/// 암호화한 안쪽 글(접속 정보)의 종류.
const INNER: &str = "cypher-connections";
/// 가져올 파일의 가장 큰 크기.
const MAX_FILE: u64 = 16 << 20;
/// 토큰의 바이트 수(160비트)와 글자(Crockford Base32: 헷갈리는 I·L·O·U를 뺀 32글자).
const TOKEN_BYTES: usize = 20;
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;
/// 키를 끌어낼 때 쓰는 이름(HKDF의 info)과 암호화에 묶는 덧붙임 값(AAD).
const KEY_INFO: &[u8] = b"cypher-connections-sealed v1 key";
const AAD: &[u8] = b"cypher-connections-sealed:1";

/// 접속 정보(암호화하기 전의 안쪽 글). 키와 비밀번호가 원문으로 들어 있어 디스크에 그대로 쓰지 않는다.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ConnFile {
    #[serde(default)]
    format: String,
    #[serde(default)]
    version: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    exported_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    s3: Option<Vec<PlainConn>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ssh: Option<Vec<PlainHost>>,
}

/// 디스크에 쓰는 암호화된 파일(안쪽 글은 `data`에 암호화되어 있다).
#[derive(Serialize, Deserialize)]
struct SealedFile {
    format: String,
    version: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    exported_at: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    note: String,
    cipher: String,
    salt: String,
    nonce: String,
    data: String,
}

/// 금고 파일들의 자리(시험에서는 시험 폴더를 준다).
struct Vaults {
    s3: PathBuf,
    ssh: PathBuf,
}

impl Vaults {
    fn system() -> Vaults {
        Vaults { s3: s3_vault::vault_path(), ssh: ssh_vault::vault_path() }
    }
}

// ───────────────────────── 토큰과 암호화 ─────────────────────────

/// 토큰을 사람이 옮겨 적기 좋은 글로: 4글자씩 `-`로 잇는다(`7K2M-…`).
fn token_text(bytes: &[u8]) -> String {
    let mut chars = String::new();
    let (mut buffer, mut bits) = (0u32, 0u32);
    for &byte in bytes {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            chars.push(ALPHABET[((buffer >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        chars.push(ALPHABET[((buffer << (5 - bits)) & 31) as usize] as char);
    }
    let groups: Vec<String> = chars.as_bytes().chunks(4).map(|group| String::from_utf8_lossy(group).into_owned()).collect();
    chars.zeroize();
    groups.join("-")
}

/// 적은 토큰을 바이트로 읽는다. 빈칸·`-`는 무시하고, 소문자와 헷갈리기 쉬운 글자(O→0, I·L→1)도 받는다.
fn token_bytes(text: &str) -> Result<Zeroizing<Vec<u8>>, String> {
    let wrong = || "암호화 토큰 형식이 맞지 않습니다(32글자, 예: 7K2M-…).".to_string();
    let mut out = Zeroizing::new(Vec::with_capacity(TOKEN_BYTES));
    let (mut buffer, mut bits, mut count) = (0u32, 0u32, 0usize);
    for c in text.chars().filter(|c| !c.is_whitespace() && *c != '-') {
        let c = match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        };
        let value = ALPHABET.iter().position(|&a| a as char == c).ok_or_else(wrong)? as u32;
        buffer = (buffer << 5) | value;
        bits += 5;
        count += 1;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    if count != TOKEN_BYTES * 8 / 5 || out.len() != TOKEN_BYTES {
        return Err(wrong());
    }
    Ok(out)
}

fn aead_key(token: &[u8], salt: &[u8]) -> ring::aead::LessSafeKey {
    let prk = ring::hkdf::Salt::new(ring::hkdf::HKDF_SHA256, salt).extract(token);
    let okm = prk.expand(&[KEY_INFO], &ring::aead::AES_256_GCM).expect("길이가 맞다");
    ring::aead::LessSafeKey::new(ring::aead::UnboundKey::from(okm))
}

/// 안쪽 글을 새 토큰으로 암호화한다. (암호화된 파일, 토큰 글)을 돌려준다.
fn seal(file: &ConnFile) -> Result<(SealedFile, Zeroizing<String>), String> {
    let mut token = Zeroizing::new([0u8; TOKEN_BYTES]);
    s3_vault::random(&mut token[..])?;
    let mut head = [0u8; SALT_LEN + NONCE_LEN];
    s3_vault::random(&mut head)?;
    let (salt, nonce) = head.split_at(SALT_LEN);
    let mut data = serde_json::to_vec(file).map_err(|e| e.to_string())?;
    let key = aead_key(&token[..], salt);
    let sealed = key.seal_in_place_append_tag(ring::aead::Nonce::try_assume_unique_for_key(nonce).expect("길이가 맞다"), ring::aead::Aad::from(AAD), &mut data);
    if sealed.is_err() {
        data.zeroize();
        return Err("암호화하지 못했습니다.".into());
    }
    let b64 = base64::engine::general_purpose::STANDARD;
    let out = SealedFile {
        format: FORMAT.into(),
        version: VERSION,
        exported_at: file.exported_at.clone(),
        note: "Cypher 접속 정보(S3·SSH). 암호화 토큰이 있어야 가져올 수 있습니다: Cypher → 접속 정보 가져오기.".into(),
        cipher: "AES-256-GCM, HKDF-SHA256".into(),
        salt: b64.encode(salt),
        nonce: b64.encode(nonce),
        data: b64.encode(&data),
    };
    Ok((out, Zeroizing::new(token_text(&token[..]))))
}

/// 암호화된 파일을 토큰으로 연다.
fn open(bytes: &[u8], token: &str) -> Result<ConnFile, String> {
    let bytes = bytes.strip_prefix(s3_vault::BOM.as_bytes()).unwrap_or(bytes);
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| format!("파일을 읽을 수 없습니다: {}", s3_vault::json_problem(&e)))?;
    let Some(object) = value.as_object() else { return Err("접속 정보 파일이 아닙니다.".into()) };
    if object.contains_key("connections") {
        return Err("S3 설정 파일(connections.json)입니다. 내보내기로 만든 파일을 선택하세요.".into());
    }
    if object.contains_key("hosts") {
        return Err("SSH 서버 파일(hosts.json)입니다. 내보내기로 만든 파일을 선택하세요.".into());
    }
    if object.get("format").and_then(|f| f.as_str()) != Some(FORMAT) {
        return Err("Cypher가 내보낸 접속 정보 파일이 아닙니다.".into());
    }
    let sealed: SealedFile = serde_json::from_value(value).map_err(|e| format!("파일을 읽을 수 없습니다: {e}"))?;
    if sealed.version > VERSION {
        return Err(format!("더 새 버전의 Cypher가 만든 파일입니다(version {}). Cypher를 업데이트한 뒤 가져오세요.", sealed.version));
    }
    let broken = || "파일이 손상됐습니다.".to_string();
    let b64 = base64::engine::general_purpose::STANDARD;
    let salt = b64.decode(sealed.salt.trim()).map_err(|_| broken())?;
    let nonce = b64.decode(sealed.nonce.trim()).map_err(|_| broken())?;
    let mut data = b64.decode(sealed.data.trim()).map_err(|_| broken())?;
    let nonce = ring::aead::Nonce::try_assume_unique_for_key(&nonce).map_err(|_| broken())?;
    let token = token_bytes(token)?;
    let key = aead_key(&token, &salt);
    let plain = key
        .open_in_place(nonce, ring::aead::Aad::from(AAD), &mut data)
        .map_err(|_| "암호화 토큰이 맞지 않거나 파일이 손상됐습니다.".to_string());
    let result = plain.and_then(|plain| {
        let file: ConnFile = serde_json::from_slice(plain).map_err(|e| format!("파일 안의 접속 정보를 읽을 수 없습니다: {}", s3_vault::json_problem(&e)))?;
        if file.format != INNER {
            return Err("파일 안의 접속 정보를 읽을 수 없습니다.".into());
        }
        Ok(file)
    });
    data.zeroize();
    result
}

// ───────────────────────── 내보내기 ─────────────────────────

/// 내보낸 결과. `token`은 이 결과에만 있고 어디에도 저장하지 않는다(화면이 한 번 보여 준다).
#[derive(Serialize)]
pub struct ExportDone {
    pub path: String,
    pub token: String,
    pub s3: usize,
    pub ssh: usize,
    /// 키나 비밀번호를 넣지 못한 것(잠금 비밀번호를 받지 못함, 이 Windows 계정으로 풀 수 없음).
    pub missing: Vec<String>,
}

impl Drop for ExportDone {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

/// 내보낼 것을 모은다(키와 비밀번호는 풀어서). 잠금 비밀번호가 틀리면 Err.
fn gather(vaults: &Vaults, s3: bool, ssh: bool, unlock: &HashMap<String, String>) -> Result<(ConnFile, Vec<String>), String> {
    let mut missing = Vec::new();
    let s3 = if s3 {
        let (list, lost) = s3_vault::export_at(&vaults.s3, unlock)?;
        missing.extend(lost.into_iter().map(|name| format!("S3 \"{name}\": 키 없이 내보냄")));
        Some(list)
    } else {
        None
    };
    let ssh = if ssh {
        let (list, lost) = ssh_vault::export_at(&vaults.ssh)?;
        missing.extend(lost.into_iter().map(|name| format!("SSH {name}: 비밀번호 없이 내보냄")));
        Some(list)
    } else {
        None
    };
    Ok((ConnFile { format: INNER.into(), version: VERSION, exported_at: crate::http::now_text(), s3, ssh }, missing))
}

fn write_file(dest: &Path, sealed: &SealedFile) -> Result<(), String> {
    let text = serde_json::to_vec_pretty(sealed).map_err(|e| e.to_string())?;
    std::fs::write(dest, &text).map_err(|e| format!("파일을 쓰지 못했습니다({}): {e}", dest.display()))
}

/// 기본 파일 이름: `cypher-접속정보-20261201.json`.
fn default_name() -> String {
    let today: String = crate::http::now_text().chars().take(10).filter(char::is_ascii_digit).collect();
    format!("cypher-접속정보-{today}.json")
}

/// 저장한 S3 접속 정보(`s3`)와 SSH 서버(`ssh`)를 암호화된 파일로 내보내고, 그 파일을 여는 암호화 토큰을 돌려준다.
/// 키와 비밀번호를 먼저 풀어 본 뒤(잠금 비밀번호가 틀리면 여기서 끝난다) 저장할 곳을 묻는다. 취소하면 None.
/// `unlock`은 잠금 비밀번호로 잠근 S3 접속 정보의 번호 → 잠금 비밀번호다.
#[tauri::command]
pub async fn conns_export(s3: bool, ssh: bool, unlock: HashMap<String, String>) -> Result<Option<ExportDone>, String> {
    if !s3 && !ssh {
        return Err("내보낼 것을 선택하세요.".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let mut unlock = unlock;
        let gathered = gather(&Vaults::system(), s3, ssh, &unlock);
        for value in unlock.values_mut() {
            value.zeroize();
        }
        let (file, missing) = gathered?;
        let (s3, ssh) = (file.s3.as_ref().map_or(0, Vec::len), file.ssh.as_ref().map_or(0, Vec::len));
        let (sealed, token) = seal(&file)?;
        drop(file);
        let Some(dest) = rfd::FileDialog::new().set_title("접속 정보 내보내기").set_file_name(default_name()).add_filter("JSON", &["json"]).save_file() else {
            return Ok(None);
        };
        write_file(&dest, &sealed)?;
        Ok(Some(ExportDone { path: dest.to_string_lossy().into_owned(), token: token.to_string(), s3, ssh, missing }))
    })
    .await
    .map_err(|e| e.to_string())?
}

// ───────────────────────── 가져오기 ─────────────────────────

fn read_limited(path: &Path) -> Result<Vec<u8>, String> {
    let size = std::fs::metadata(path).map_err(|e| format!("파일을 읽을 수 없습니다({}): {e}", path.display()))?.len();
    if size > MAX_FILE {
        return Err(format!("파일이 너무 큽니다({}MB까지).", MAX_FILE >> 20));
    }
    std::fs::read(path).map_err(|e| format!("파일을 읽을 수 없습니다({}): {e}", path.display()))
}

fn digest_of(bytes: &[u8]) -> String {
    cypher_core::s3::hex(&sha2::Sha256::digest(bytes))
}

/// 가져오기 전에 보여 줄 것.
#[derive(Debug, Serialize)]
pub struct ImportPreview {
    pub path: String,
    /// 읽은 파일의 SHA-256(가져올 때 그사이 파일이 바뀌지 않았는지 본다).
    pub digest: String,
    pub exported_at: String,
    pub s3: Vec<ConnPreview>,
    pub ssh: Vec<HostPreview>,
}

fn preview(vaults: &Vaults, path: &Path, token: &str) -> Result<ImportPreview, String> {
    let bytes = read_limited(path)?;
    let file = open(&bytes, token)?;
    let s3 = s3_vault::preview_at(&vaults.s3, file.s3.as_deref().unwrap_or_default())?;
    let ssh = ssh_vault::preview_at(&vaults.ssh, file.ssh.as_deref().unwrap_or_default())?;
    Ok(ImportPreview { path: path.to_string_lossy().into_owned(), digest: digest_of(&bytes), exported_at: file.exported_at.clone(), s3, ssh })
}

/// 가져온 결과.
#[derive(Debug, PartialEq, Serialize)]
pub struct ImportDone {
    pub s3_added: usize,
    pub s3_replaced: usize,
    pub ssh_added: usize,
    pub ssh_replaced: usize,
}

fn apply(vaults: &Vaults, path: &Path, digest: &str, token: &str) -> Result<ImportDone, String> {
    let bytes = read_limited(path)?;
    if digest_of(&bytes) != digest {
        return Err("그사이 파일이 바뀌었습니다. 다시 가져오세요.".into());
    }
    let file = open(&bytes, token)?;
    let s3 = file.s3.as_deref().unwrap_or_default();
    let ssh = file.ssh.as_deref().unwrap_or_default();
    // 두 쪽을 모두 먼저 확인한다(한쪽만 들어가는 일이 없게): 줄마다 올바른지, 더하면 한도를 넘지 않는지.
    let s3_new = s3_vault::preview_at(&vaults.s3, s3)?.iter().filter(|p| !p.replaces).count();
    let ssh_new = ssh_vault::preview_at(&vaults.ssh, ssh)?.iter().filter(|p| !p.replaces).count();
    let s3_now = s3_vault::list_at(&vaults.s3)?.len();
    let ssh_now = ssh_vault::list_at(&vaults.ssh)?.hosts.len();
    if s3_now + s3_new > s3_vault::MAX_CONNECTIONS {
        return Err(format!("S3 접속 정보는 {}개까지 저장합니다(지금 {s3_now}개, 새로 {s3_new}개).", s3_vault::MAX_CONNECTIONS));
    }
    if ssh_now + ssh_new > ssh_vault::MAX_HOSTS {
        return Err(format!("SSH 서버는 {}개까지 저장합니다(지금 {ssh_now}개, 새로 {ssh_new}개).", ssh_vault::MAX_HOSTS));
    }
    s3_vault::validate(s3)?;
    ssh_vault::validate(ssh)?;
    let (s3_added, s3_replaced) = if s3.is_empty() { (0, 0) } else { s3_vault::import_at(&vaults.s3, s3)? };
    let (ssh_added, ssh_replaced) = if ssh.is_empty() {
        (0, 0)
    } else {
        ssh_vault::import_at(&vaults.ssh, ssh).map_err(|why| {
            if s3.is_empty() { why } else { format!("S3 접속 정보는 가져왔지만 SSH 서버는 가져오지 못했습니다: {why}") }
        })?
    };
    Ok(ImportDone { s3_added, s3_replaced, ssh_added, ssh_replaced })
}

/// 가져올 파일(내보내기로 만든 암호화된 파일)을 고른다. 취소하면 None.
#[tauri::command]
pub async fn conns_import_pick() -> Option<String> {
    tauri::async_runtime::spawn_blocking(|| {
        rfd::FileDialog::new().set_title("암호화된 접속 정보 파일").add_filter("JSON", &["json"]).pick_file().map(|path| path.to_string_lossy().into_owned())
    })
    .await
    .ok()
    .flatten()
}

/// 파일을 토큰으로 열어 무엇이 들어올지 보여 준다(아직 저장하지 않는다).
#[tauri::command]
pub async fn conns_import_open(path: String, token: String) -> Result<ImportPreview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let token = Zeroizing::new(token);
        preview(&Vaults::system(), Path::new(&path), &token)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 미리 본 파일을 가져온다. `digest`는 미리 볼 때 받은 값이다(그사이 파일이 바뀌었으면 가져오지 않는다).
#[tauri::command]
pub async fn conns_import_apply(path: String, digest: String, token: String) -> Result<ImportDone, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let token = Zeroizing::new(token);
        apply(&Vaults::system(), Path::new(&path), &digest, &token)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vaults(name: &str) -> Vaults {
        let dir = std::env::current_exe().unwrap().parent().unwrap().join("test-files").join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Vaults { s3: dir.join("s3.json"), ssh: dir.join("ssh.json") }
    }

    #[test]
    fn 토큰은_32글자로_적고_헷갈리는_글자도_읽는다() {
        let bytes: Vec<u8> = (0..TOKEN_BYTES as u8).map(|b| b.wrapping_mul(37).wrapping_add(11)).collect();
        let text = token_text(&bytes);
        assert_eq!(text.len(), 32 + 7, "{text}");
        assert!(text.split('-').all(|group| group.len() == 4));
        assert_eq!(&token_bytes(&text).unwrap()[..], &bytes[..]);
        assert_eq!(&token_bytes(&format!("  {}  ", text.to_lowercase().replace('-', " "))).unwrap()[..], &bytes[..]);
        let zero = token_text(&[0u8; TOKEN_BYTES]);
        assert_eq!(&token_bytes(&zero.replace('0', "O")).unwrap()[..], &[0u8; TOKEN_BYTES]);
        assert!(token_bytes("ABCD").is_err());
        assert!(token_bytes(&format!("{text}U")).is_err());
    }

    #[test]
    fn 내보낸_파일은_토큰이_있어야_가져온다() {
        let from = vaults("conn-io-from");
        let s3 = s3_vault::ConnInput {
            id: None, name: "사내 저장소".into(), endpoint: "https://kr.ncloudstorage.com".into(), region: String::new(), bucket: "logs".into(), path_style: true,
            signature: "v4".into(), insecure: false, access: "AKID".into(), secret: "s3cr3t".into(), password: String::new(),
        };
        s3_vault::save_at(&from.s3, &s3).unwrap();
        let host = ssh_vault::HostInput { id: None, name: "웹".into(), target: "web".into(), port: 2222, user: "deploy".into(), password: "pw!".into(), forget_password: false };
        ssh_vault::save_at(&from.ssh, &host).unwrap();

        let (file, missing) = gather(&from, true, true, &HashMap::new()).unwrap();
        assert!(missing.is_empty());
        let (sealed, token) = seal(&file).unwrap();
        let dest = from.s3.with_file_name("export.json");
        write_file(&dest, &sealed).unwrap();
        // 파일에는 키도, 비밀번호도, 서버 이름도 원문으로 들어 있지 않다.
        let text = std::fs::read_to_string(&dest).unwrap();
        for secret in ["s3cr3t", "AKID", "pw!", "deploy", "ncloudstorage"] {
            assert!(!text.contains(secret), "{secret}가 파일에 그대로 적혔다: {text}");
        }
        // S3만 고르면 ssh 칸이 없다.
        let (only, _) = gather(&from, true, false, &HashMap::new()).unwrap();
        assert!(only.ssh.is_none() && only.s3.is_some());

        let to = vaults("conn-io-to");
        // 토큰이 틀리거나 다른 토큰이면 열 수 없다.
        let (_, other) = seal(&file).unwrap();
        assert!(preview(&to, &dest, &other).unwrap_err().contains("맞지 않거나"));
        assert!(preview(&to, &dest, "1234").unwrap_err().contains("형식"));
        let seen = preview(&to, &dest, &token).unwrap();
        assert_eq!((seen.s3.len(), seen.ssh.len()), (1, 1));
        assert!(seen.s3[0].keys && !seen.s3[0].replaces && seen.ssh[0].password);
        assert!(apply(&to, &dest, "다른 값", &token).unwrap_err().contains("바뀌었습니다"));
        assert!(apply(&to, &dest, &seen.digest, &other).is_err());
        assert_eq!(apply(&to, &dest, &seen.digest, &token).unwrap(), ImportDone { s3_added: 1, s3_replaced: 0, ssh_added: 1, ssh_replaced: 0 });
        assert_eq!(ssh_vault::password_for(&to.ssh, "web", 2222, "deploy").as_deref().map(String::as_str), Some("pw!"));
        let conns = s3_vault::list_at(&to.s3).unwrap();
        assert_eq!(s3_vault::open_at(&to.s3, &conns[0].id, None).unwrap().keys.secret, "s3cr3t");
        // 다시 가져오면 고친다(늘어나지 않는다).
        assert_eq!(apply(&to, &dest, &seen.digest, &token).unwrap(), ImportDone { s3_added: 0, s3_replaced: 1, ssh_added: 0, ssh_replaced: 1 });
        assert_eq!(s3_vault::list_at(&to.s3).unwrap().len(), 1);

        // 암호문을 한 글자라도 바꾸면 열리지 않는다.
        let mut tampered = sealed;
        let mut data = base64::engine::general_purpose::STANDARD.decode(&tampered.data).unwrap();
        data[0] ^= 1;
        tampered.data = base64::engine::general_purpose::STANDARD.encode(&data);
        write_file(&dest, &tampered).unwrap();
        assert!(preview(&to, &dest, &token).is_err());

        let _ = std::fs::remove_dir_all(from.s3.parent().unwrap());
        let _ = std::fs::remove_dir_all(to.s3.parent().unwrap());
    }

    #[test]
    fn 내보내기로_만든_파일이_아니면_까닭을_알린다() {
        let token = token_text(&[7u8; TOKEN_BYTES]);
        assert!(open(br#"{"version": 2, "connections": []}"#, &token).err().unwrap().contains("S3 설정 파일"));
        assert!(open(br#"{"version": 1, "hosts": []}"#, &token).err().unwrap().contains("SSH 서버 파일"));
        assert!(open(br#"{"s3": []}"#, &token).err().unwrap().contains("Cypher가 내보낸"));
        assert!(open(b"[1]", &token).err().unwrap().contains("아닙니다"));
        let newer = format!(r#"{{"format": "{FORMAT}", "version": 9, "cipher": "", "salt": "", "nonce": "", "data": ""}}"#);
        assert!(open(newer.as_bytes(), &token).err().unwrap().contains("새 버전"));
    }
}
