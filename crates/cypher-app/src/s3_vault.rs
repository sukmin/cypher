//! S3 접속 정보 금고: 저장소 주소와, 암호화한 접근 키·비밀 키를 `%APPDATA%\cypher\s3\connections.json`에 둔다.
//!
//! 키는 파일에 그대로 적지 않는다. 두 겹으로 잠근다:
//!
//! 1. (고르면) **잠금 암호**: 사용자가 정한 암호에서 PBKDF2-HMAC-SHA256(60만 번)으로 끌어낸 키로 AES-256-GCM 암호화한다.
//!    잠금 암호는 어디에도 저장하지 않고 접속할 때마다 묻는다. 그래서 이 PC에서 같은 Windows 계정으로 도는 다른 프로그램도,
//!    파일과 Windows 계정을 통째로 가져간 사람도 잠금 암호 없이는 풀지 못한다.
//! 2. (늘) **Windows 계정 잠금**(DPAPI, `CryptProtectData`): 지금 로그인한 Windows 계정으로만 풀린다.
//!    파일만 복사해 가서는(다른 PC, 다른 계정, 백업·동기화 폴더에서 샌 사본) 풀 수 없다.
//!
//! 한계(사용자에게도 알린다):
//! - 키는 요청에 서명하는 데 원문이 필요하므로 비밀번호처럼 "되돌릴 수 없게" 저장할 수는 없다.
//! - Windows 계정 잠금은 이 파일 하나만 샜을 때를 막는다. 사용자 폴더를 통째로 가져간 사람(그 안에 DPAPI의 열쇠가
//!   Windows 암호로 잠겨 들어 있다)이 Windows 암호까지 알면 풀 수 있고, 회사 도메인의 계정이면 도메인 관리자도 풀 수 있다.
//!   잠금 암호를 쓰지 않으면 같은 Windows 계정으로 도는 악성 프로그램도 풀 수 있다.
//! - 잠금 암호는 저장해 둔 상태를 지킨다. 지키는 힘은 암호의 길이에 달려 있어(짧은 암호는 대입해 보면 뚫린다) 8자 이상만 받는다.
//!   접속하려고 암호를 치는 순간과 접속해 있는 동안에는 암호와 키가 이 프로그램의 메모리에 있다
//!   (쓰고 난 사본은 지우지만, 화면에서 넘어오는 길의 사본까지 모두 지우지는 못한다).
//!
//! 화면에는 키를 돌려주지 않는다. 화면은 키를 저장할 때 한 번 넘겨줄 뿐이고, 고칠 때는 비워 두면 그대로 둔다.

use base64::Engine;
use cypher_core::s3::{Endpoint, Signature};
use ring::rand::SecureRandom;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use zeroize::Zeroize;

/// 암호화한 덩어리의 머리: 형식과 판. 그 뒤의 한 바이트가 잠금 방식(0 = Windows 계정만, 1 = 잠금 암호도).
const MAGIC: &[u8; 4] = b"CYS1";
const PBKDF2_ROUNDS: u32 = 600_000;
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;
pub const MAX_CONNECTIONS: usize = 200;
/// 잠금 암호의 가장 짧은 길이.
const MIN_PASSWORD: usize = 8;
/// 금고 파일의 판. 2부터 `region`은 사용자가 적은 지역이다(비어 있으면 주소를 보고 정한다).
/// 1까지는 앱이 주소를 보고 정해 적어 둔 값이라, 읽을 때 버린다(`load`).
const VERSION: u32 = 2;
/// 지역 이름과 접속 정보 번호의 가장 긴 길이.
const MAX_LABEL: usize = 64;
/// 글 파일의 맨 앞에 붙기도 하는 표(UTF-8 BOM).
pub(crate) const BOM: &str = "\u{feff}";

/// 금고 파일을 읽고 쓰는 동안 잡는다(읽고 → 고치고 → 쓰는 사이에 다른 저장이 끼지 않게).
static LOCK: Mutex<()> = Mutex::new(());

pub fn vault_path() -> PathBuf {
    crate::user_dir().join("s3").join("connections.json")
}

/// 접근 키와 비밀 키. 쓰고 나면 메모리에서 지운다.
#[derive(Clone, Serialize, Deserialize)]
pub struct Keys {
    pub access: String,
    pub secret: String,
}

impl Drop for Keys {
    fn drop(&mut self) {
        self.access.zeroize();
        self.secret.zeroize();
    }
}

/// 파일에 적는 접속 정보 하나.
#[derive(Clone, Serialize, Deserialize)]
struct Stored {
    id: String,
    name: String,
    endpoint: String,
    /// 서명에 넣는 지역 이름(사용자가 적은 것). 비어 있으면 접속할 때 주소를 보고 정한다(`default_region`).
    /// 주소와 지역이 따로인 저장소(주소만으로는 지역을 알 수 없는 곳)에서 적는다.
    #[serde(default)]
    region: String,
    /// 접속하면 바로 들어갈 버킷(사용자가 적은 것). 비어 있으면 버킷 목록을 연다.
    /// 버킷 목록을 볼 권한이 없는 키(정해진 버킷만 쓰는 키)로 접속할 때 적는다.
    #[serde(default)]
    bucket: String,
    #[serde(default = "yes")]
    path_style: bool,
    #[serde(default)]
    signature: String,
    /// 서버 인증서를 확인하지 않을지(스스로 서명한 인증서를 쓰는 저장소).
    #[serde(default)]
    insecure: bool,
    /// 잠금 암호로도 잠갔는지.
    #[serde(default)]
    locked: bool,
    /// 암호화한 키(Base64).
    #[serde(default)]
    secret: String,
}

fn yes() -> bool {
    true
}

#[derive(Default, Serialize, Deserialize)]
struct Vault {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    connections: Vec<Stored>,
}

/// 화면에 보여 줄 접속 정보(키는 없다).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ConnInfo {
    pub id: String,
    pub name: String,
    pub endpoint: String,
    /// 사용자가 적은 지역(적지 않았으면 빈 글).
    pub region: String,
    /// 서명에 실제로 넣는 지역: 적은 것이 있으면 그것, 없으면 주소를 보고 정한 것.
    pub region_used: String,
    /// 접속하면 바로 들어갈 버킷(적지 않았으면 빈 글: 버킷 목록을 연다).
    pub bucket: String,
    pub path_style: bool,
    pub signature: String,
    pub insecure: bool,
    pub locked: bool,
    /// 저장해 둔 키가 있는지(설정 JSON으로 더한 접속 정보는 키를 적기 전까지 없다).
    pub has_keys: bool,
}

