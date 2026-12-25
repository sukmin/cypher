//! 접속 정보 내보내기·가져오기: S3 접속 정보, SSH 서버, DB 접속 정보, OpenSearch 접속 정보를 다른 PC로 옮긴다.
//!
//! 종류마다 따로 내보내고 따로 가져온다(사용자가 정한 방식: 한 번에 한 종류). 파일 하나에는 한 종류만 담고, 가져올 때도 고른 종류만
//! 넣는다. 예전 판(0.26~0.29)이 S3와 SSH를 함께 담아 만든 파일도 열리며, 그때도 고른 종류만 가져온다.
//!
//! 내보내기는 두 가지를 만든다(사용자가 정한 방식: 옮기는 동안 키와 비밀번호를 지킨다).
//! - **암호화된 접속 정보**: 접속 정보(키와 비밀번호를 푼 것)를 AES-256-GCM으로 암호화한 것. 파일(JSON)로 저장하거나,
//!   파일 없이 한 줄 텍스트(`cypher-conn:…:end`, 숫자와 대문자뿐)로 받아 클립보드·메신저로 옮긴다. 가져올 때는 파일을 고르거나
//!   그 텍스트를 붙여 넣는다(어느 쪽인지는 내용을 보고 가린다).
//! - **암호화 토큰**: 그 파일을 여는 열쇠(무작위 160비트, `XXXX-XXXX-…` 32글자). 어디에도 저장하지 않고 내보내기 창에서 한 번만 보인다.
//!
//! 가져오기는 둘을 함께 받아야 한다: 파일만으로도, 토큰만으로도 키와 비밀번호를 알 수 없다. 그래서 파일과 토큰을 서로 다른 길로
//! 전달하면(파일은 메일, 토큰은 메신저 등) 옮기는 동안 한쪽이 새도 접속 정보는 지켜진다.
//!
//! - 이 PC의 Windows 계정 잠금(DPAPI)은 다른 PC에서 풀리지 않으므로 내보낼 때 풀어서 토큰으로 다시 잠근다. 잠금 비밀번호로 잠근
//!   S3 접속 정보는 화면이 그 비밀번호를 받아 넘겨야 키를 풀어 넣는다(받지 못한 것은 키 없이 내보내고 알린다).
//! - 가져오면 키와 비밀번호를 이 PC의 Windows 계정으로 다시 암호화해 저장한다. 같은 것(S3는 이름과 주소, SSH는 주소·포트·사용자 이름,
//!   DB와 OpenSearch는 이름과 서버·계정)이 있으면 그것을 고치고, 없으면 더한다. 그 종류의 줄을 먼저 모두 확인해 잘못된 줄이 하나라도 있으면
//!   아무것도 가져오지 않는다.
//! - 이 PC의 파일만 읽고 쓴다(저장소나 서버에는 아무것도 보내지 않는다).

use crate::db_vault::{self, DbPreview, PlainDb};
use crate::opensearch_vault::{self, PlainSearch, SearchPreview};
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
/// 읽을 수 있는 가장 새 판. DB 접속 정보가 든 파일은 2로 적는다: DB를 모르는 예전 판(0.29 이하)이 "업데이트한 뒤 가져오라"고 알리게.
/// S3·SSH만 든 파일은 1로 적어 예전 판에서도 가져올 수 있게 둔다(암호화 방식은 모든 판이 같다).
/// SQLite 접속 정보나 OpenSearch 접속 정보가 든 파일은 3이다(0.35 이하는 읽지 못한다).
const VERSION: u32 = 3;
const VERSION_NEW_KINDS: u32 = 3;
const VERSION_WITH_DB: u32 = 2;
const VERSION_BASE: u32 = 1;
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
/// 암호화된 텍스트의 머리와 끝 표시, 덧붙임 값의 머리, 표시 바이트의 비트(안쪽 글을 deflate로 줄였다).
const TEXT_PREFIX: &str = "cypher-conn:";
const TEXT_END: &str = ":end";
const TEXT_AAD: &[u8] = b"cypher-connections-text:";
const TEXT_DEFLATED: u8 = 1;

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    db: Option<Vec<PlainDb>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    opensearch: Option<Vec<PlainSearch>>,
}

/// 내보내고 가져오는 종류. 한 번에 하나만 다룬다.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    S3,
    Ssh,
    Db,
    OpenSearch,
}

impl Kind {
    /// 화면과 오류 글에 쓰는 이름(뒤에 '가'·'는'을 바로 붙여 쓰므로 받침 없이 끝나는 말로 둔다).
    fn label(self) -> &'static str {
        match self {
            Kind::S3 => "S3 접속 정보",
            Kind::Ssh => "SSH 서버",
            Kind::Db => "DB 접속 정보",
            Kind::OpenSearch => "OpenSearch 접속 정보",
        }
    }

    /// 파일 이름에 넣는 낱말.
    fn word(self) -> &'static str {
        match self {
            Kind::S3 => "s3",
            Kind::Ssh => "ssh",
            Kind::Db => "db",
            Kind::OpenSearch => "opensearch",
        }
    }
}

impl ConnFile {
    fn count(&self, kind: Kind) -> usize {
        match kind {
            Kind::S3 => self.s3.as_ref().map_or(0, Vec::len),
            Kind::Ssh => self.ssh.as_ref().map_or(0, Vec::len),
            Kind::Db => self.db.as_ref().map_or(0, Vec::len),
            Kind::OpenSearch => self.opensearch.as_ref().map_or(0, Vec::len),
        }
    }

    /// 파일에 든 것 가운데 `kind`가 아닌 것("S3 접속 정보 2개" 같은 글).
    fn others(&self, kind: Kind) -> Vec<String> {
        [Kind::S3, Kind::Ssh, Kind::Db, Kind::OpenSearch].into_iter().filter(|other| *other != kind && self.count(*other) > 0).map(|other| format!("{} {}개", other.label(), self.count(other))).collect()
    }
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
    db: PathBuf,
    opensearch: PathBuf,
}

impl Vaults {
    fn system() -> Vaults {
        Vaults { s3: s3_vault::vault_path(), ssh: ssh_vault::vault_path(), db: db_vault::vault_path(), opensearch: opensearch_vault::vault_path() }
    }
}

// ───────────────────────── 토큰과 암호화 ─────────────────────────

/// 바이트를 Crockford Base32 글자로 적는다(숫자와 대문자뿐이라 메신저가 서식이나 링크로 바꾸지 않는다).
fn base32(bytes: &[u8]) -> String {
    let mut chars = String::with_capacity(bytes.len() * 8 / 5 + 1);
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
    chars
}

/// Base32 글자를 바이트로 읽는다. 빈칸·`-`는 무시하고, 소문자와 헷갈리기 쉬운 글자(O→0, I·L→1)도 받는다.
/// (바이트, 읽은 글자 수)를 돌려준다. 다른 글자가 섞여 있으면 None.
fn base32_bytes(text: &str) -> Option<(Zeroizing<Vec<u8>>, usize)> {
    let mut out = Zeroizing::new(Vec::with_capacity(text.len() * 5 / 8));
    let (mut buffer, mut bits, mut count) = (0u32, 0u32, 0usize);
    for c in text.chars().filter(|c| !c.is_whitespace() && *c != '-') {
        let c = match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        };
        let value = ALPHABET.iter().position(|&a| a as char == c)? as u32;
        buffer = (buffer << 5) | value;
        bits += 5;
        count += 1;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    Some((out, count))
}

/// 토큰을 사람이 옮겨 적기 좋은 글로: 4글자씩 `-`로 잇는다(`7K2M-…`).
fn token_text(bytes: &[u8]) -> String {
    let mut chars = base32(bytes);
    let groups: Vec<String> = chars.as_bytes().chunks(4).map(|group| String::from_utf8_lossy(group).into_owned()).collect();
    chars.zeroize();
    groups.join("-")
}

/// 적은 토큰을 바이트로 읽는다. 빈칸·`-`는 무시하고, 소문자와 헷갈리기 쉬운 글자(O→0, I·L→1)도 받는다.
fn token_bytes(text: &str) -> Result<Zeroizing<Vec<u8>>, String> {
    let wrong = || "암호화 토큰 형식이 맞지 않습니다(32글자, 예: 7K2M-…).".to_string();
    let (out, count) = base32_bytes(text).ok_or_else(wrong)?;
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

/// 새 토큰으로 암호화한 것: 솔트, 논스, 암호문과 그 토큰의 글.
struct Encrypted {
    salt: [u8; SALT_LEN],
    nonce: [u8; NONCE_LEN],
    data: Vec<u8>,
    token: Zeroizing<String>,
}

/// 글(`data`)을 새로 만든 무작위 토큰으로 암호화한다. `aad`는 암호문에 묶는 덧붙임 값이다.
fn encrypt(mut data: Vec<u8>, aad: &[u8]) -> Result<Encrypted, String> {
    let mut token = Zeroizing::new([0u8; TOKEN_BYTES]);
    let (mut salt, mut nonce) = ([0u8; SALT_LEN], [0u8; NONCE_LEN]);
    let made = s3_vault::random(&mut token[..]).and_then(|()| s3_vault::random(&mut salt)).and_then(|()| s3_vault::random(&mut nonce));
    if let Err(why) = made {
        data.zeroize();
        return Err(why);
    }
    let key = aead_key(&token[..], &salt);
    if key.seal_in_place_append_tag(ring::aead::Nonce::assume_unique_for_key(nonce), ring::aead::Aad::from(aad), &mut data).is_err() {
        data.zeroize();
        return Err("암호화하지 못했습니다.".into());
    }
    Ok(Encrypted { salt, nonce, data, token: Zeroizing::new(token_text(&token[..])) })
}

/// 암호문을 토큰으로 푼다. `damaged`는 풀리지 않을 때 토큰 말고 의심할 것("파일이 손상됐습니다" 같은 글)이다.
fn decrypt(salt: &[u8], nonce: &[u8], mut data: Vec<u8>, aad: &[u8], token: &str, damaged: &str) -> Result<Zeroizing<Vec<u8>>, String> {
    let nonce = ring::aead::Nonce::try_assume_unique_for_key(nonce).map_err(|_| damaged.to_string())?;
    let token = token_bytes(token)?;
    let key = aead_key(&token, salt);
    let plain = key
        .open_in_place(nonce, ring::aead::Aad::from(aad), &mut data)
        .map(|plain| Zeroizing::new(plain.to_vec()))
        .map_err(|_| format!("암호화 토큰이 맞지 않거나 {damaged}"));
    data.zeroize();
    plain
}

/// 안쪽 글을 새 토큰으로 암호화해 파일에 쓸 모양으로 만든다. (암호화된 파일, 토큰 글)을 돌려준다.
fn seal(file: &ConnFile, kind: Kind) -> Result<(SealedFile, Zeroizing<String>), String> {
    let sealed = encrypt(serde_json::to_vec(file).map_err(|e| e.to_string())?, AAD)?;
    let b64 = base64::engine::general_purpose::STANDARD;
    let out = SealedFile {
        format: FORMAT.into(),
        version: file.version,
        exported_at: file.exported_at.clone(),
        note: format!("Cypher {}. 암호화 토큰이 있어야 가져올 수 있습니다: Cypher → 설정 → 접속 정보.", kind.label()),
        cipher: "AES-256-GCM, HKDF-SHA256".into(),
        salt: b64.encode(sealed.salt),
        nonce: b64.encode(sealed.nonce),
        data: b64.encode(&sealed.data),
    };
    Ok((out, sealed.token))
}

/// 텍스트의 덧붙임 값: 머리의 판과 표시 바이트까지 암호문에 묶는다.
fn text_aad(version: u8, flags: u8) -> Vec<u8> {
    let mut aad = TEXT_AAD.to_vec();
    aad.extend_from_slice(&[version, flags]);
    aad
}

/// 안쪽 글을 새 토큰으로 암호화해 한 줄 텍스트로 만든다(`cypher-conn:…:end`). (암호화된 텍스트, 토큰 글)을 돌려준다.
/// 메신저나 클립보드로 옮기기 좋게 줄여서(deflate) 암호화하고, 숫자와 대문자만으로 적는다.
/// 바이트: 판(1) · 표시(1: 줄였는지) · 솔트(16) · 논스(12) · 암호문.
fn seal_text(file: &ConnFile) -> Result<(String, Zeroizing<String>), String> {
    use std::io::Write;
    let mut json = serde_json::to_vec(file).map_err(|e| e.to_string())?;
    let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::best());
    let packed = encoder.write_all(&json).and_then(|()| encoder.finish());
    json.zeroize();
    let packed = packed.map_err(|e| e.to_string())?;
    let (version, flags) = (file.version as u8, TEXT_DEFLATED);
    let sealed = encrypt(packed, &text_aad(version, flags))?;
    let mut bytes = Vec::with_capacity(2 + SALT_LEN + NONCE_LEN + sealed.data.len());
    bytes.extend_from_slice(&[version, flags]);
    bytes.extend_from_slice(&sealed.salt);
    bytes.extend_from_slice(&sealed.nonce);
    bytes.extend_from_slice(&sealed.data);
    Ok((format!("{TEXT_PREFIX}{}{TEXT_END}", base32(&bytes)), sealed.token))
}