impl From<&Stored> for ConnInfo {
    fn from(stored: &Stored) -> ConnInfo {
        ConnInfo {
            id: stored.id.clone(),
            name: stored.name.clone(),
            endpoint: stored.endpoint.clone(),
            region: stored.region.clone(),
            region_used: match Endpoint::parse(&stored.endpoint, stored.path_style) {
                Ok(endpoint) => region_for(&stored.region, &endpoint),
                Err(_) => stored.region.clone(),
            },
            bucket: stored.bucket.clone(),
            path_style: stored.path_style,
            signature: stored.signature.clone(),
            insecure: stored.insecure,
            locked: stored.locked,
            has_keys: !stored.secret.trim().is_empty(),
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
    pub endpoint: String,
    /// 서명에 넣을 지역(선택). 비워 두면 주소를 보고 정한다.
    #[serde(default)]
    pub region: String,
    /// 접속하면 바로 들어갈 버킷(선택). 비워 두면 버킷 목록을 연다.
    #[serde(default)]
    pub bucket: String,
    #[serde(default = "yes")]
    pub path_style: bool,
    #[serde(default)]
    pub signature: String,
    #[serde(default)]
    pub insecure: bool,
    /// 접근 키와 비밀 키. 고칠 때 둘 다 비워 두면 저장해 둔 것을 그대로 둔다.
    #[serde(default)]
    pub access: String,
    #[serde(default)]
    pub secret: String,
    /// 잠금 암호(선택). 키를 새로 적을 때만 정할 수 있다.
    #[serde(default)]
    pub password: String,
}

impl Drop for ConnInput {
    fn drop(&mut self) {
        self.access.zeroize();
        self.secret.zeroize();
        self.password.zeroize();
    }
}

/// 접속하는 데 필요한 것 모두(금고에서 꺼내 키를 푼 것).
pub struct Opened {
    pub info: ConnInfo,
    pub endpoint: Endpoint,
    /// 서명에 넣는 지역(적은 것이 없으면 주소를 보고 정한 것).
    pub region: String,
    pub signature: Signature,
    pub keys: Keys,
}

// ───────────────────────── 암호화 ─────────────────────────

#[repr(C)]
struct Blob {
    len: u32,
    data: *mut u8,
}

#[link(name = "crypt32")]
extern "system" {
    fn CryptProtectData(input: *const Blob, description: *const u16, entropy: *const Blob, reserved: *mut c_void, prompt: *mut c_void, flags: u32, output: *mut Blob) -> i32;
    fn CryptUnprotectData(input: *const Blob, description: *mut *mut u16, entropy: *const Blob, reserved: *mut c_void, prompt: *mut c_void, flags: u32, output: *mut Blob) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn LocalFree(memory: *mut c_void) -> *mut c_void;
}

/// 창을 띄우지 않는다(묻는 창이 필요한 상황이면 실패로 끝낸다).
const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

/// Windows 계정 잠금(DPAPI)을 걸거나 푼다. `entropy`는 같은 값으로 풀어야 하는 덧붙임 값이다.
pub(crate) fn dpapi(data: &[u8], entropy: &[u8], protect: bool) -> Result<Vec<u8>, String> {
    let len = |bytes: &[u8]| u32::try_from(bytes.len()).map_err(|_| "너무 큰 값입니다.".to_string());
    let input = Blob { len: len(data)?, data: data.as_ptr() as *mut u8 };
    let extra = Blob { len: len(entropy)?, data: entropy.as_ptr() as *mut u8 };
    let mut output = Blob { len: 0, data: std::ptr::null_mut() };
    // SAFETY: 입력 덩어리는 호출하는 동안 살아 있는 슬라이스를 가리키고(읽기만 한다), 출력은 Windows가 할당해 채운다.
    let ok = unsafe {
        if protect {
            CryptProtectData(&input, std::ptr::null(), &extra, std::ptr::null_mut(), std::ptr::null_mut(), CRYPTPROTECT_UI_FORBIDDEN, &mut output)
        } else {
            CryptUnprotectData(&input, std::ptr::null_mut(), &extra, std::ptr::null_mut(), std::ptr::null_mut(), CRYPTPROTECT_UI_FORBIDDEN, &mut output)
        }
    };
    if ok == 0 || output.data.is_null() {
        return Err(if protect {
            format!("Windows 계정으로 암호화하지 못했습니다: {}", std::io::Error::last_os_error())
        } else {
            "저장해 둔 키를 이 Windows 계정으로 복호화할 수 없습니다. 액세스 키와 시크릿 키를 다시 입력해 주세요.".to_string()
        });
    }
    // SAFETY: 성공했으므로 `output`은 Windows가 할당한 `len` 바이트를 가리킨다. 복사한 뒤 지우고 돌려준다.
    let bytes = unsafe {
        let slice = std::slice::from_raw_parts_mut(output.data, output.len as usize);
        let copy = slice.to_vec();
        slice.zeroize();
        LocalFree(output.data.cast());
        copy
    };
    Ok(bytes)
}

pub(crate) fn random(buffer: &mut [u8]) -> Result<(), String> {
    ring::rand::SystemRandom::new().fill(buffer).map_err(|_| "난수를 만들지 못했습니다.".to_string())
}

/// 잠금 암호에서 AES 키를 끌어낸다.
fn password_key(password: &str, salt: &[u8]) -> ring::aead::LessSafeKey {
    let mut key = [0u8; 32];
    let rounds = std::num::NonZeroU32::new(PBKDF2_ROUNDS).expect("0이 아니다");
    ring::pbkdf2::derive(ring::pbkdf2::PBKDF2_HMAC_SHA256, rounds, salt, password.as_bytes(), &mut key);
    let unbound = ring::aead::UnboundKey::new(&ring::aead::AES_256_GCM, &key).expect("키 길이가 맞다");
    key.zeroize();
    ring::aead::LessSafeKey::new(unbound)
}

/// Windows 계정 잠금에 덧붙이는 값: 접속 정보의 번호에 묶어, 다른 접속 정보의 덩어리를 옮겨 붙여 쓰지 못하게 한다.
fn entropy(id: &str) -> Vec<u8> {
    format!("cypher.s3.v1:{id}").into_bytes()
}

/// 키를 암호화해 파일에 적을 글(Base64)로 만든다. `password`가 있으면 잠금 암호로 먼저 잠근다.
fn seal(id: &str, keys: &Keys, password: Option<&str>) -> Result<String, String> {
    let mut plain = serde_json::to_vec(keys).map_err(|e| e.to_string())?;
    let (mode, mut inner) = match password {
        Some(password) => {
            let mut head = vec![0u8; SALT_LEN + NONCE_LEN];
            random(&mut head)?;
            let key = password_key(password, &head[..SALT_LEN]);
            let nonce = ring::aead::Nonce::try_assume_unique_for_key(&head[SALT_LEN..]).expect("길이가 맞다");
            let mut sealed = std::mem::take(&mut plain);
            key.seal_in_place_append_tag(nonce, ring::aead::Aad::from(entropy(id)), &mut sealed).map_err(|_| "암호화하지 못했습니다.".to_string())?;
            head.extend_from_slice(&sealed);
            (1u8, head)
        }
        None => (0u8, std::mem::take(&mut plain)),
    };
    let wrapped = dpapi(&inner, &entropy(id), true);
    inner.zeroize();
    plain.zeroize();
    let mut blob = MAGIC.to_vec();
    blob.push(mode);
    blob.extend_from_slice(&wrapped?);
    Ok(base64::engine::general_purpose::STANDARD.encode(blob))
}

/// 파일에 적힌 글에서 키를 꺼낸다.
fn open(id: &str, sealed: &str, password: Option<&str>) -> Result<Keys, String> {
    if sealed.trim().is_empty() {
        return Err("이 접속 정보에는 저장해 둔 키가 없습니다. 접속 정보 편집 창에서 액세스 키와 시크릿 키를 입력하고 저장해 주세요.".into());
    }
    let broken = || "저장해 둔 키를 읽을 수 없습니다(파일이 손상됐습니다). 액세스 키와 시크릿 키를 다시 입력하고 저장해 주세요.".to_string();
    let blob = base64::engine::general_purpose::STANDARD.decode(sealed.trim()).map_err(|_| broken())?;
    if blob.len() < MAGIC.len() + 1 || &blob[..MAGIC.len()] != MAGIC {
        return Err(broken());
    }
    let mode = blob[MAGIC.len()];
    let mut inner = dpapi(&blob[MAGIC.len() + 1..], &entropy(id), false)?;
    let mut plain = match mode {
        0 => std::mem::take(&mut inner),
        1 => {
            let password = password.filter(|p| !p.is_empty()).ok_or("잠금 비밀번호가 필요합니다.")?;
            if inner.len() < SALT_LEN + NONCE_LEN + ring::aead::AES_256_GCM.tag_len() {
                return Err(broken());
            }
            let key = password_key(password, &inner[..SALT_LEN]);
            let nonce = ring::aead::Nonce::try_assume_unique_for_key(&inner[SALT_LEN..SALT_LEN + NONCE_LEN]).expect("길이가 맞다");
            let mut sealed = inner.split_off(SALT_LEN + NONCE_LEN);
            let length = key
                .open_in_place(nonce, ring::aead::Aad::from(entropy(id)), &mut sealed)
                .map_err(|_| "잠금 비밀번호가 맞지 않습니다.".to_string())?
                .len();
            sealed.truncate(length);
            sealed
        }
        _ => return Err(broken()),
    };
    let keys = serde_json::from_slice::<Keys>(&plain).map_err(|_| broken());
    plain.zeroize();
    inner.zeroize();
    keys
}

// ───────────────────────── 파일 ─────────────────────────

/// 파일의 글을 금고로 읽는다. 예전 판(1)의 `region`은 앱이 주소를 보고 정해 적어 둔 값이라 버린다
/// (지금은 사용자가 적은 값만 두고, 비어 있으면 접속할 때 주소를 보고 정한다).
fn parse(bytes: &[u8]) -> Result<Vault, serde_json::Error> {
    // 메모장이나 PowerShell로 저장한 파일은 앞에 BOM이 붙을 수 있다: 떼고 읽는다.
    let mut vault: Vault = serde_json::from_slice(bytes.strip_prefix(BOM.as_bytes()).unwrap_or(bytes))?;
    if vault.version < VERSION {
        for conn in &mut vault.connections {
            conn.region.clear();
        }
    }
    vault.version = VERSION;
    Ok(vault)
}

fn load(path: &Path) -> Result<Vault, String> {
    match std::fs::read(path) {
        Ok(bytes) => parse(&bytes).map_err(|e| format!("S3 접속 정보 파일을 읽을 수 없습니다({}): {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vault { version: VERSION, connections: Vec::new() }),
        Err(e) => Err(format!("S3 접속 정보 파일을 읽을 수 없습니다({}): {e}", path.display())),
    }
}

/// 옆에 새로 쓴 뒤 이름을 바꿔 넣는다(쓰다가 꺼져도 앞의 파일이 남는다).
fn store(path: &Path, vault: &Vault) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("S3 접속 정보를 저장하지 못했습니다({}): {e}", path.display());
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(fail)?;
    }
    let text = serde_json::to_vec_pretty(vault).map_err(|e| e.to_string())?;
    let temp = path.with_extension("json.new");
    {
        use std::io::Write;
        let mut file = std::fs::File::create(&temp).map_err(fail)?;
        file.write_all(&text).map_err(fail)?;
        // 이름을 바꾸기 전에 디스크까지 쓴다(바꾼 직후 전원이 나가도 빈 파일이 남지 않게).
        file.sync_all().map_err(fail)?;
    }
    std::fs::rename(&temp, path).map_err(fail)
}

/// 사용자가 적은 지역 이름을 다듬는다(앞뒤 빈칸을 뗀다). 서명의 범위(`날짜/지역/s3/aws4_request`)에 그대로 들어가므로
/// 영문·숫자·`-`·`_`·`.`만 받는다. 빈 글은 "주소를 보고 정한다"는 뜻이다.
fn check_region(text: &str) -> Result<String, String> {
    let region = text.trim();
    if region.len() > MAX_LABEL || !region.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')) {
        return Err(format!("리전 이름에는 영문·숫자·`-`·`_`·`.`만 쓸 수 있습니다({MAX_LABEL}자까지)."));
    }
    Ok(region.to_string())
}

/// 사용자가 적은 "들어갈 버킷"을 다듬는다: 앞의 `s3://`와 끝의 `/`는 떼어 준다. 버킷 이름만 받는다(폴더는 적지 않는다).
/// 받는 글자는 요청의 주소를 만드는 쪽(`cypher_core::s3`의 `target`)이 받는 것과 같다: 영문·숫자·`.`·`-`·`_`
/// (그 밖의 이름은 저장해 두어도 접속할 때마다 거절된다). 빈 글은 "버킷 목록을 연다"는 뜻이다.
fn check_bucket(text: &str) -> Result<String, String> {
    let text = text.trim();
    let bucket = if text.len() >= 5 && text.is_char_boundary(5) && text[..5].eq_ignore_ascii_case("s3://") { &text[5..] } else { text };
    let bucket = bucket.trim_end_matches('/');
    if bucket.len() > 255 || !bucket.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')) {
        return Err("버킷 칸에는 버킷 이름만 입력합니다(영문·숫자·`.`·`-`·`_`).".into());
    }
    Ok(bucket.to_string())
}

/// 서명에 넣을 지역: 사용자가 적은 것이 있으면 그것, 없으면 주소를 보고 정한다.
fn region_for(given: &str, endpoint: &Endpoint) -> String {
    if given.is_empty() { default_region(&endpoint.host) } else { given.to_string() }
}

fn new_id() -> Result<String, String> {
    let mut bytes = [0u8; 8];
    random(&mut bytes)?;
    Ok(format!("c{}", cypher_core::s3::hex(&bytes)))
}