/// 받은 것이 암호화된 텍스트면 머리 뒤의 글을 돌려준다. `{`로 시작하면 파일(JSON 봉투)이다.
/// 머리 앞에 다른 글(메신저가 붙인 이름·시각 등)이 있어도 찾는다.
fn text_body(bytes: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(bytes).ok()?.trim();
    if text.starts_with('{') {
        return None;
    }
    // ASCII만 소문자로 바꾸므로 바이트 자리는 그대로다.
    let at = text.to_ascii_lowercase().find(TEXT_PREFIX)?;
    Some(&text[at + TEXT_PREFIX.len()..])
}

/// 암호화된 텍스트(머리 뒤의 글)를 토큰으로 풀어 안쪽 글을 돌려준다.
fn open_text(body: &str, token: &str) -> Result<Zeroizing<Vec<u8>>, String> {
    use std::io::Read;
    // 메신저가 줄을 나눠 넣기도 하므로 빈칸과 줄바꿈부터 걷는다. 긴 글 사이에 끼워 넣곤 하는 보이지 않는 글자
    // (폭 없는 공백·이음표, 낱말 잇기, BOM, 소프트 하이픈)도 함께 걷는다.
    let unseen = |c: char| matches!(c, '\u{200B}'..='\u{200D}' | '\u{2060}' | '\u{FEFF}' | '\u{00AD}');
    let body: String = body.chars().filter(|c| !c.is_whitespace() && !unseen(*c)).collect();
    // 끝 표시가 없으면 끝까지 복사되지 않은 것이다(메신저가 긴 글을 자르기도 한다). 끝 표시 뒤의 글은 버린다.
    let Some(end) = body.to_ascii_lowercase().find(TEXT_END) else {
        return Err(format!("암호화된 텍스트가 끝까지 복사되지 않았습니다(끝이 {TEXT_END} 여야 합니다)."));
    };
    let damaged = "암호화된 텍스트가 바뀌었습니다(복사하다 글자가 빠졌을 수 있습니다).";
    let (bytes, _) = base32_bytes(&body[..end]).ok_or("암호화된 텍스트에 다른 글자가 섞여 있습니다. 복사한 텍스트를 그대로 붙여 넣으세요.")?;
    if bytes.len() < 2 + SALT_LEN + NONCE_LEN + ring::aead::AES_256_GCM.tag_len() {
        return Err(damaged.into());
    }
    let (version, flags) = (bytes[0], bytes[1]);
    if u32::from(version) > VERSION || flags & !TEXT_DEFLATED != 0 {
        // 머리 바이트는 풀기 전에 보므로, 복사하다 앞 글자가 바뀐 것일 수도 있다.
        return Err(format!("더 새 버전의 Cypher가 만든 텍스트이거나 앞부분이 바뀌었습니다(version {version}). 텍스트를 다시 복사해 보고, 그래도 같으면 Cypher를 업데이트하세요."));
    }
    let (salt, rest) = bytes[2..].split_at(SALT_LEN);
    let (nonce, data) = rest.split_at(NONCE_LEN);
    let plain = decrypt(salt, nonce, data.to_vec(), &text_aad(version, flags), token, damaged)?;
    if flags & TEXT_DEFLATED == 0 {
        return Ok(plain);
    }
    // 풀어서 늘어나는 크기에 한도를 둔다.
    let mut out = Zeroizing::new(Vec::new());
    flate2::read::DeflateDecoder::new(&plain[..]).take(MAX_FILE + 1).read_to_end(&mut out).map_err(|_| damaged.to_string())?;
    if out.len() as u64 > MAX_FILE {
        return Err(format!("접속 정보가 너무 큽니다({}MB까지).", MAX_FILE >> 20));
    }
    Ok(out)
}

/// 암호화된 파일(JSON 봉투)을 토큰으로 풀어 안쪽 글을 돌려준다.
fn open_file(bytes: &[u8], token: &str) -> Result<Zeroizing<Vec<u8>>, String> {
    let looks_like_json = bytes.iter().find(|b| !b.is_ascii_whitespace()).is_some_and(|b| matches!(b, b'{' | b'['));
    if !looks_like_json {
        return Err(format!("Cypher가 내보낸 접속 정보가 아닙니다(내보낸 파일이나 {TEXT_PREFIX} 으로 시작하는 텍스트여야 합니다)."));
    }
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
    let damaged = "파일이 손상됐습니다.";
    let b64 = base64::engine::general_purpose::STANDARD;
    let salt = b64.decode(sealed.salt.trim()).map_err(|_| damaged.to_string())?;
    let nonce = b64.decode(sealed.nonce.trim()).map_err(|_| damaged.to_string())?;
    let data = b64.decode(sealed.data.trim()).map_err(|_| damaged.to_string())?;
    decrypt(&salt, &nonce, data, AAD, token, damaged)
}

/// BOM으로 시작하는 UTF-16 글이면 풀어서 돌려준다(여기 오는 것은 암호화된 것이라 비밀이 아니다).
fn utf16_text(bytes: &[u8]) -> Option<String> {
    let little = match bytes {
        [0xFF, 0xFE, ..] => true,
        [0xFE, 0xFF, ..] => false,
        _ => return None,
    };
    let (pairs, _) = bytes[2..].as_chunks::<2>();
    let units: Vec<u16> = pairs.iter().map(|pair| if little { u16::from_le_bytes(*pair) } else { u16::from_be_bytes(*pair) }).collect();
    Some(String::from_utf16_lossy(&units))
}

/// 내보낸 것(파일의 내용이나 암호화된 텍스트)을 토큰으로 연다. 어느 쪽인지는 내용을 보고 가린다:
/// 텍스트를 파일로 저장해 두었거나, 파일의 내용을 붙여 넣어도 열린다.
fn open(bytes: &[u8], token: &str) -> Result<ConnFile, String> {
    let bytes = bytes.strip_prefix(s3_vault::BOM.as_bytes()).unwrap_or(bytes);
    // 텍스트를 UTF-16으로 저장한 파일(메모장의 "유니코드", Windows PowerShell의 `>`)도 읽는다.
    let from_utf16 = utf16_text(bytes);
    let bytes = from_utf16.as_ref().map_or(bytes, |text| text.as_bytes());
    let plain = match text_body(bytes) {
        Some(body) => open_text(body, token)?,
        None => open_file(bytes, token)?,
    };
    let file: ConnFile = serde_json::from_slice(&plain).map_err(|e| format!("안에 든 접속 정보를 읽을 수 없습니다: {}", s3_vault::json_problem(&e)))?;
    if file.format != INNER {
        return Err("안에 든 접속 정보를 읽을 수 없습니다.".into());
    }
    if file.version > VERSION {
        return Err(format!("더 새 버전의 Cypher가 만든 것입니다(version {}). Cypher를 업데이트한 뒤 가져오세요.", file.version));
    }
    Ok(file)
}

// ───────────────────────── 내보내기 ─────────────────────────

/// 내보낸 결과. `token`은 이 결과에만 있고 어디에도 저장하지 않는다(화면이 한 번 보여 준다).
#[derive(Serialize)]
pub struct ExportDone {
    /// 저장한 파일. 텍스트로 내보냈으면 비어 있다.
    pub path: String,
    /// 암호화된 텍스트. 파일로 내보냈으면 비어 있다.
    pub text: String,
    pub token: String,
    pub kind: Kind,
    /// 내보낸 수.
    pub count: usize,
    /// 키나 비밀번호를 넣지 못한 것(잠금 비밀번호를 받지 못함, 이 Windows 계정으로 풀 수 없음).
    pub missing: Vec<String>,
}

impl Drop for ExportDone {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

/// 내보낼 것을 모은다(키와 비밀번호는 풀어서). 잠금 비밀번호가 틀리면 Err.
fn gather(vaults: &Vaults, kind: Kind, unlock: &HashMap<String, String>) -> Result<(ConnFile, Vec<String>), String> {
    let mut file = ConnFile { format: INNER.into(), version: VERSION_BASE, exported_at: crate::http::now_text(), s3: None, ssh: None, db: None, opensearch: None };
    let missing = match kind {
        Kind::S3 => {
            let (list, lost) = s3_vault::export_at(&vaults.s3, unlock)?;
            file.s3 = Some(list);
            lost.into_iter().map(|name| format!("S3 \"{name}\": 키 없이 내보냄")).collect()
        }
        Kind::Ssh => {
            let (list, lost) = ssh_vault::export_at(&vaults.ssh)?;
            file.ssh = Some(list);
            lost.into_iter().map(|name| format!("SSH {name}: 비밀번호 없이 내보냄")).collect()
        }
        Kind::Db => {
            let (list, lost) = db_vault::export_at(&vaults.db)?;
            file.db = Some(list);
            file.version = if db_vault::has_sqlite(file.db.as_deref().unwrap_or_default()) { VERSION_NEW_KINDS } else { VERSION_WITH_DB };
            lost.into_iter().map(|name| format!("DB \"{name}\": 비밀번호 없이 내보냄")).collect()
        }
        Kind::OpenSearch => {
            let (list, lost) = opensearch_vault::export_at(&vaults.opensearch)?;
            file.opensearch = Some(list);
            file.version = VERSION_NEW_KINDS;
            lost.into_iter().map(|name| format!("OpenSearch \"{name}\": 비밀번호 없이 내보냄")).collect()
        }
    };
    if file.count(kind) == 0 {
        return Err(format!("내보낼 {}가 없습니다.", kind.label()));
    }
    Ok((file, missing))
}

fn write_file(dest: &Path, sealed: &SealedFile) -> Result<(), String> {
    let text = serde_json::to_vec_pretty(sealed).map_err(|e| e.to_string())?;
    std::fs::write(dest, &text).map_err(|e| format!("파일을 쓰지 못했습니다({}): {e}", dest.display()))
}

/// 기본 파일 이름: `cypher-db-접속정보-20261201.json`.
fn default_name(kind: Kind) -> String {
    let today: String = crate::http::now_text().chars().take(10).filter(char::is_ascii_digit).collect();
    format!("cypher-{}-접속정보-{today}.json", kind.word())
}

/// 저장한 접속 정보 한 종류(`kind`: "s3"·"ssh"·"db"·"opensearch")를 암호화해 내보내고, 그것을 여는 암호화 토큰을 돌려준다.
/// `text`가 참이면 파일을 쓰지 않고 암호화된 텍스트를 돌려준다(화면이 보여 주고 복사하게 한다).
/// 아니면 키와 비밀번호를 먼저 풀어 본 뒤(잠금 비밀번호가 틀리면 여기서 끝난다) 저장할 곳을 묻는다. 취소하면 None.
/// `unlock`은 잠금 비밀번호로 잠근 S3 접속 정보의 번호 → 잠금 비밀번호다(S3를 내보낼 때만 쓴다).
#[tauri::command]
pub async fn conns_export(kind: Kind, unlock: HashMap<String, String>, text: bool) -> Result<Option<ExportDone>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut unlock = unlock;
        let gathered = gather(&Vaults::system(), kind, &unlock);
        for value in unlock.values_mut() {
            value.zeroize();
        }
        let (file, missing) = gathered?;
        let count = file.count(kind);
        if text {
            let (sealed, token) = seal_text(&file)?;
            return Ok(Some(ExportDone { path: String::new(), text: sealed, token: token.to_string(), kind, count, missing }));
        }
        let (sealed, token) = seal(&file, kind)?;
        drop(file);
        let title = format!("{} 내보내기", kind.label());
        let Some(dest) = rfd::FileDialog::new().set_title(title.as_str()).set_file_name(default_name(kind)).add_filter("JSON", &["json"]).save_file() else {
            return Ok(None);
        };
        write_file(&dest, &sealed)?;
        Ok(Some(ExportDone { path: dest.to_string_lossy().into_owned(), text: String::new(), token: token.to_string(), kind, count, missing }))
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

/// 가져올 것을 읽는다: 붙여 넣은 텍스트가 있으면 그것, 없으면 고른 파일.
fn source(path: Option<&str>, text: Option<&str>) -> Result<Vec<u8>, String> {
    if let Some(text) = text.filter(|text| !text.trim().is_empty()) {
        if text.len() as u64 > MAX_FILE {
            return Err(format!("텍스트가 너무 깁니다({}MB까지).", MAX_FILE >> 20));
        }
        return Ok(text.as_bytes().to_vec());
    }
    match path.filter(|path| !path.is_empty()) {
        Some(path) => read_limited(Path::new(path)),
        None => Err("파일을 선택하거나 암호화된 텍스트를 붙여 넣으세요.".into()),
    }
}

fn digest_of(bytes: &[u8]) -> String {
    cypher_core::s3::hex(&sha2::Sha256::digest(bytes))
}

/// 가져오기 전에 보여 줄 것. 고른 종류의 목록만 차 있다.
#[derive(Debug, Serialize)]
pub struct ImportPreview {
    /// 읽은 것(파일의 내용이나 붙여 넣은 텍스트)의 SHA-256. 가져올 때 미리 본 것과 같은지 본다.
    pub digest: String,
    pub exported_at: String,
    pub kind: Kind,
    pub s3: Vec<ConnPreview>,
    pub ssh: Vec<HostPreview>,
    pub db: Vec<DbPreview>,
    pub opensearch: Vec<SearchPreview>,
    /// 파일에 함께 든 다른 종류("S3 접속 정보 2개" 같은 글). 이번에는 가져오지 않는다.
    pub others: Vec<String>,
}

/// 파일에 고른 종류가 없으면 무엇이 들었는지 알린다.
fn must_have(file: &ConnFile, kind: Kind) -> Result<(), String> {
    if file.count(kind) > 0 {
        return Ok(());
    }
    let others = file.others(kind);
    Err(if others.is_empty() {
        "파일에 가져올 접속 정보가 없습니다.".to_string()
    } else {
        format!("이 파일에는 {}가 없습니다(들어 있는 것: {}).", kind.label(), others.join(", "))
    })
}

fn preview(vaults: &Vaults, bytes: &[u8], token: &str, kind: Kind) -> Result<ImportPreview, String> {
    let file = open(bytes, token)?;
    must_have(&file, kind)?;
    let mut seen = ImportPreview {
        digest: digest_of(bytes),
        exported_at: file.exported_at.clone(),
        kind,
        s3: Vec::new(),
        ssh: Vec::new(),
        db: Vec::new(),
        opensearch: Vec::new(),
        others: file.others(kind),
    };
    match kind {
        Kind::S3 => seen.s3 = s3_vault::preview_at(&vaults.s3, file.s3.as_deref().unwrap_or_default())?,
        Kind::Ssh => seen.ssh = ssh_vault::preview_at(&vaults.ssh, file.ssh.as_deref().unwrap_or_default())?,
        Kind::Db => seen.db = db_vault::preview_at(&vaults.db, file.db.as_deref().unwrap_or_default())?,
        Kind::OpenSearch => seen.opensearch = opensearch_vault::preview_at(&vaults.opensearch, file.opensearch.as_deref().unwrap_or_default())?,
    }
    Ok(seen)
}

/// 가져온 결과.
#[derive(Debug, PartialEq, Serialize)]
pub struct ImportDone {
    pub kind: Kind,
    pub added: usize,
    pub replaced: usize,
}

/// 더하면 한도를 넘는지 본다(넘으면 아무것도 넣지 않는다).
fn room(kind: Kind, now: usize, new: usize, max: usize) -> Result<(), String> {
    if now + new > max {
        return Err(format!("{}는 {max}개까지 저장합니다(지금 {now}개, 새로 {new}개).", kind.label()));
    }
    Ok(())
}

fn apply(vaults: &Vaults, bytes: &[u8], digest: &str, token: &str, kind: Kind) -> Result<ImportDone, String> {
    if digest_of(bytes) != digest {
        return Err("미리 본 뒤에 파일이나 텍스트가 바뀌었습니다. 다시 열어 주세요.".into());
    }
    let file = open(bytes, token)?;
    must_have(&file, kind)?;
    // 먼저 모두 확인한다: 줄마다 올바른지, 더하면 한도를 넘지 않는지.
    let (added, replaced) = match kind {
        Kind::S3 => {
            let list = file.s3.as_deref().unwrap_or_default();
            let new = s3_vault::preview_at(&vaults.s3, list)?.iter().filter(|p| !p.replaces).count();
            room(kind, s3_vault::list_at(&vaults.s3)?.len(), new, s3_vault::MAX_CONNECTIONS)?;
            s3_vault::validate(list)?;
            s3_vault::import_at(&vaults.s3, list)?
        }
        Kind::Ssh => {
            let list = file.ssh.as_deref().unwrap_or_default();
            let new = ssh_vault::preview_at(&vaults.ssh, list)?.iter().filter(|p| !p.replaces).count();
            room(kind, ssh_vault::list_at(&vaults.ssh)?.hosts.len(), new, ssh_vault::MAX_HOSTS)?;
            ssh_vault::validate(list)?;
            ssh_vault::import_at(&vaults.ssh, list)?
        }
        Kind::Db => {
            let list = file.db.as_deref().unwrap_or_default();
            let new = db_vault::preview_at(&vaults.db, list)?.iter().filter(|p| !p.replaces).count();
            room(kind, db_vault::list_at(&vaults.db)?.len(), new, db_vault::MAX_CONNECTIONS)?;
            db_vault::validate(list)?;
            db_vault::import_at(&vaults.db, list)?
        }
        Kind::OpenSearch => {
            let list = file.opensearch.as_deref().unwrap_or_default();
            let new = opensearch_vault::preview_at(&vaults.opensearch, list)?.iter().filter(|p| !p.replaces).count();
            room(kind, opensearch_vault::list_at(&vaults.opensearch)?.len(), new, opensearch_vault::MAX_CONNECTIONS)?;
            opensearch_vault::validate(list)?;
            opensearch_vault::import_at(&vaults.opensearch, list)?
        }
    };
    Ok(ImportDone { kind, added, replaced })
}

/// 가져올 파일(내보내기로 만든 암호화된 파일)을 고른다. 취소하면 None.
#[tauri::command]
pub async fn conns_import_pick() -> Option<String> {
    tauri::async_runtime::spawn_blocking(|| {
        rfd::FileDialog::new().set_title("암호화된 접속 정보 파일").add_filter("접속 정보 파일", &["json", "txt"]).add_filter("모든 파일", &["*"]).pick_file().map(|path| path.to_string_lossy().into_owned())
    })
    .await
    .ok()
    .flatten()
}

/// 파일(`path`)이나 붙여 넣은 텍스트(`text`. 있으면 이것을 쓴다)를 토큰으로 열어 고른 종류(`kind`)에서 무엇이 들어올지
/// 보여 준다(아직 저장하지 않는다).
#[tauri::command]
pub async fn conns_import_open(path: Option<String>, text: Option<String>, token: String, kind: Kind) -> Result<ImportPreview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let token = Zeroizing::new(token);
        preview(&Vaults::system(), &source(path.as_deref(), text.as_deref())?, &token, kind)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 미리 본 것(파일이나 텍스트)에서 고른 종류(`kind`)만 가져온다. `digest`는 미리 볼 때 받은 값이다(그사이 바뀌었으면 가져오지 않는다).
#[tauri::command]
pub async fn conns_import_apply(path: Option<String>, text: Option<String>, digest: String, token: String, kind: Kind) -> Result<ImportDone, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let token = Zeroizing::new(token);
        apply(&Vaults::system(), &source(path.as_deref(), text.as_deref())?, &digest, &token, kind)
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
        Vaults { s3: dir.join("s3.json"), ssh: dir.join("ssh.json"), db: dir.join("db.json"), opensearch: dir.join("opensearch.json") }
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