/// 지역을 적지 않았을 때 서명에 넣을 지역 이름(주소를 보고 정한다). Ncloud Storage(`kr.ncloudstorage.com`, 사설망은 `kr-private.…`)는
/// 주소의 지역 코드(`kr`)를 쓰고, 그 밖의 저장소는 S3 도구들의 기본값(`us-east-1`)을 쓴다.
fn default_region(host: &str) -> String {
    let name = host.split(':').next().unwrap_or(host).to_ascii_lowercase();
    let Some(front) = name.strip_suffix(".ncloudstorage.com").or_else(|| name.strip_suffix(".ncpstorage.com")) else {
        return "us-east-1".into();
    };
    let labels: Vec<&str> = front.split('.').collect();
    // 예전 Object Storage(`kr.object.ncloudstorage.com`, 사설 `kr.object.private.…`, 일본 `jp.object.ncpstorage.com`)는
    // `object` 앞의 나라 코드에 `-standard`를 붙인 이름이다(kr-standard, us-standard, sg-standard, jp-standard, de-standard).
    if let Some(at) = labels.iter().position(|label| *label == "object") {
        let code = if at > 0 { labels[at - 1] } else { "kr" };
        return format!("{code}-standard");
    }
    // 가상 호스트 방식으로 버킷까지 적은 주소(`버킷.kr.ncloudstorage.com`)여도 마지막 마디가 지역 코드다.
    let code = labels.last().copied().unwrap_or("");
    let code = code.strip_suffix("-private").unwrap_or(code);
    if code.is_empty() { "us-east-1".into() } else { code.into() }
}

fn signature_of(text: &str) -> Signature {
    if text.eq_ignore_ascii_case("v2") { Signature::V2 } else { Signature::V4 }
}

pub fn list_at(path: &Path) -> Result<Vec<ConnInfo>, String> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    Ok(load(path)?.connections.iter().map(ConnInfo::from).collect())
}

/// 접속 정보를 더하거나 고친다.
pub fn save_at(path: &Path, input: &ConnInput) -> Result<ConnInfo, String> {
    let endpoint = Endpoint::parse(&input.endpoint, input.path_style)?;
    let access = input.access.trim();
    let secret = input.secret.trim();
    if access.is_empty() != secret.is_empty() {
        return Err("액세스 키와 시크릿 키는 둘 다 입력해 주세요.".into());
    }
    let name = match input.name.trim() {
        "" => endpoint.host.clone(),
        name => name.chars().take(80).collect(),
    };
    let region = check_region(&input.region)?;
    let bucket = check_bucket(&input.bucket)?;
    let signature = if signature_of(&input.signature) == Signature::V2 { "v2" } else { "v4" }.to_string();

    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut vault = load(path)?;
    let at = match input.id.as_deref().filter(|id| !id.is_empty()) {
        Some(id) => Some(vault.connections.iter().position(|c| c.id == id).ok_or("편집하려는 접속 정보가 없습니다(삭제되었습니다).")?),
        None => None,
    };
    let id = match at {
        Some(at) => vault.connections[at].id.clone(),
        None => new_id()?,
    };
    let (sealed, locked) = if access.is_empty() {
        let old = at.map(|at| &vault.connections[at]).filter(|old| !old.secret.is_empty()).ok_or("액세스 키와 시크릿 키를 입력해 주세요.")?;
        if !input.password.is_empty() {
            return Err("잠금 비밀번호를 설정하거나 바꾸려면 액세스 키와 시크릿 키를 다시 입력해 주세요.".into());
        }
        (old.secret.clone(), old.locked)
    } else {
        let keys = Keys { access: access.to_string(), secret: secret.to_string() };
        let password = Some(input.password.as_str()).filter(|p| !p.is_empty());
        if password.is_some_and(|p| p.chars().count() < MIN_PASSWORD) {
            return Err(format!("잠금 비밀번호는 {MIN_PASSWORD}자 이상으로 정해 주세요."));
        }
        (seal(&id, &keys, password)?, password.is_some())
    };
    let stored = Stored { id, name, endpoint: endpoint.display(), region, bucket, path_style: input.path_style, signature, insecure: input.insecure, locked, secret: sealed };
    let info = ConnInfo::from(&stored);
    match at {
        Some(at) => vault.connections[at] = stored,
        None => {
            if vault.connections.len() >= MAX_CONNECTIONS {
                return Err(format!("접속 정보는 {MAX_CONNECTIONS}개까지 저장합니다."));
            }
            vault.connections.push(stored);
        }
    }
    store(path, &vault)?;
    Ok(info)
}

pub fn remove_at(path: &Path, id: &str) -> Result<(), String> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut vault = load(path)?;
    let before = vault.connections.len();
    vault.connections.retain(|c| c.id != id);
    if vault.connections.len() == before {
        return Ok(());
    }
    store(path, &vault)
}

/// 접속 정보를 꺼내 키를 푼다. 잠금 암호로 잠근 것이면 `password`가 맞아야 한다.
pub fn open_at(path: &Path, id: &str, password: Option<&str>) -> Result<Opened, String> {
    let stored = {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        load(path)?.connections.into_iter().find(|c| c.id == id).ok_or("저장해 둔 접속 정보가 없습니다(삭제되었습니다). 다른 접속 정보를 선택해 주세요.")?
    };
    let endpoint = Endpoint::parse(&stored.endpoint, stored.path_style)?;
    // 적어 둔 지역이 없으면 접속할 때마다 주소로 정한다(파일에 적어 두지 않는다: 정하는 법이 바뀌면 따라가게).
    let region = region_for(&check_region(&stored.region)?, &endpoint);
    let keys = open(&stored.id, &stored.secret, password)?;
    let mut info = ConnInfo::from(&stored);
    info.bucket = check_bucket(&stored.bucket)?;
    Ok(Opened { info, endpoint, region, signature: signature_of(&stored.signature), keys })
}

/// 접속 정보 창에 적은 그대로(저장하지 않고) 접속에 쓸 것을 만든다: [접속 테스트]가 쓴다.
/// 키를 적지 않았으면(저장해 둔 것을 고치는 중) 저장해 둔 키를 푼다: 잠금 암호로 잠근 것이면 `unlock`이 맞아야 한다.
pub fn draft_at(path: &Path, input: &ConnInput, unlock: Option<&str>) -> Result<Opened, String> {
    let endpoint = Endpoint::parse(&input.endpoint, input.path_style)?;
    let given = check_region(&input.region)?;
    let region = region_for(&given, &endpoint);
    let bucket = check_bucket(&input.bucket)?;
    let signature = signature_of(&input.signature);
    let (access, secret) = (input.access.trim(), input.secret.trim());
    if access.is_empty() != secret.is_empty() {
        return Err("액세스 키와 시크릿 키는 둘 다 입력해 주세요.".into());
    }
    let keys = if access.is_empty() {
        let id = input.id.as_deref().filter(|id| !id.is_empty()).ok_or("액세스 키와 시크릿 키를 입력해 주세요.")?;
        let stored = {
            let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
            load(path)?.connections.into_iter().find(|c| c.id == id).ok_or("편집하려는 접속 정보가 없습니다(삭제되었습니다).")?
        };
        open(&stored.id, &stored.secret, unlock)?
    } else {
        Keys { access: access.to_string(), secret: secret.to_string() }
    };
    let info = ConnInfo {
        id: input.id.clone().unwrap_or_default(),
        name: input.name.trim().to_string(),
        endpoint: endpoint.display(),
        region: given,
        region_used: region.clone(),
        bucket,
        path_style: input.path_style,
        signature: if signature == Signature::V2 { "v2" } else { "v4" }.to_string(),
        insecure: input.insecure,
        locked: false,
        has_keys: true,
    };
    Ok(Opened { info, endpoint, region, signature, keys })
}

// ───────────────────────── 설정 JSON 고치기 ─────────────────────────

/// 화면의 [설정 JSON 고치기]에 주는 것: 금고 파일의 자리와 고칠 글.
#[derive(Debug, Serialize)]
pub struct VaultText {
    pub path: String,
    /// 고칠 글(JSON). 파일을 읽을 수 있으면 지금 판의 모양으로 가지런히 적은 것이고, 읽을 수 없으면 파일에 든 그대로다.
    pub text: String,
    /// 파일을 읽을 수 없는 까닭(읽을 수 있으면 빈 글).
    pub problem: String,
}

/// 설정 JSON에서 읽는 접속 정보 하나. 모르는 칸은 받지 않는다(잘못 적은 칸 이름이 말없이 버려지지 않게).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditedConn {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    endpoint: String,
    #[serde(default)]
    region: String,
    #[serde(default)]
    bucket: String,
    #[serde(default = "yes")]
    path_style: bool,
    #[serde(default)]
    signature: String,
    #[serde(default)]
    insecure: bool,
    /// 받기만 한다: 잠금 암호로 잠갔는지는 `secret`(암호화한 키)에 적혀 있어 거기서 읽는다.
    #[serde(default, rename = "locked")]
    _locked: bool,
    #[serde(default)]
    secret: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditedVault {
    /// 적지 않으면 지금 판으로 본다. 다른 판의 글은 받지 않는다(`write_text_at`).
    #[serde(default)]
    version: Option<u32>,
    /// 꼭 적어야 한다: 빠뜨린 글(`{}`)을 "접속 정보 없음"으로 읽어 저장해 둔 것을 모두 지우는 일이 없게.
    connections: Vec<EditedConn>,
}

/// JSON을 읽지 못한 까닭을 줄·칸과 함께 적는다. 자주 나는 것은 우리말로 옮긴다.
pub(crate) fn json_problem(error: &serde_json::Error) -> String {
    let text = error.to_string();
    // serde_json은 까닭 끝에 " at line N column M"을 붙인다: 떼고 앞에 우리말로 적는다.
    let message = text.rsplit_once(" at line ").map_or(text.as_str(), |(head, _)| head);
    let quoted = |text: &str| text.split('`').nth(1).unwrap_or("").to_string();
    let message = if message.starts_with("unknown field") {
        format!("알 수 없는 필드입니다: \"{}\"", quoted(message))
    } else if message.starts_with("missing field") {
        format!("\"{}\" 필드가 없습니다", quoted(message))
    } else if message.starts_with("duplicate field") {
        format!("\"{}\" 필드가 중복되었습니다", quoted(message))
    } else if message.starts_with("invalid type") {
        format!("값의 형식이 맞지 않습니다({message})")
    } else if matches!(error.classify(), serde_json::error::Category::Syntax | serde_json::error::Category::Eof) {
        format!("JSON 구문이 올바르지 않습니다({message})")
    } else {
        message.to_string()
    };
    if error.line() > 0 { format!("{}번째 줄 {}번째 열 — {message}", error.line(), error.column()) } else { message }
}

fn pretty(vault: &Vault) -> String {
    serde_json::to_string_pretty(vault).unwrap_or_default()
}