    fn s3_input() -> s3_vault::ConnInput {
        s3_vault::ConnInput {
            id: None, name: "사내 저장소".into(), endpoint: "https://kr.ncloudstorage.com".into(), region: String::new(), bucket: "logs".into(), path_style: true,
            signature: "v4".into(), insecure: false, access: "AKID".into(), secret: "s3cr3t".into(), password: String::new(),
        }
    }

    fn ssh_input() -> ssh_vault::HostInput {
        ssh_vault::HostInput { id: None, name: "웹".into(), target: "web".into(), port: 2222, user: "deploy".into(), password: "pw!".into(), forget_password: false }
    }

    fn db_input() -> db_vault::ConnInput {
        db_vault::ConnInput {
            id: None, name: "주문 DB".into(), kind: "mysql".into(), host: "db.internal".into(), port: 3307, service: String::new(), sid: false, database: "shop".into(),
            url: String::new(), user: "app_user".into(), password: "db-pw#1".into(), forget_password: false, driver: String::new(), read_only: true,
            props: "sslMode=REQUIRED".into(), time_zone: String::new(),
        }
    }

    /// 세 금고에 하나씩 넣어 둔다.
    fn filled(name: &str) -> Vaults {
        let vaults = vaults(name);
        s3_vault::save_at(&vaults.s3, &s3_input()).unwrap();
        ssh_vault::save_at(&vaults.ssh, &ssh_input()).unwrap();
        db_vault::save_at(&vaults.db, &db_input()).unwrap();
        vaults
    }

    /// 파일을 읽어 미리 본다(화면이 파일을 골랐을 때처럼).
    fn preview(vaults: &Vaults, path: &Path, token: &str, kind: Kind) -> Result<ImportPreview, String> {
        super::preview(vaults, &source(Some(&path.to_string_lossy()), None)?, token, kind)
    }

    fn apply(vaults: &Vaults, path: &Path, digest: &str, token: &str, kind: Kind) -> Result<ImportDone, String> {
        super::apply(vaults, &source(Some(&path.to_string_lossy()), None)?, digest, token, kind)
    }

    fn clean(vaults: &Vaults) {
        let _ = std::fs::remove_dir_all(vaults.s3.parent().unwrap());
    }

    #[test]
    fn 내보낸_파일은_토큰이_있어야_가져온다() {
        let from = filled("conn-io-from");
        let (file, missing) = gather(&from, Kind::S3, &HashMap::new()).unwrap();
        assert!(missing.is_empty());
        // 한 종류만 담는다.
        assert!(file.s3.is_some() && file.ssh.is_none() && file.db.is_none());
        let (sealed, token) = seal(&file, Kind::S3).unwrap();
        assert_eq!(sealed.version, VERSION_BASE, "S3·SSH만 든 파일은 예전 판도 읽게 1로 적는다");
        assert!(sealed.note.contains("S3 접속 정보"));
        let dest = from.s3.with_file_name("export.json");
        write_file(&dest, &sealed).unwrap();
        // 파일에는 키도, 주소도 원문으로 들어 있지 않다.
        let text = std::fs::read_to_string(&dest).unwrap();
        for secret in ["s3cr3t", "AKID", "ncloudstorage", "사내"] {
            assert!(!text.contains(secret), "{secret}가 파일에 그대로 적혔다: {text}");
        }

        let to = vaults("conn-io-to");
        // 토큰이 틀리거나 다른 토큰이면 열 수 없다.
        let (_, other) = seal(&file, Kind::S3).unwrap();
        assert!(preview(&to, &dest, &other, Kind::S3).unwrap_err().contains("맞지 않거나"));
        assert!(preview(&to, &dest, "1234", Kind::S3).unwrap_err().contains("형식"));
        let seen = preview(&to, &dest, &token, Kind::S3).unwrap();
        assert_eq!((seen.s3.len(), seen.ssh.len(), seen.db.len()), (1, 0, 0));
        assert!(seen.others.is_empty());
        assert!(seen.s3[0].keys && !seen.s3[0].replaces);
        assert!(apply(&to, &dest, "다른 값", &token, Kind::S3).unwrap_err().contains("바뀌었습니다"));
        assert!(apply(&to, &dest, &seen.digest, &other, Kind::S3).is_err());
        assert_eq!(apply(&to, &dest, &seen.digest, &token, Kind::S3).unwrap(), ImportDone { kind: Kind::S3, added: 1, replaced: 0 });
        let conns = s3_vault::list_at(&to.s3).unwrap();
        assert_eq!(s3_vault::open_at(&to.s3, &conns[0].id, None).unwrap().keys.secret, "s3cr3t");
        // 다시 가져오면 고친다(늘어나지 않는다).
        assert_eq!(apply(&to, &dest, &seen.digest, &token, Kind::S3).unwrap(), ImportDone { kind: Kind::S3, added: 0, replaced: 1 });
        assert_eq!(s3_vault::list_at(&to.s3).unwrap().len(), 1);
        // 다른 종류로는 가져오지 못하고, 무엇이 들었는지 알린다. 다른 금고는 그대로다.
        let wrong = apply(&to, &dest, &seen.digest, &token, Kind::Db).unwrap_err();
        assert!(wrong.contains("DB 접속 정보가 없습니다") && wrong.contains("S3 접속 정보 1개"), "{wrong}");
        assert!(preview(&to, &dest, &token, Kind::Ssh).unwrap_err().contains("SSH 서버가 없습니다"));
        assert!(!to.ssh.exists() && !to.db.exists());

        // 암호문을 한 글자라도 바꾸면 열리지 않는다.
        let mut tampered = sealed;
        let mut data = base64::engine::general_purpose::STANDARD.decode(&tampered.data).unwrap();
        data[0] ^= 1;
        tampered.data = base64::engine::general_purpose::STANDARD.encode(&data);
        write_file(&dest, &tampered).unwrap();
        assert!(preview(&to, &dest, &token, Kind::S3).is_err());

        clean(&from);
        clean(&to);
    }