/// 금고 파일을 고칠 글로 읽는다(`LOCK`을 잡은 채 부른다). 파일을 열 수 없으면(권한, 다른 프로그램이 잡고 있음) 글을 주지 않는다:
/// 빈 글을 주면 그 위에 새로 적어 저장하는 것이 든 것을 모르고 덮어쓰는 일이 된다.
fn text_locked(path: &Path) -> Result<VaultText, String> {
    let shown = path.display().to_string();
    match std::fs::read(path) {
        Ok(bytes) => Ok(match parse(&bytes) {
            Ok(vault) => VaultText { path: shown, text: pretty(&vault), problem: String::new() },
            Err(e) => {
                let raw = String::from_utf8_lossy(&bytes);
                VaultText { path: shown, text: raw.strip_prefix(BOM).unwrap_or(&raw).to_string(), problem: format!("파일을 JSON으로 읽을 수 없습니다: {}", json_problem(&e)) }
            }
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(VaultText { path: shown, text: pretty(&Vault { version: VERSION, connections: Vec::new() }), problem: String::new() }),
        Err(e) => Err(format!("S3 접속 정보 파일을 읽을 수 없습니다({shown}): {e}")),
    }
}

/// 금고 파일을 사람이 고칠 글(JSON)로 준다. 키는 암호화한 덩어리(`secret`)로만 들어 있다.
pub fn text_at(path: &Path) -> Result<VaultText, String> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    text_locked(path)
}

/// 암호화한 키 덩어리의 잠금 방식(0 = Windows 계정만, 1 = 잠금 암호도)을 읽는다. 그 번호에 묶어
/// 이 Windows 계정으로 잠근 것이 맞는지도 풀어서 확인한다(풀어 낸 것은 바로 지운다).
fn sealed_mode(id: &str, sealed: &str) -> Result<u8, String> {
    let wrong = || "키 원문은 여기에 입력할 수 없습니다. secret을 비워(\"\") 저장한 뒤 접속 정보 편집 창에서 키를 입력해 주세요.".to_string();
    let blob = base64::engine::general_purpose::STANDARD.decode(sealed).map_err(|_| wrong())?;
    if blob.len() < MAGIC.len() + 1 || &blob[..MAGIC.len()] != MAGIC || blob[MAGIC.len()] > 1 {
        return Err(wrong());
    }
    let mut inner = dpapi(&blob[MAGIC.len() + 1..], &entropy(id), false).map_err(|_| {
        "id와 secret(암호화한 키)의 짝이 맞지 않습니다. 둘 다 원래대로 두거나, secret을 비워(\"\") 저장한 뒤 키를 다시 입력해 주세요."
            .to_string()
    })?;
    inner.zeroize();
    Ok(blob[MAGIC.len()])
}

/// 설정 JSON에 적힌 접속 정보 하나를 파일에 적을 모양으로 다듬는다. `known`은 파일에 있던 (번호, 암호화한 키) 짝과
/// 그 짝이 잠금 암호로 잠겨 있었는지다: 그대로인 짝은 들여다보지 않고 그대로 둔다(다른 PC에서 가져온 파일의 풀리지 않는 키나
/// 망가진 덩어리가 있어도, 손대지 않은 접속 정보 때문에 다른 것을 고쳐 저장하는 일이 막히지 않게).
fn normalize(conn: EditedConn, known: &HashMap<(String, String), bool>) -> Result<Stored, String> {
    let endpoint = Endpoint::parse(&conn.endpoint, conn.path_style)?;
    let region = check_region(&conn.region)?;
    let bucket = check_bucket(&conn.bucket)?;
    let signature = match conn.signature.trim().to_ascii_lowercase().as_str() {
        "" | "v4" => "v4",
        "v2" => "v2",
        other => return Err(format!("signature는 \"v4\"나 \"v2\"여야 합니다(\"{other}\"는 알 수 없는 값입니다).")),
    };
    let name = match conn.name.trim() {
        "" => endpoint.host.clone(),
        name => name.chars().take(80).collect(),
    };
    let secret = conn.secret.trim().to_string();
    let mut id = conn.id.trim().to_string();
    if id.len() > MAX_LABEL || !id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) {
        return Err(format!("id에는 영문·숫자·`-`·`_`만 쓸 수 있습니다({MAX_LABEL}자까지)."));
    }
    let locked = if secret.is_empty() {
        false
    } else if id.is_empty() {
        return Err("secret(암호화한 키)이 있는데 id가 없습니다. 새 접속 정보는 둘 다 빼고 입력합니다.".into());
    } else if let Some(locked) = known.get(&(id.clone(), secret.clone())) {
        *locked
    } else {
        sealed_mode(&id, &secret)? == 1
    };
    if id.is_empty() {
        id = new_id()?;
    }
    Ok(Stored { id, name, endpoint: endpoint.display(), region, bucket, path_style: conn.path_style, signature: signature.to_string(), insecure: conn.insecure, locked, secret })
}

/// 고친 글을 금고 파일로 저장한다(화면의 [설정 JSON 고치기]). `base`는 화면이 고치기 시작할 때 받은 글이다:
/// 그 사이 파일이 바뀌었으면(다른 S3 항목에서 접속 정보를 저장했으면) 저장하지 않는다.
///
/// 고칠 수 있는 것은 이름·주소·지역·들어갈 버킷·옵션과 차례다. `id`와 `secret`(암호화한 키)은 짝이다: 키를 그 번호에 묶어
/// 암호화했으므로 한쪽만 바꾸면 풀 수 없다. 그래서 파일에 없던 짝은 풀리는지 확인하고, 풀리지 않으면 저장하지 않는다.
/// 키 원문은 여기에 적을 수 없다: `id`와 `secret` 없이 적은 접속 정보는 키 없이 저장되고, 키는 접속 정보 창에서 적는다.
pub fn write_text_at(path: &Path, text: &str, base: &str) -> Result<Vec<ConnInfo>, String> {
    let edited: EditedVault = serde_json::from_str(text.strip_prefix(BOM).unwrap_or(text)).map_err(|e| format!("JSON을 읽을 수 없습니다: {}", json_problem(&e)))?;
    if edited.connections.len() > MAX_CONNECTIONS {
        return Err(format!("접속 정보는 {MAX_CONNECTIONS}개까지 저장합니다."));
    }
    // 예전 판(1)의 `region`은 앱이 정해 적어 두던 값이고 지금 판에서는 사용자가 적은 값이다. 어느 쪽으로 읽을지 짐작하지 않고 묻는다.
    if edited.version.is_some_and(|version| version != VERSION) {
        return Err(format!(
            "version이 {VERSION}가 아닙니다. 이전 버전의 파일이면 version을 {VERSION}로 바꾸고, region은 직접 정한 값만 남겨 주세요(비우면 자동)."
        ));
    }

    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if text_locked(path)?.text != base {
        return Err("그사이 접속 정보 파일이 바뀌었습니다. 이 창을 닫고 다시 열어 주세요.".into());
    }
    // 파일을 읽을 수 없으면(깨진 파일을 이 창에서 고치는 중) 있던 짝이 없는 것으로 보고 모두 확인한다.
    let known: HashMap<(String, String), bool> = load(path).map(|vault| vault.connections.into_iter().map(|c| ((c.id, c.secret.trim().to_string()), c.locked)).collect()).unwrap_or_default();
    let mut connections: Vec<Stored> = Vec::with_capacity(edited.connections.len());
    for (index, conn) in edited.connections.into_iter().enumerate() {
        let label = match conn.name.trim() {
            "" => format!("{}번째 접속 정보", index + 1),
            name => format!("{}번째 접속 정보(\"{name}\")", index + 1),
        };
        let stored = normalize(conn, &known).map_err(|why| format!("{label}: {why}"))?;
        if connections.iter().any(|other| other.id == stored.id) {
            return Err(format!("{label}: id \"{}\"가 다른 접속 정보와 겹칩니다.", stored.id));
        }
        connections.push(stored);
    }
    let vault = Vault { version: VERSION, connections };
    store(path, &vault)?;
    Ok(vault.connections.iter().map(ConnInfo::from).collect())
}

// ───────────────────────── 내보내기·가져오기 ─────────────────────────
// 다른 PC로 옮기거나 백업하려고 접속 정보를 내보내고 가져온다(`conn_io.rs`). 여기서는 키를 풀어 꺼내고(내보내기) 받은 키를 다시 암호화해 저장한다(가져오기).
// 꺼낸 키는 디스크에 그대로 쓰지 않는다: `conn_io`가 내보낼 때 무작위 암호화 토큰으로 암호화한다(파일과 토큰이 함께 있어야 열린다).

/// 내보내는 접속 정보의 S3 접속 정보 하나(키는 원문. 내보낼 때 암호화 토큰으로 통째로 암호화한다: conn_io.rs).
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlainConn {
    #[serde(default)]
    pub name: String,
    pub endpoint: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub region: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub bucket: String,
    #[serde(default = "yes")]
    pub path_style: bool,
    #[serde(default)]
    pub signature: String,
    #[serde(default)]
    pub insecure: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub access_key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub secret_key: String,
}

impl Drop for PlainConn {
    fn drop(&mut self) {
        self.access_key.zeroize();
        self.secret_key.zeroize();
    }
}

/// 저장해 둔 접속 정보를 내보낼 모양으로 꺼낸다(키는 풀어서). `unlock`은 잠금 비밀번호로 잠근 접속 정보의 번호 → 잠금 비밀번호다.
/// 잠금 비밀번호를 주지 않은 것과 풀 수 없는 것(다른 Windows 계정에서 저장한 것)은 키 없이 내보내고 이름을 함께 돌려준다.
/// 준 잠금 비밀번호가 틀리면 내보내지 않는다(잘못 친 것을 모르고 키 없는 파일을 만들지 않게).
pub fn export_at(path: &Path, unlock: &HashMap<String, String>) -> Result<(Vec<PlainConn>, Vec<String>), String> {
    let connections = {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        load(path)?.connections
    };
    let mut out = Vec::with_capacity(connections.len());
    let mut missing = Vec::new();
    for stored in connections {
        let given = unlock.get(&stored.id).map(String::as_str).filter(|p| !p.is_empty());
        let keys = if stored.secret.trim().is_empty() || (stored.locked && given.is_none()) {
            None
        } else {
            match open(&stored.id, &stored.secret, given) {
                Ok(keys) => Some(keys),
                Err(why) if stored.locked && why.contains("맞지 않습니다") => return Err(format!("\"{}\": {why}", stored.name)),
                Err(_) => None,
            }
        };
        if keys.is_none() {
            missing.push(stored.name.clone());
        }
        let (access_key, secret_key) = keys.as_ref().map(|k| (k.access.clone(), k.secret.clone())).unwrap_or_default();
        out.push(PlainConn {
            name: stored.name.clone(),
            endpoint: stored.endpoint.clone(),
            region: stored.region.clone(),
            bucket: stored.bucket.clone(),
            path_style: stored.path_style,
            signature: stored.signature.clone(),
            insecure: stored.insecure,
            access_key,
            secret_key,
        });
    }
    Ok((out, missing))
}