    #[test]
    fn 종류마다_따로_내보내고_따로_가져온다() {
        let from = filled("conn-io-each-from");
        let to = vaults("conn-io-each-to");
        for kind in [Kind::Ssh, Kind::Db] {
            let (file, missing) = gather(&from, kind, &HashMap::new()).unwrap();
            assert!(missing.is_empty());
            assert_eq!((file.count(Kind::S3), file.count(Kind::Ssh), file.count(Kind::Db)), (0, usize::from(kind == Kind::Ssh), usize::from(kind == Kind::Db)));
            let (sealed, token) = seal(&file, kind).unwrap();
            // DB가 든 파일은 2로 적는다: DB를 모르는 예전 판이 업데이트하라고 알린다.
            assert_eq!(sealed.version, if kind == Kind::Db { VERSION_WITH_DB } else { VERSION_BASE });
            let dest = from.s3.with_file_name(default_name(kind));
            write_file(&dest, &sealed).unwrap();
            let text = std::fs::read_to_string(&dest).unwrap();
            for secret in ["pw!", "deploy", "db-pw#1", "app_user", "db.internal", "sslMode"] {
                assert!(!text.contains(secret), "{secret}가 파일에 그대로 적혔다");
            }
            let seen = preview(&to, &dest, &token, kind).unwrap();
            assert_eq!(seen.kind, kind);
            assert_eq!(apply(&to, &dest, &seen.digest, &token, kind).unwrap(), ImportDone { kind, added: 1, replaced: 0 });
            assert_eq!(apply(&to, &dest, &seen.digest, &token, kind).unwrap(), ImportDone { kind, added: 0, replaced: 1 });
        }
        assert_eq!(default_name(Kind::Db).len(), default_name(Kind::S3).len());
        assert!(default_name(Kind::Db).starts_with("cypher-db-접속정보-") && default_name(Kind::Ssh).starts_with("cypher-ssh-접속정보-"));
        // S3는 가져오지 않았다.
        assert!(!to.s3.exists());
        assert_eq!(ssh_vault::password_for(&to.ssh, "web", 2222, "deploy").as_deref().map(String::as_str), Some("pw!"));
        let dbs = db_vault::list_at(&to.db).unwrap();
        assert_eq!(dbs.len(), 1);
        assert!(dbs[0].read_only && dbs[0].has_password && dbs[0].props == "sslMode=REQUIRED" && dbs[0].database == "shop" && dbs[0].port == 3307);
        assert_eq!(db_vault::open_at(&to.db, &dbs[0].id).unwrap().password.as_deref().map(String::as_str), Some("db-pw#1"));
        // 내보낼 것이 없으면 파일을 만들지 않는다.
        assert!(gather(&to, Kind::S3, &HashMap::new()).err().unwrap().contains("내보낼 S3 접속 정보"));
        clean(&from);
        clean(&to);
    }

    #[test]
    fn opensearch_접속_정보도_토큰이_있어야_가져온다() {
        let from = vaults("conn-io-os");
        let input = opensearch_vault::ConnInput {
            id: None, name: "로그".into(), url: "https://search:9200".into(), user: "admin".into(), password: "os-pw".into(), forget_password: false, insecure: true, read_only: true, timeout: 0,
        };
        opensearch_vault::save_at(&from.opensearch, &input).unwrap();
        let (file, missing) = gather(&from, Kind::OpenSearch, &HashMap::new()).unwrap();
        assert!(missing.is_empty() && file.version == VERSION_NEW_KINDS);
        let (sealed, token) = seal_text(&file).unwrap();
        let to = vaults("conn-io-os-to");
        let seen = super::preview(&to, sealed.as_bytes(), &token, Kind::OpenSearch).unwrap();
        assert!(seen.opensearch[0].password && seen.opensearch[0].insecure && !seen.opensearch[0].replaces);
        assert!(super::preview(&to, sealed.as_bytes(), &token, Kind::Db).unwrap_err().contains("OpenSearch 접속 정보 1개"));
        assert_eq!(super::apply(&to, sealed.as_bytes(), &seen.digest, &token, Kind::OpenSearch).unwrap(), ImportDone { kind: Kind::OpenSearch, added: 1, replaced: 0 });
        let id = opensearch_vault::list_at(&to.opensearch).unwrap()[0].id.clone();
        assert_eq!(opensearch_vault::open_at(&to.opensearch, &id).unwrap().password.unwrap().as_str(), "os-pw");
        assert_eq!(serde_json::to_string(&Kind::OpenSearch).unwrap(), "\"opensearch\"");
        clean(&from);
        clean(&to);
    }

    #[test]
    fn sqlite가_든_파일은_예전_판이_읽지_못하게_적는다() {
        let from = filled("conn-io-sqlite");
        assert_eq!(gather(&from, Kind::Db, &HashMap::new()).unwrap().0.version, VERSION_WITH_DB);
        let mut lite = db_input();
        (lite.kind, lite.database, lite.password, lite.props) = ("sqlite".into(), "C:\\a.db".into(), String::new(), String::new());
        db_vault::save_at(&from.db, &lite).unwrap();
        let (file, _) = gather(&from, Kind::Db, &HashMap::new()).unwrap();
        assert_eq!((file.version, file.count(Kind::Db)), (VERSION_NEW_KINDS, 2));
        clean(&from);
    }

    #[test]
    fn 예전_판이_함께_담은_파일에서도_고른_종류만_가져온다() {
        let from = filled("conn-io-old-from");
        // 0.26~0.29는 S3와 SSH를 한 파일에 담았다.
        let (mut file, _) = gather(&from, Kind::S3, &HashMap::new()).unwrap();
        file.ssh = gather(&from, Kind::Ssh, &HashMap::new()).unwrap().0.ssh.take();
        let (sealed, token) = seal(&file, Kind::S3).unwrap();
        let dest = from.s3.with_file_name("old.json");
        write_file(&dest, &sealed).unwrap();

        let to = vaults("conn-io-old-to");
        let seen = preview(&to, &dest, &token, Kind::Ssh).unwrap();
        assert_eq!((seen.s3.len(), seen.ssh.len()), (0, 1));
        assert_eq!(seen.others, vec!["S3 접속 정보 1개".to_string()]);
        assert_eq!(apply(&to, &dest, &seen.digest, &token, Kind::Ssh).unwrap(), ImportDone { kind: Kind::Ssh, added: 1, replaced: 0 });
        assert!(!to.s3.exists(), "고르지 않은 종류는 넣지 않는다");
        assert_eq!(apply(&to, &dest, &seen.digest, &token, Kind::S3).unwrap(), ImportDone { kind: Kind::S3, added: 1, replaced: 0 });
        assert!(apply(&to, &dest, &seen.digest, &token, Kind::Db).unwrap_err().contains("S3 접속 정보 1개, SSH 서버 1개"));
        clean(&from);
        clean(&to);
    }

    #[test]
    fn 잘못된_줄이_있으면_그_종류를_하나도_넣지_않는다() {
        let from = filled("conn-io-bad-from");
        let (mut file, _) = gather(&from, Kind::Db, &HashMap::new()).unwrap();
        let mut bad = file.db.as_ref().unwrap()[0].clone();
        bad.url = "jdbc:mysql://app_user:pw@db.internal/shop".into();
        file.db.as_mut().unwrap().push(bad);
        let (sealed, token) = seal(&file, Kind::Db).unwrap();
        let dest = from.s3.with_file_name("bad.json");
        write_file(&dest, &sealed).unwrap();
        let to = vaults("conn-io-bad-to");
        assert!(preview(&to, &dest, &token, Kind::Db).unwrap_err().starts_with("DB 2번째 접속 정보: "));
        assert!(apply(&to, &dest, &digest_of(&std::fs::read(&dest).unwrap()), &token, Kind::Db).is_err());
        assert!(!to.db.exists());
        // 더 새 판이 만든 안쪽 글은 읽지 않는다.
        file.db.as_mut().unwrap().pop();
        file.version = VERSION + 1;
        let (mut newer, token) = seal(&file, Kind::Db).unwrap();
        newer.version = VERSION;
        write_file(&dest, &newer).unwrap();
        assert!(preview(&to, &dest, &token, Kind::Db).unwrap_err().contains("새 버전"));
        clean(&from);
        clean(&to);
    }