/// 가져올 접속 정보 하나를 다듬은 것.
struct Checked {
    name: String,
    endpoint: String,
    region: String,
    bucket: String,
    path_style: bool,
    signature: String,
    insecure: bool,
}

fn checked(list: &[PlainConn]) -> Result<Vec<Checked>, String> {
    let mut out = Vec::with_capacity(list.len());
    for (index, conn) in list.iter().enumerate() {
        let at = |why: String| format!("S3 {}번째 접속 정보: {why}", index + 1);
        let endpoint = Endpoint::parse(&conn.endpoint, conn.path_style).map_err(at)?;
        let region = check_region(&conn.region).map_err(at)?;
        let bucket = check_bucket(&conn.bucket).map_err(at)?;
        let signature = match conn.signature.trim().to_ascii_lowercase().as_str() {
            "" | "v4" => "v4",
            "v2" => "v2",
            other => return Err(at(format!("signature는 \"v4\"나 \"v2\"여야 합니다(\"{other}\"는 알 수 없는 값입니다)."))),
        };
        if conn.access_key.trim().is_empty() != conn.secret_key.trim().is_empty() {
            return Err(at("access_key와 secret_key는 둘 다 적거나 둘 다 뺍니다.".into()));
        }
        let name = match conn.name.trim() {
            "" => endpoint.host.clone(),
            name => name.chars().take(80).collect(),
        };
        out.push(Checked { name, endpoint: endpoint.display(), region, bucket, path_style: conn.path_style, signature: signature.into(), insecure: conn.insecure });
    }
    Ok(out)
}

/// 이미 있는 접속 정보 가운데 가져올 것과 같은 것: 이름과 주소가 같은 것.
fn same_conn(stored: &Stored, conn: &Checked) -> bool {
    stored.name == conn.name && stored.endpoint == conn.endpoint
}

/// 저장해 둔 비밀(키·비밀번호)과 가져올 비밀의 사이. 뒤의 것일수록 먼저 짝짓는다.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum SecretTie {
    /// 다르다(또는 같은지 알 수 없다): 고치면 있던 것이 사라진다.
    Differs,
    /// 한쪽에 없다(이 Windows 계정으로 풀 수 없는 것도 없는 것으로 본다): 고쳐도 잃는 것이 없다.
    Absent,
    Same,
}

pub(crate) fn secret_tie(held: Option<&str>, given: &str) -> SecretTie {
    match held.filter(|held| !held.is_empty() && !given.is_empty()) {
        None => SecretTie::Absent,
        Some(held) if held == given => SecretTie::Same,
        Some(_) => SecretTie::Differs,
    }
}

/// 가져올 줄마다 고칠 줄(가져오기 전부터 있던 줄의 번호)을 정한다. None이면 새로 더한다. 접속 정보 네 종류가 같이 쓴다.
/// `tie(있던 줄, 가져올 줄)`은 둘의 이름·주소가 같으면 (틀림없는 짝인지, 얼마나 꼭 맞는지)를 준다.
///
/// - 있던 줄은 한 번만 짝짓고 이번에 더한 줄과는 짝짓지 않는다: 이름과 주소가 같고 키만 다른 줄들이 한 줄로 합쳐지면 키를 잃는다.
/// - 꼭 맞는 것부터 짝짓는다: 순서가 바뀐 채 가져와도 키가 뒤바뀌지 않는다.
/// - 틀림없는 짝이 아니면(키가 바뀐 것) 양쪽에 하나뿐일 때만 짝짓는다. 여럿이면 어느 줄이 바뀐 것인지 알 수 없어 더한다.
pub(crate) fn pair_rows<R: Ord>(existing: usize, incoming: usize, tie: impl Fn(usize, usize) -> Option<(bool, R)>) -> Vec<Option<usize>> {
    let mut ties = Vec::new();
    let (mut olds, mut news) = (vec![0usize; existing], vec![0usize; incoming]);
    for new in 0..incoming {
        for old in 0..existing {
            if let Some(tie) = tie(old, new) {
                ties.push((tie, old, new));
                olds[old] += 1;
                news[new] += 1;
            }
        }
    }
    // 똑같이 맞는 것끼리는 적힌 순서대로 짝짓는다(순서를 지키는 정렬이다).
    ties.sort_by(|a, b| b.0.cmp(&a.0));
    let mut used = vec![false; existing];
    let mut pairs = vec![None; incoming];
    for ((certain, _), old, new) in ties {
        if !used[old] && pairs[new].is_none() && (certain || (olds[old] == 1 && news[new] == 1)) {
            used[old] = true;
            pairs[new] = Some(old);
        }
    }
    pairs
}

/// 가져올 것마다 고칠 줄(`pair_rows`). 미리 보기와 가져오기가 함께 쓴다.
/// 이름과 주소가 같아도 키가 다르면 다른 계정이라 액세스 키를 견준다. 잠금 비밀번호로 잠근 키는 견줄 수 없어 다른 것으로 본다.
fn pairs(existing: &[Stored], rows: &[Checked], list: &[PlainConn]) -> Vec<Option<usize>> {
    let held: Vec<Option<Keys>> = existing
        .iter()
        .map(|stored| {
            let wanted = !stored.locked && rows.iter().any(|conn| same_conn(stored, conn));
            wanted.then(|| open(&stored.id, &stored.secret, None).ok()).flatten()
        })
        .collect();
    pair_rows(existing.len(), rows.len(), |old, new| {
        let (stored, conn, access) = (&existing[old], &rows[new], list[new].access_key.trim());
        let tie = if stored.locked && !access.is_empty() { SecretTie::Differs } else { secret_tie(held[old].as_ref().map(|keys| keys.access.as_str()), access) };
        same_conn(stored, conn).then_some((tie != SecretTie::Differs, (tie, stored.bucket == conn.bucket, stored.region == conn.region)))
    })
}

/// 가져올 접속 정보 하나를 미리 본 것.
#[derive(Debug, Serialize)]
pub struct ConnPreview {
    pub name: String,
    pub endpoint: String,
    pub keys: bool,
    /// 이미 있는 접속 정보를 고치게 되는지(`pairs`).
    pub replaces: bool,
    /// 잠금 비밀번호로 잠가 둔 것을 키가 든 줄로 덮어써, 잠금 비밀번호가 풀리게 되는지.
    pub unlocks: bool,
    /// 서버 인증서를 확인하지 않는 설정인지.
    pub insecure: bool,
}

pub fn preview_at(path: &Path, list: &[PlainConn]) -> Result<Vec<ConnPreview>, String> {
    let rows = checked(list)?;
    let existing = {
        let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        load(path)?.connections
    };
    let pairs = pairs(&existing, &rows, list);
    Ok(rows
        .into_iter()
        .zip(list)
        .zip(pairs)
        .map(|((conn, plain), at)| {
            let keys = !plain.access_key.trim().is_empty();
            let old = at.map(|at| &existing[at]);
            ConnPreview {
                replaces: old.is_some(),
                unlocks: keys && old.is_some_and(|old| old.locked),
                insecure: conn.insecure,
                keys,
                name: conn.name,
                endpoint: conn.endpoint,
            }
        })
        .collect())
}

/// 미리 확인만 한다(가져오기 전에 줄을 모두 확인해, 일부만 들어가는 일이 없게).
pub fn validate(list: &[PlainConn]) -> Result<(), String> {
    checked(list).map(drop)
}

/// 가져온다: 짝이 되는 접속 정보가 있으면(`pairs`) 그것을 고치고, 없으면 더한다. 키가 든 것은 이 Windows 계정으로 다시 암호화한다
/// (잠금 비밀번호는 걸지 않는다: 필요하면 접속 정보 편집 창에서 키를 다시 적으며 정한다). 키가 없는 것은 있던 키를 그대로 둔다.
/// (더한 수, 고친 수)를 돌려준다.
pub fn import_at(path: &Path, list: &[PlainConn]) -> Result<(usize, usize), String> {
    let rows = checked(list)?;
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut vault = load(path)?;
    let (mut added, mut replaced) = (0, 0);
    let pairs = pairs(&vault.connections, &rows, list);
    for ((conn, plain), at) in rows.into_iter().zip(list).zip(pairs) {
        let keys = (!plain.access_key.trim().is_empty()).then(|| Keys { access: plain.access_key.trim().to_string(), secret: plain.secret_key.trim().to_string() });
        let id = match at {
            Some(at) => vault.connections[at].id.clone(),
            None => new_id()?,
        };
        let (secret, locked) = match (&keys, at) {
            (Some(keys), _) => (seal(&id, keys, None)?, false),
            (None, Some(at)) => (vault.connections[at].secret.clone(), vault.connections[at].locked),
            (None, None) => (String::new(), false),
        };
        let stored = Stored { id, name: conn.name, endpoint: conn.endpoint, region: conn.region, bucket: conn.bucket, path_style: conn.path_style, signature: conn.signature, insecure: conn.insecure, locked, secret };
        match at {
            Some(at) => {
                vault.connections[at] = stored;
                replaced += 1;
            }
            None => {
                if vault.connections.len() >= MAX_CONNECTIONS {
                    return Err(format!("S3 접속 정보는 {MAX_CONNECTIONS}개까지 저장합니다. 지금 {}개가 있어 더 가져올 수 없습니다.", vault.connections.len()));
                }
                vault.connections.push(stored);
                added += 1;
            }
        }
    }
    vault.version = VERSION;
    store(path, &vault)?;
    Ok((added, replaced))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_file(name: &str) -> PathBuf {
        let dir = std::env::current_exe().unwrap().parent().unwrap().join("test-files").join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("connections.json")
    }

    fn input(access: &str, secret: &str, password: &str) -> ConnInput {
        ConnInput {
            id: None, name: " 사내 저장소 ".into(), endpoint: "http://10.0.0.5:9000/".into(), region: String::new(), bucket: String::new(), path_style: true,
            signature: "V4".into(), insecure: false,
            access: access.into(), secret: secret.into(), password: password.into(),
        }
    }

    #[test]
    fn 키는_파일에_그대로_적히지_않고_다시_풀린다() {
        let path = test_file("s3-vault-plain");
        let saved = save_at(&path, &input(" AKIDEXAMPLE-TOKEN \n", "s3cr3t/토큰+값==", "")).unwrap();
        assert_eq!(saved.name, "사내 저장소");
        assert_eq!(saved.endpoint, "http://10.0.0.5:9000");
        assert_eq!((saved.region.as_str(), saved.region_used.as_str()), ("", "us-east-1"));
        assert!(!saved.locked && saved.has_keys);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("AKIDEXAMPLE") && !text.contains("s3cr3t"), "키가 파일에 그대로 적혔다");
        let opened = open_at(&path, &saved.id, None).unwrap();
        assert_eq!((opened.keys.access.as_str(), opened.keys.secret.as_str()), ("AKIDEXAMPLE-TOKEN", "s3cr3t/토큰+값=="));
        assert_eq!(list_at(&path).unwrap(), vec![saved]);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn 잠금_암호로_잠근_키는_암호가_맞아야_풀린다() {
        let path = test_file("s3-vault-locked");
        let saved = save_at(&path, &input("access", "secret", "여는 암호 12")).unwrap();
        // 짧은 잠금 암호는 받지 않는다.
        assert!(save_at(&path, &input("access", "secret", "1234567")).unwrap_err().contains("8자"));
        assert!(saved.locked);
        assert_eq!(open_at(&path, &saved.id, Some("여는 암호 12")).unwrap().keys.secret, "secret");
        assert!(open_at(&path, &saved.id, Some("틀린 암호")).err().unwrap().contains("맞지 않습니다"));
        assert!(open_at(&path, &saved.id, None).err().unwrap().contains("필요합니다"));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn 다른_접속_정보의_덩어리를_옮겨_붙이면_풀리지_않는다() {
        let path = test_file("s3-vault-swap");
        let a = save_at(&path, &input("a-access", "a-secret", "")).unwrap();
        let b = save_at(&path, &input("b-access", "b-secret", "")).unwrap();
        let mut vault = load(&path).unwrap();
        let from_a = vault.connections[0].secret.clone();
        vault.connections[1].secret = from_a;
        store(&path, &vault).unwrap();
        assert_eq!(open_at(&path, &a.id, None).unwrap().keys.access, "a-access");
        assert!(open_at(&path, &b.id, None).is_err());
        // 손상된 덩어리도 까닭을 알리고 끝난다.
        vault.connections[1].secret = "AAAA".into();
        store(&path, &vault).unwrap();
        assert!(open_at(&path, &b.id, None).err().unwrap().contains("손상"));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn 고칠_때_키를_비워_두면_저장해_둔_키를_그대로_둔다() {
        let path = test_file("s3-vault-edit");
        let saved = save_at(&path, &input("access", "secret", "pw-12345")).unwrap();
        let mut edit = input("", "", "");
        edit.id = Some(saved.id.clone());
        edit.name = "새 이름".into();
        edit.endpoint = "https://s3.example.com".into();
        edit.signature = "v2".into();
        let edited = save_at(&path, &edit).unwrap();
        assert_eq!((edited.id.as_str(), edited.name.as_str(), edited.endpoint.as_str(), edited.signature.as_str()), (saved.id.as_str(), "새 이름", "https://s3.example.com", "v2"));
        assert!(edited.locked);
        assert_eq!(open_at(&path, &saved.id, Some("pw-12345")).unwrap().keys.access, "access");
        assert_eq!(list_at(&path).unwrap().len(), 1);

        // 키 없이 잠금 암호만 바꿀 수는 없다. 키를 한쪽만 적어도 안 된다. 새 접속 정보는 키가 있어야 한다.
        let mut only_password = input("", "", "new");
        only_password.id = Some(saved.id.clone());
        assert!(save_at(&path, &only_password).is_err());
        assert!(save_at(&path, &input("access", "", "")).is_err());
        assert!(save_at(&path, &input("", "", "")).is_err());
        // 키를 다시 적으면 잠금을 풀 수 있다.
        let mut unlock = input("access2", "secret2", "");
        unlock.id = Some(saved.id.clone());
        assert!(!save_at(&path, &unlock).unwrap().locked);
        assert_eq!(open_at(&path, &saved.id, None).unwrap().keys.access, "access2");

        remove_at(&path, &saved.id).unwrap();
        assert!(list_at(&path).unwrap().is_empty());
        assert!(open_at(&path, &saved.id, None).is_err());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn 지역을_비우면_주소에_맞춰_정한다() {
        assert_eq!(default_region("kr.ncloudstorage.com"), "kr");
        assert_eq!(default_region("kr-private.ncloudstorage.com"), "kr");
        assert_eq!(default_region("kr.ncloudstorage.com:443"), "kr");
        assert_eq!(default_region("kr.object.ncloudstorage.com"), "kr-standard");
        assert_eq!(default_region("kr.object.private.ncloudstorage.com"), "kr-standard");
        assert_eq!(default_region("my-bucket.kr.object.ncloudstorage.com"), "kr-standard");
        assert_eq!(default_region("sg.object.ncloudstorage.com"), "sg-standard");
        assert_eq!(default_region("de.object.ncloudstorage.com"), "de-standard");
        assert_eq!(default_region("jp.object.ncpstorage.com"), "jp-standard");
        assert_eq!(default_region("KR.NcloudStorage.com"), "kr");
        assert_eq!(default_region("10.0.0.5:9000"), "us-east-1");
        assert_eq!(default_region("s3.example.com"), "us-east-1");
        let path = test_file("s3-vault-region");
        let mut ncloud = input("a", "b", "");
        ncloud.endpoint = "https://kr.ncloudstorage.com".into();
        let saved = save_at(&path, &ncloud).unwrap();
        assert_eq!((saved.region.as_str(), saved.region_used.as_str()), ("", "kr"));
        assert_eq!(open_at(&path, &saved.id, None).unwrap().region, "kr");
        // 정한 지역은 파일에 적지 않는다(정하는 법이 바뀌면 따라가게).
        assert!(std::fs::read_to_string(&path).unwrap().contains(r#""region": """#));
        // 주소를 바꿔 저장하면 지역도 그 주소에 맞춰 다시 정한다.
        ncloud.id = Some(saved.id.clone());
        ncloud.endpoint = "https://kr.object.ncloudstorage.com".into();
        (ncloud.access, ncloud.secret) = (String::new(), String::new());
        assert_eq!(save_at(&path, &ncloud).unwrap().region_used, "kr-standard");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn 지역을_적으면_주소와_따로_그_지역을_쓴다() {
        let path = test_file("s3-vault-region-set");
        let mut conn = input("a", "b", "");
        conn.endpoint = "https://storage.example.com".into();
        conn.region = " kr-standard ".into();
        let saved = save_at(&path, &conn).unwrap();
        assert_eq!((saved.region.as_str(), saved.region_used.as_str()), ("kr-standard", "kr-standard"));
        assert_eq!(open_at(&path, &saved.id, None).unwrap().region, "kr-standard");
        assert_eq!(list_at(&path).unwrap()[0].region, "kr-standard");
        // 주소에서 정해지는 지역이 있어도(Ncloud Storage) 적은 것이 앞선다.
        conn.id = Some(saved.id.clone());
        conn.endpoint = "https://kr.ncloudstorage.com".into();
        conn.region = "other-1".into();
        (conn.access, conn.secret) = (String::new(), String::new());
        assert_eq!(save_at(&path, &conn).unwrap().region_used, "other-1");
        // 다시 비우면 주소로 돌아간다.
        conn.region = String::new();
        let cleared = save_at(&path, &conn).unwrap();
        assert_eq!((cleared.region.as_str(), cleared.region_used.as_str()), ("", "kr"));
        // 서명의 범위를 깨는 글자는 받지 않는다.
        let long = "a".repeat(65);
        for bad in ["kr/s3", "k r", "한국", long.as_str()] {
            conn.region = bad.to_string();
            assert!(save_at(&path, &conn).unwrap_err().contains("리전 이름"), "{bad}");
        }
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn 들어갈_버킷은_이름만_다듬어_둔다() {
        assert_eq!(check_bucket("").unwrap(), "");
        assert_eq!(check_bucket(" my-bucket ").unwrap(), "my-bucket");
        assert_eq!(check_bucket("S3://My_Bucket.1/").unwrap(), "My_Bucket.1");
        assert_eq!(check_bucket("s3://").unwrap(), "");
        // 요청의 주소를 만드는 쪽이 받지 않는 이름은 여기서도 받지 않는다(저장해 두어도 접속할 때마다 거절된다).
        for bad in ["a/b", "s3://a/b/", "a b", "a\\b", "a\tb", "한글버킷", "a?b", "a@host", "a#b", "a%2Fb"] {
            assert!(check_bucket(bad).unwrap_err().contains("버킷 이름만"), "{bad}");
        }
        let path = test_file("s3-vault-bucket");
        let mut conn = input("a", "b", "");
        conn.bucket = "s3://logs/".into();
        let saved = save_at(&path, &conn).unwrap();
        assert_eq!(saved.bucket, "logs");
        assert_eq!(open_at(&path, &saved.id, None).unwrap().info.bucket, "logs");
        assert_eq!(draft_at(&path, &conn, None).ok().unwrap().info.bucket, "logs");
        // 비우면 다시 버킷 목록을 연다. 폴더까지 적으면 받지 않는다.
        conn.id = Some(saved.id.clone());
        conn.bucket = String::new();
        (conn.access, conn.secret) = (String::new(), String::new());
        assert_eq!(save_at(&path, &conn).unwrap().bucket, "");
        conn.bucket = "logs/app".into();
        assert!(save_at(&path, &conn).unwrap_err().contains("버킷 이름만"));
        // 설정 JSON으로도 적는다.
        let base = text_at(&path).unwrap().text;
        let edited = write_text_at(&path, &base.replace(r#""bucket": """#, r#""bucket": "media/""#), &base).unwrap();
        assert_eq!(edited[0].bucket, "media");
        let base = text_at(&path).unwrap().text;
        assert!(write_text_at(&path, &base.replace(r#""bucket": "media""#, r#""bucket": "media/x""#), &base).unwrap_err().contains("버킷 이름만"));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn 예전_판이_적어_둔_지역은_버린다() {
        // 0.24까지는 앱이 주소를 보고 정한 지역을 파일에 적어 두었다(판 1). 사용자가 적은 값이 아니므로 읽을 때 버린다.
        let path = test_file("s3-vault-region-old");
        let saved = save_at(&path, &input("a", "b", "")).unwrap();
        let text = std::fs::read_to_string(&path).unwrap().replace(r#""version": 2"#, r#""version": 1"#).replace(r#""region": """#, r#""region": "zz""#);
        assert!(text.contains(r#""version": 1"#) && text.contains(r#""region": "zz""#));
        std::fs::write(&path, &text).unwrap();
        assert_eq!(list_at(&path).unwrap()[0].region, "");
        assert_eq!(open_at(&path, &saved.id, None).unwrap().region, "us-east-1");
        // 고칠 글에도 지금 판의 모양으로 보인다.
        let shown = text_at(&path).unwrap();
        assert!(shown.problem.is_empty() && shown.text.contains(r#""version": 2"#) && shown.text.contains(r#""region": """#));
        // 다시 저장하면 지금 판으로 적힌다. 예전 판이 적던 칸(처음 열 곳)이 든 요청도 읽힌다(모르는 칸은 버린다).
        let old: ConnInput = serde_json::from_str(r#"{"name":"x","endpoint":"http://h","start":"s3://b/","access":"a","secret":"b"}"#).unwrap();
        save_at(&path, &old).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        // (암호문은 무작위 Base64라 "zz"만 찾으면 우연히 걸린다: 지역 칸을 본다.)
        assert!(text.contains(r#""version": 2"#) && !text.contains(r#""region": "zz""#));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn 적은_그대로_저장하지_않고_접속에_쓸_것을_만든다() {
        let path = test_file("s3-vault-draft");
        // 새로 적는 중: 적은 키를 그대로 쓰고, 파일은 만들지 않는다.
        let mut conn = input(" access ", "secret", "");
        conn.region = "kr-standard".into();
        let draft = draft_at(&path, &conn, None).unwrap();
        assert_eq!((draft.keys.access.as_str(), draft.region.as_str(), draft.endpoint.host.as_str()), ("access", "kr-standard", "10.0.0.5:9000"));
        assert!(!path.exists());
        assert!(draft_at(&path, &input("", "", ""), None).err().unwrap().contains("입력해 주세요"));
        assert!(draft_at(&path, &input("access", "", ""), None).err().unwrap().contains("둘 다"));
        // 고치는 중에 키를 비워 두면 저장해 둔 키를 푼다. 칸에 적은 주소·지역은 저장해 둔 것보다 앞선다.
        let saved = save_at(&path, &input("stored-access", "stored-secret", "잠금 암호 1234")).unwrap();
        let mut edit = input("", "", "");
        edit.id = Some(saved.id.clone());
        edit.endpoint = "https://kr.ncloudstorage.com".into();
        assert!(draft_at(&path, &edit, None).err().unwrap().contains("필요합니다"));
        assert!(draft_at(&path, &edit, Some("틀린 암호")).err().unwrap().contains("맞지 않습니다"));
        let draft = draft_at(&path, &edit, Some("잠금 암호 1234")).unwrap();
        assert_eq!((draft.keys.access.as_str(), draft.region.as_str(), draft.endpoint.host.as_str()), ("stored-access", "kr", "kr.ncloudstorage.com"));
        // 테스트는 저장해 둔 것을 바꾸지 않는다.
        assert_eq!(list_at(&path).unwrap(), vec![saved]);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn 설정_json을_고쳐_저장한다() {
        let path = test_file("s3-vault-text");
        // 파일이 없으면 빈 금고의 글을 준다.
        let empty = text_at(&path).unwrap();
        assert!(empty.problem.is_empty() && empty.text.contains(r#""connections": []"#));
        let a = save_at(&path, &input("a-access", "a-secret", "")).unwrap();
        let b = save_at(&path, &input("b-access", "b-secret", "잠금 암호 1234")).unwrap();
        let base = text_at(&path).unwrap().text;
        assert!(!base.contains("a-access") && !base.contains("a-secret"), "키가 고칠 글에 그대로 보인다");

        // 이름·주소·지역·옵션을 고치고 차례를 바꾼다. 키(id와 secret의 짝)는 그대로라 다시 풀린다.
        let mut value: serde_json::Value = serde_json::from_str(&base).unwrap();
        let list = value["connections"].as_array_mut().unwrap();
        list[0]["name"] = "고친 이름".into();
        list[0]["endpoint"] = "storage.example.com/".into();
        list[0]["region"] = "kr-standard".into();
        list[0]["signature"] = "V2".into();
        list[0]["path_style"] = false.into();
        // 잠갔는지는 암호화한 키에서 읽는다(글에 적은 값은 따르지 않는다).
        list[1]["locked"] = false.into();
        list.swap(0, 1);
        let edited = write_text_at(&path, &value.to_string(), &base).unwrap();
        assert_eq!(edited.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), vec![b.id.as_str(), a.id.as_str()]);
        assert!(edited[0].locked);
        assert_eq!((edited[1].name.as_str(), edited[1].endpoint.as_str(), edited[1].region.as_str(), edited[1].signature.as_str(), edited[1].path_style), ("고친 이름", "https://storage.example.com", "kr-standard", "v2", false));
        let opened = open_at(&path, &a.id, None).unwrap();
        assert_eq!((opened.keys.access.as_str(), opened.region.as_str()), ("a-access", "kr-standard"));
        assert_eq!(open_at(&path, &b.id, Some("잠금 암호 1234")).unwrap().keys.access, "b-access");

        // 고치기 시작한 뒤에 파일이 바뀌었으면 저장하지 않는다.
        assert!(write_text_at(&path, &base, &base).unwrap_err().contains("바뀌었습니다"));
        let base = text_at(&path).unwrap().text;
        let write = |change: &dyn Fn(&mut serde_json::Value)| {
            let mut value: serde_json::Value = serde_json::from_str(&base).unwrap();
            change(&mut value);
            write_text_at(&path, &serde_json::to_string_pretty(&value).unwrap(), &base)
        };
        // 읽을 수 없는 글, 모르는 칸, 틀린 값은 까닭을 알리고 저장하지 않는다.
        assert!(write_text_at(&path, "{ 깨진 글", &base).unwrap_err().contains("1번째 줄"));
        assert!(write(&|v| v["connections"][0]["regoin"] = "kr".into()).unwrap_err().contains("알 수 없는 필드입니다: \"regoin\""));
        assert!(write(&|v| v["connections"][0]["path_style"] = "yes".into()).unwrap_err().contains("값의 형식"));
        assert!(write(&|v| v["connections"][1]["endpoint"] = "ftp://x".into()).unwrap_err().contains("2번째 접속 정보(\"고친 이름\")"));
        assert!(write(&|v| v["connections"][1]["region"] = "a/b".into()).unwrap_err().contains("리전 이름"));
        assert!(write(&|v| v["connections"][1]["signature"] = "v5".into()).unwrap_err().contains("signature"));
        assert!(write(&|v| { v["connections"][1].as_object_mut().unwrap().remove("endpoint"); }).unwrap_err().contains("\"endpoint\" 필드가 없습니다"));
        // id와 secret은 짝이다: id를 바꾸거나, 다른 접속 정보의 secret을 옮겨 붙이거나, 키 원문을 적으면 받지 않는다.
        assert!(write(&|v| v["connections"][1]["id"] = "c0000000000000000".into()).unwrap_err().contains("짝이 맞지 않습니다"));
        assert!(write(&|v| { let other = v["connections"][0]["secret"].clone(); v["connections"][1]["secret"] = other; }).unwrap_err().contains("짝이 맞지 않습니다"));
        assert!(write(&|v| v["connections"][1]["secret"] = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into()).unwrap_err().contains("키 원문은 여기에 입력할 수 없습니다"));
        assert!(write(&|v| v["connections"][1]["id"] = "".into()).unwrap_err().contains("id가 없습니다"));
        assert!(write(&|v| { let id = v["connections"][0]["id"].clone(); v["connections"][1]["id"] = id; v["connections"][1]["secret"] = "".into(); }).unwrap_err().contains("겹칩니다"));
        assert_eq!(text_at(&path).unwrap().text, base, "거절한 글이 파일을 바꿨다");

        // 접속 정보를 빼거나(키도 함께 사라진다), id와 secret 없이 새로 더할 수 있다: 새것은 키 없이 저장되고 번호를 받는다.
        let added = write(&|v| {
            let list = v["connections"].as_array_mut().unwrap();
            list.remove(0);
            list.push(serde_json::json!({ "endpoint": "https://kr.ncloudstorage.com", "region": "kr" }));
            v.as_object_mut().unwrap().remove("version");
        })
        .unwrap();
        assert_eq!(added.len(), 2);
        assert_eq!((added[0].id.as_str(), added[0].region.as_str()), (a.id.as_str(), "kr-standard"));
        assert_eq!((added[1].name.as_str(), added[1].region.as_str(), added[1].has_keys, added[1].locked), ("kr.ncloudstorage.com", "kr", false, false));
        assert!(added[1].id.starts_with('c') && added[1].id != a.id);
        assert!(open_at(&path, &added[1].id, None).err().unwrap().contains("저장해 둔 키가 없습니다"));
        // 키 없는 접속 정보는 접속 정보 창에서 키를 적어 채운다.
        let mut fill = input("new-access", "new-secret", "");
        fill.id = Some(added[1].id.clone());
        fill.endpoint = "https://kr.ncloudstorage.com".into();
        assert!(save_at(&path, &fill).unwrap().has_keys);
        assert_eq!(open_at(&path, &added[1].id, None).unwrap().keys.access, "new-access");

        // 다른 판이라고 적힌 글은 받지 않는다(예전 판의 지역은 앱이 정해 적어 두던 값이라, 어느 쪽으로 읽을지 짐작하지 않는다).
        let base = text_at(&path).unwrap().text;
        for other in ["1", "3"] {
            assert!(write_text_at(&path, &base.replace(r#""version": 2"#, &format!(r#""version": {other}"#)), &base).unwrap_err().contains("version이 2가 아닙니다"));
        }
        // connections를 빠뜨린 글을 "접속 정보 없음"으로 읽어 모두 지우지 않는다. 일부러 비운 목록은 받는다.
        for missing in ["{}", r#"{"version": 2}"#] {
            assert!(write_text_at(&path, missing, &base).unwrap_err().contains(r#""connections" 필드가 없습니다"#), "{missing}");
        }
        assert_eq!(text_at(&path).unwrap().text, base);
        // 앞에 BOM이 붙은 글도 읽는다.
        assert_eq!(write_text_at(&path, &format!("{BOM}{base}"), &base).unwrap().len(), 2);
        let base = text_at(&path).unwrap().text;
        assert!(write_text_at(&path, r#"{"connections": []}"#, &base).unwrap().is_empty());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn 깨진_금고_파일은_설정_json으로_고칠_수_있다() {
        let path = test_file("s3-vault-text-broken");
        let saved = save_at(&path, &input("a-access", "a-secret", "")).unwrap();
        let good = std::fs::read_to_string(&path).unwrap();
        // 쉼표 하나가 빠진 파일: 읽을 수 없는 까닭과 함께 든 그대로 보여 준다.
        let broken = good.replace("\"name\": \"사내 저장소\",", "\"name\": \"사내 저장소\"");
        assert_ne!(broken, good);
        std::fs::write(&path, &broken).unwrap();
        let shown = text_at(&path).unwrap();
        assert_eq!(shown.text, broken);
        assert!(shown.problem.contains("번째 줄"), "{}", shown.problem);
        // 고쳐서 저장하면 다시 읽히고, 키도 그대로 풀린다(파일에 있던 짝을 알 수 없으므로 풀리는지 확인하고 받는다).
        let fixed = write_text_at(&path, &good, &shown.text).unwrap();
        assert_eq!(fixed, vec![saved.clone()]);
        assert_eq!(open_at(&path, &saved.id, None).unwrap().keys.access, "a-access");

        // 앞에 BOM이 붙은 파일(메모장·PowerShell로 저장한 것)도 읽히고, 고칠 글에는 BOM이 보이지 않는다.
        std::fs::write(&path, format!("{BOM}{good}")).unwrap();
        assert_eq!(list_at(&path).unwrap(), vec![saved.clone()]);
        assert!(text_at(&path).unwrap().text.starts_with('{'));
        std::fs::write(&path, format!("{BOM}{broken}")).unwrap();
        assert_eq!(text_at(&path).unwrap().text, broken);

        // 파일에 있던 그대로인 짝은 들여다보지 않는다: 망가진 덩어리가 든 접속 정보가 있어도 다른 것을 고쳐 저장할 수 있다.
        std::fs::write(&path, &good).unwrap();
        let other = save_at(&path, &input("b-access", "b-secret", "")).unwrap();
        let mut vault = load(&path).unwrap();
        vault.connections[0].secret = "AAAA".into();
        vault.connections[0].locked = true;
        store(&path, &vault).unwrap();
        let base = text_at(&path).unwrap().text;
        let edited = write_text_at(&path, &base.replace(r#""name": "사내 저장소""#, r#""name": "새 이름""#), &base).unwrap();
        assert_eq!(edited.iter().map(|c| (c.name.as_str(), c.locked)).collect::<Vec<_>>(), vec![("새 이름", true), ("새 이름", false)]);
        assert_eq!(open_at(&path, &other.id, None).unwrap().keys.access, "b-access");
        // 그 망가진 덩어리를 다른 번호로 옮기면(새 짝) 받지 않는다.
        let base = text_at(&path).unwrap().text;
        assert!(write_text_at(&path, &base.replace(&saved.id, "cffffffffffffffff"), &base).is_err());

        // 파일을 열 수 없으면(여기서는 그 자리가 폴더) 고칠 글을 주지 않고, 저장도 하지 않는다.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(text_at(&path).unwrap_err().contains("읽을 수 없습니다"));
        assert!(write_text_at(&path, r#"{"connections": []}"#, "").unwrap_err().contains("읽을 수 없습니다"));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn 깨진_금고_파일은_덮어쓰지_않는다() {
        let path = test_file("s3-vault-broken");
        std::fs::write(&path, "{ 깨진 파일").unwrap();
        assert!(list_at(&path).is_err());
        assert!(save_at(&path, &input("a", "b", "")).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ 깨진 파일");
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn 내보내면_키를_풀고_가져오면_다시_암호화한다() {
        let path = test_file("s3-vault-export");
        let plain = save_at(&path, &input("a-access", "a-secret", "")).unwrap();
        let mut locked_input = input("b-access", "b-secret", "잠금 비밀번호 1");
        locked_input.name = "잠근 것".into();
        let locked = save_at(&path, &locked_input).unwrap();

        // 잠금 비밀번호를 주지 않은 것은 키 없이 내보내고 알린다. 틀린 잠금 비밀번호면 내보내지 않는다.
        let (out, missing) = export_at(&path, &HashMap::new()).unwrap();
        assert_eq!(out.iter().map(|c| (c.name.as_str(), c.access_key.as_str(), c.secret_key.as_str())).collect::<Vec<_>>(), vec![("사내 저장소", "a-access", "a-secret"), ("잠근 것", "", "")]);
        assert_eq!(missing, vec!["잠근 것".to_string()]);
        assert!(export_at(&path, &HashMap::from([(locked.id.clone(), "틀림".to_string())])).err().unwrap().contains("맞지 않습니다"));
        let (out, missing) = export_at(&path, &HashMap::from([(locked.id.clone(), "잠금 비밀번호 1".to_string())])).unwrap();
        assert!(missing.is_empty());
        assert_eq!(out[1].secret_key, "b-secret");
        // 같은 곳에 다시 가져오면 잠금 비밀번호로 잠가 둔 것이 풀린다는 것을 미리 보기에 알린다.
        let again = preview_at(&path, &out).unwrap();
        assert_eq!(again.iter().map(|p| (p.replaces, p.unlocks, p.insecure)).collect::<Vec<_>>(), vec![(true, false, false), (true, true, false)]);

        // 다른 곳(빈 금고)에 가져오면 키가 다시 암호화되어 들어간다.
        let other = test_file("s3-vault-import");
        let preview = preview_at(&other, &out).unwrap();
        assert!(preview.iter().all(|p| p.keys && !p.replaces));
        assert_eq!(import_at(&other, &out).unwrap(), (2, 0));
        let text = std::fs::read_to_string(&other).unwrap();
        assert!(!text.contains("b-secret"), "키가 파일에 그대로 적혔다");
        let imported = list_at(&other).unwrap();
        assert!(imported.iter().all(|c| !c.locked && c.has_keys));
        assert_eq!(open_at(&other, &imported[1].id, None).unwrap().keys.secret, "b-secret");

        // 같은 이름·주소를 다시 가져오면 고친다. 키가 없는 줄은 있던 키를 둔다.
        let mut again = out.clone();
        again[0].access_key.clear();
        again[0].secret_key.clear();
        again[1].bucket = "logs".into();
        assert!(preview_at(&other, &again).unwrap().iter().all(|p| p.replaces));
        assert_eq!(import_at(&other, &again).unwrap(), (0, 2));
        let imported = list_at(&other).unwrap();
        assert_eq!((imported.len(), imported[1].bucket.as_str()), (2, "logs"));
        assert_eq!(open_at(&other, &imported[0].id, None).unwrap().keys.access, "a-access");
        let _ = plain;

        // 잘못된 줄이 있으면 아무것도 가져오지 않는다.
        let mut bad = out.clone();
        bad[1].secret_key.clear();
        assert!(import_at(&other, &bad).unwrap_err().contains("2번째"));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
        std::fs::remove_dir_all(other.parent().unwrap()).unwrap();
    }

    #[test]
    fn 이름과_주소가_같고_키만_다른_것은_가져와도_합쳐지지_않는다() {
        let unnamed = |access: &str, password: &str| {
            let mut conn = input(access, &format!("{access}-secret"), password);
            conn.name = String::new();
            conn
        };
        let keys = |path: &Path| -> Vec<(String, String)> {
            list_at(path).unwrap().into_iter().map(|c| { let keys = open_at(path, &c.id, None).unwrap().keys.clone(); (c.id, keys.access.clone()) }).collect()
        };
        let replaces = |path: &Path, list: &[PlainConn]| preview_at(path, list).unwrap().iter().map(|p| p.replaces).collect::<Vec<_>>();
        let from = test_file("s3-vault-twins");
        save_at(&from, &unnamed("dev", "")).unwrap();
        save_at(&from, &unnamed("prod", "")).unwrap();
        let (list, _) = export_at(&from, &HashMap::new()).unwrap();
        let reversed: Vec<PlainConn> = list.iter().rev().cloned().collect();

        // 빈 금고: 둘 다 더한다.
        let to = test_file("s3-vault-twins-to");
        assert_eq!(replaces(&to, &list), [false, false]);
        assert_eq!(import_at(&to, &list).unwrap(), (2, 0));
        let before = keys(&to);
        assert_eq!(before.iter().map(|(_, access)| access.as_str()).collect::<Vec<_>>(), ["dev", "prod"]);
        // 되가져오면(순서가 바뀌었어도) 저마다 제 줄을 고친다.
        for list in [&list, &reversed] {
            assert_eq!(replaces(&to, list), [true, true]);
            assert_eq!(import_at(&to, list).unwrap(), (0, 2));
            assert_eq!(keys(&to), before);
        }
        // 하나만 있으면 키가 같은 줄만 고치고, 모르는 키는 더한다.
        remove_at(&to, &before[0].0).unwrap();
        assert_eq!(replaces(&to, &list), [false, true]);
        assert_eq!(import_at(&to, &list).unwrap(), (1, 1));
        assert_eq!(keys(&to).iter().map(|(_, access)| access.as_str()).collect::<Vec<_>>(), ["prod", "dev"]);
        let mut third = list[0].clone();
        third.access_key = "stage".into();
        assert_eq!(import_at(&to, &[third]).unwrap(), (1, 0));
        // 양쪽에 하나뿐이면 키를 바꾼 것으로 보고 고친다.
        let one = test_file("s3-vault-twins-one");
        save_at(&one, &unnamed("old", "")).unwrap();
        assert_eq!(import_at(&one, &list[..1]).unwrap(), (0, 1));
        assert_eq!(keys(&one)[0].1, "dev");
        // 잠금 비밀번호로 잠근 키는 같은지 알 수 없다: 여럿이면 덮어쓰지 않고 더한다.
        let locked = save_at(&one, &unnamed("hidden", "잠금 비밀번호 1")).unwrap();
        assert_eq!(import_at(&one, &list).unwrap(), (1, 1));
        assert_eq!(open_at(&one, &locked.id, Some("잠금 비밀번호 1")).unwrap().keys.access, "hidden");
        for path in [&from, &to, &one] {
            std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
        }
    }
}