    #[test]
    fn 텍스트로_내보낸_것은_붙여_넣어_가져온다() {
        let from = filled("conn-io-text-from");
        let to = vaults("conn-io-text-to");
        for kind in [Kind::S3, Kind::Ssh, Kind::Db] {
            let (file, _) = gather(&from, kind, &HashMap::new()).unwrap();
            let (text, token) = seal_text(&file).unwrap();
            // 한 줄이고, 머리와 끝 표시 사이는 숫자와 대문자뿐이다(메신저가 서식으로 바꾸지 않게).
            let body = text.strip_prefix(TEXT_PREFIX).and_then(|rest| rest.strip_suffix(TEXT_END)).expect("머리와 끝 표시");
            assert!(body.bytes().all(|b| ALPHABET.contains(&b)), "{text}");
            assert!(text.len() < 700, "작은 접속 정보는 메시지 하나에 들어간다: {}", text.len());
            // 메신저가 줄을 나누고 앞뒤에 글을 붙이거나 소문자로 바꿔도 읽는다.
            let wrapped: String = text.to_lowercase().as_bytes().chunks(40).map(|line| String::from_utf8_lossy(line).into_owned()).collect::<Vec<_>>().join("\r\n  ");
            let pasted = format!("[오후 3:02] 홍길동: {wrapped} 입니다");
            let seen = super::preview(&to, pasted.as_bytes(), &token, kind).unwrap();
            assert_eq!(seen.kind, kind);
            assert_eq!(super::apply(&to, pasted.as_bytes(), &seen.digest, &token, kind).unwrap(), ImportDone { kind, added: 1, replaced: 0 });
            // 미리 본 뒤에 텍스트가 바뀌었으면 가져오지 않는다.
            assert!(super::apply(&to, text.as_bytes(), &seen.digest, &token, kind).unwrap_err().contains("바뀌었습니다"));
            // 텍스트를 파일로 저장해 두었어도 열린다.
            let saved = from.s3.with_file_name("text.txt");
            std::fs::write(&saved, format!("{}{text}\n", s3_vault::BOM)).unwrap();
            assert_eq!(preview(&to, &saved, &token, kind).unwrap().kind, kind);
            // 다른 토큰, 잘린 텍스트, 글자가 바뀐 텍스트, 다른 글자가 섞인 텍스트는 까닭을 알린다.
            let (_, other) = seal_text(&file).unwrap();
            assert!(super::preview(&to, text.as_bytes(), &other, kind).unwrap_err().contains("맞지 않거나"));
            assert!(super::preview(&to, &text.as_bytes()[..text.len() - 30], &token, kind).unwrap_err().contains("끝까지 복사되지"));
            let mut changed = text.clone().into_bytes();
            let at = TEXT_PREFIX.len() + 80;
            changed[at] = if changed[at] == b'A' { b'B' } else { b'A' };
            assert!(super::preview(&to, &changed, &token, kind).unwrap_err().contains("맞지 않거나"));
            let mut head = text.clone().into_bytes();
            head[TEXT_PREFIX.len() + 2] ^= 1; // 표시 바이트 쪽을 건드린다.
            assert!(super::preview(&to, &head, &token, kind).is_err());
            assert!(super::preview(&to, text.replace(TEXT_END, "한글:end").as_bytes(), &token, kind).unwrap_err().contains("다른 글자"));
            // 보이지 않는 글자가 끼었거나 UTF-16으로 저장한 파일이어도 읽는다.
            let unseen: String = text.chars().enumerate().flat_map(|(i, c)| if i % 30 == 29 { vec!['\u{200B}', c, '\u{00AD}'] } else { vec![c] }).collect();
            assert_eq!(super::preview(&to, unseen.as_bytes(), &token, kind).unwrap().kind, kind);
            for little in [true, false] {
                let mut wide = if little { vec![0xFF, 0xFE] } else { vec![0xFE, 0xFF] };
                for unit in format!("{text}\r\n").encode_utf16() {
                    wide.extend_from_slice(&if little { unit.to_le_bytes() } else { unit.to_be_bytes() });
                }
                assert_eq!(super::preview(&to, &wide, &token, kind).unwrap().kind, kind);
            }
        }
        assert_eq!((s3_vault::list_at(&to.s3).unwrap().len(), ssh_vault::list_at(&to.ssh).unwrap().hosts.len(), db_vault::list_at(&to.db).unwrap().len()), (1, 1, 1));
        assert_eq!(db_vault::open_at(&to.db, &db_vault::list_at(&to.db).unwrap()[0].id).unwrap().password.as_deref().map(String::as_str), Some("db-pw#1"));
        // 파일의 내용(JSON 봉투)을 붙여 넣어도 열린다.
        let (file, _) = gather(&from, Kind::Db, &HashMap::new()).unwrap();
        let (sealed, token) = seal(&file, Kind::Db).unwrap();
        let json = serde_json::to_string_pretty(&sealed).unwrap();
        assert_eq!(super::preview(&to, &source(None, Some(&json)).unwrap(), &token, Kind::Db).unwrap().db.len(), 1);
        // 아무것도 주지 않았거나 내보낸 것이 아니면 알린다.
        assert!(source(None, Some("  ")).unwrap_err().contains("붙여 넣으세요"));
        assert!(source(Some(""), None).is_err());
        assert!(super::preview(&to, "안녕하세요".as_bytes(), &token, Kind::Db).unwrap_err().contains("내보낸 접속 정보가 아닙니다"));
        // 더 새 판의 텍스트.
        let mut newer = vec![9u8, 0];
        newer.extend_from_slice(&[0u8; 64]);
        let newer = format!("{TEXT_PREFIX}{}{TEXT_END}", base32(&newer));
        assert!(super::preview(&to, newer.as_bytes(), &token, Kind::Db).unwrap_err().contains("새 버전"));
        clean(&from);
        clean(&to);
    }

    #[test]
    fn base32는_아무_길이나_적고_읽는다() {
        for len in [0usize, 1, 2, 3, 4, 5, 6, 31, 32, 33, 257] {
            let bytes: Vec<u8> = (0..len).map(|i| (i * 131 + 7) as u8).collect();
            let text = base32(&bytes);
            let (back, count) = base32_bytes(&text).unwrap();
            assert_eq!(count, text.len());
            assert_eq!(&back[..], &bytes[..], "{len}");
        }
        assert!(base32_bytes("AB!").is_none());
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
