//! Java 프로젝트 항목: 도구(JDK·jdtls·Maven) 찾기, jdtls 설치, 프로젝트 정보(pom.xml), 분석 서버(jdtls) 띄우기, 프로젝트 폴더 감시.
//!
//! - 분석 서버는 Eclipse JDT Language Server(jdtls)다. 앱에 싣지 않고, 사용자가 [설치]를 누르면 `download.eclipse.org`에서 받아
//!   sha256을 확인한 뒤 `%LOCALAPPDATA%\cypher\jdtls\<판>\`에 푼다(판·주소·해시는 아래에 고정).
//! - jdtls는 사용자의 JDK(21 이상)로 띄운다. 서버 중계(작업 개체, 프레임 읽기·쓰기, 종료 알림)와 서버 수 한도는
//!   `rust_ide.rs`의 것을 함께 쓴다(`relay`). 파일 읽기·쓰기·stamp, `rust_lsp_send/stop/reset`도 Java가 그대로 쓴다.
//! - jdtls는 디스크의 변경을 스스로 알아채지 못한다. 서버를 띄울 때 프로젝트 폴더를 감시하는 스레드(`ReadDirectoryChangesW`)를
//!   함께 띄워, `.java`·`pom.xml`·폴더의 변경을 0.3초쯤 묶어 같은 채널로 화면에 알린다(`{"$cypher":"files",…}`). 화면이 그것을
//!   `workspace/didChangeWatchedFiles`로 서버에 넘긴다. 서버가 끝나면 감시도 끝난다.
//! - 같은 프로젝트로 jdtls를 둘 띄우지 않는다(같은 `-data` 폴더를 함께 쓰면 자료가 깨진다. jdtls는 막지 않는다).
//! - 순수 로직(pom 읽기, JDK 판, tar, 경로 검사)은 `cypher_core::java_ide`에 있다.

use crate::rust_ide::{self as rust, blocking, control, err, lock, Seat, CREATE_NO_WINDOW, LSP_GENERATION, MAX_SERVERS};
use cypher_core::java_ide::{self as core, TarKind, WatchKind};
use cypher_core::rust_ide::{plain_path, share_of, within};
use serde::Serialize;
use sha2::{Digest, Sha256, Sha512};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tauri::ipc::{Channel, InvokeResponseBody};

/// 받아 쓰는 jdtls의 판·주소·크기·sha256(SPIKE 2.1에서 확인한 것).
const JDTLS_VERSION: &str = "1.64.0";
const JDTLS_URL: &str = "https://download.eclipse.org/jdtls/milestones/1.64.0/jdt-language-server-1.64.0-202612071418.tar.gz";
const JDTLS_SIZE: u64 = 50_600_952;
const JDTLS_SHA256: &str = "3621cbc4649c676873676bfde8bcf07bf3ed08da19e04bd98ab8aff5debdf6fd";
/// jdtls가 도는 가장 낮은 자바 판.
const MIN_JDK: u32 = 21;
/// 푼 파일 크기의 합과 항목 수의 한도(압축 폭탄 막기). jdtls 1.64.0은 약 60MB, 항목 수백 개다.
const MAX_UNPACKED: u64 = 600 << 20;
const MAX_ENTRIES: usize = 20_000;
/// 이만큼 쓰지 않은 프로젝트의 분석 자료 폴더는 치운다(폴더마다 50~80MB).
const DATA_KEEP: Duration = Duration::from_secs(30 * 24 * 3600);
/// 같은 프로젝트의 앞 서버가 끝나기를 기다리는 시간(Lombok을 켜며 다시 띄울 때 등).
const BUSY_WAIT: Duration = Duration::from_secs(10);
/// 감시한 변경을 묶어 보내는 간격.
const WATCH_BATCH: Duration = Duration::from_millis(300);
/// 한 번에 보낼 변경 수의 한도. 넘으면(git checkout 등) 뿌리 폴더가 바뀐 것 하나로 알린다.
const WATCH_MAX: usize = 2000;

/// 설치 중인지(한 번에 하나).
static INSTALLING: AtomicBool = AtomicBool::new(false);
/// 분석 서버가 떠 있는(또는 띄우는 중인) 프로젝트의 열쇠.
static BUSY: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);

fn data_dir() -> Result<PathBuf, String> {
    crate::data_dir().ok_or_else(|| "LOCALAPPDATA 폴더를 찾지 못했습니다.".to_string())
}

/// 경로를 보통 글로(`\\?\` 앞붙이를 뗀다).
fn text_of(path: &Path) -> String {
    plain_path(&path.to_string_lossy())
}

// ───────────────────────── JDK ─────────────────────────

#[derive(Serialize, Clone)]
pub struct Jdk {
    home: String,
    version: String,
    major: u32,
    /// 어디서 찾았는지: `chosen`(사용자가 고름) · `JAVA_HOME` · `PATH` · `found`(흔한 자리)
    source: &'static str,
}

/// 화면이 준 JDK 폴더를 검사한다: 전체 경로, 공유 폴더 아님, `.`·`..` 없음, `bin\java.exe`와 `release`가 있음.
fn check_jdk(home: &str, source: &'static str) -> Result<Jdk, String> {
    if share_of(home).is_some() {
        return Err("공유 폴더(네트워크)의 JDK는 쓰지 않습니다.".into());
    }
    let path = PathBuf::from(home);
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::CurDir | Component::ParentDir)) {
        return Err("JDK 폴더가 전체 경로가 아닙니다.".into());
    }
    let canonical = fs::canonicalize(&path).map_err(|_| format!("폴더가 없습니다: {home}"))?;
    if !canonical.join("bin").join("java.exe").is_file() {
        return Err(format!("JDK 폴더가 아닙니다(bin\\java.exe가 없습니다): {home}"));
    }
    let release = canonical.join("release");
    let meta = fs::metadata(&release).map_err(|_| format!("JDK 폴더가 아닙니다(release 파일이 없습니다): {home}"))?;
    if meta.len() > 64 << 10 {
        return Err("JDK의 release 파일이 너무 큽니다.".into());
    }
    let text = fs::read_to_string(&release).map_err(err)?;
    let (version, major) = core::jdk_release_version(&text).ok_or_else(|| format!("JDK 판을 읽지 못했습니다: {home}"))?;
    Ok(Jdk { home: text_of(&canonical), version, major, source })
}

/// 이 PC에서 JDK 후보를 찾는다(찾는 차례대로, 같은 폴더는 한 번만).
fn find_jdks() -> Vec<Jdk> {
    let mut found: Vec<Jdk> = Vec::new();
    let mut push = |jdk: Jdk| {
        if !found.iter().any(|f| f.home.eq_ignore_ascii_case(&jdk.home)) {
            found.push(jdk);
        }
    };
    if let Some(home) = std::env::var_os("JAVA_HOME") {
        if let Ok(jdk) = check_jdk(&home.to_string_lossy(), "JAVA_HOME") {
            push(jdk);
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let java = dir.join("java.exe");
            if !java.is_file() {
                continue;
            }
            // Oracle의 javapath처럼 링크로 둔 것은 실제 자리를 따라간다.
            let real = fs::canonicalize(&java).unwrap_or(java);
            if let Some(home) = real.parent().and_then(Path::parent) {
                if let Ok(jdk) = check_jdk(&text_of(home), "PATH") {
                    push(jdk);
                }
            }
        }
    }
    let mut bases: Vec<(PathBuf, Option<&str>)> = Vec::new();
    for var in ["ProgramFiles", "ProgramW6432"] {
        if let Some(pf) = std::env::var_os(var).map(PathBuf::from) {
            bases.push((pf.join("Java"), None));
            bases.push((pf.join("Eclipse Adoptium"), None));
            bases.push((pf.join("Microsoft"), Some("jdk-")));
            bases.push((pf.join("Zulu"), None));
            bases.push((pf.join("Amazon Corretto"), None));
        }
    }
    if let Some(profile) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
        bases.push((profile.join(".jdks"), None));
    }
    for (base, prefix) in bases {
        let Ok(entries) = fs::read_dir(&base) else { continue };
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter(|e| prefix.is_none_or(|p| e.file_name().to_string_lossy().to_ascii_lowercase().starts_with(p)))
            .map(|e| e.path())
            .collect();
        dirs.sort();
        dirs.reverse(); // 대개 판 이름이라 새 것이 앞에 오게
        for dir in dirs.into_iter().take(32) {
            if let Ok(jdk) = check_jdk(&text_of(&dir), "found") {
                push(jdk);
            }
        }
    }
    found
}

// ───────────────────────── jdtls ─────────────────────────

fn jdtls_dir() -> Result<PathBuf, String> {
    Ok(data_dir()?.join("jdtls").join(JDTLS_VERSION))
}

/// jdtls 폴더 안의 실행 jar(`plugins\org.eclipse.equinox.launcher_*.jar`).
fn launcher(dir: &Path) -> Option<PathBuf> {
    fs::read_dir(dir.join("plugins")).ok()?.flatten().map(|e| e.path()).find(|path| {
        let name = path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        name.starts_with("org.eclipse.equinox.launcher_") && name.ends_with(".jar") && path.is_file()
    })
}

/// 설치된 jdtls 폴더(실행 jar와 Windows 설정이 있는 것). 없으면 None.
fn installed_jdtls() -> Option<PathBuf> {
    let dir = jdtls_dir().ok()?;
    (launcher(&dir).is_some() && dir.join("config_win").join("config.ini").is_file()).then_some(dir)
}

// ───────────────────────── Maven ─────────────────────────

#[derive(Serialize, Clone)]
pub struct Maven {
    /// `wrapper`(프로젝트의 mvnw.cmd) · `path`(PATH·MAVEN_HOME·M2_HOME의 mvn.cmd) · `cypher`(Cypher가 받아 둔 것)
    kind: &'static str,
    path: String,
}

/// 쓸 Maven을 찾는다(1절의 차례). 실행은 2단계가 한다.
fn find_maven(root: Option<&Path>) -> Option<Maven> {
    if let Some(root) = root {
        let mut up = Some(root);
        for _ in 0..16 {
            let Some(dir) = up else { break };
            let wrapper = dir.join("mvnw.cmd");
            if wrapper.is_file() {
                return Some(Maven { kind: "wrapper", path: text_of(&wrapper) });
            }
            // 위쪽은 pom.xml이 있는 동안만 올라간다(여러 모듈 프로젝트의 뿌리까지).
            up = dir.parent().filter(|p| p.join("pom.xml").is_file());
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let mvn = dir.join("mvn.cmd");
            if mvn.is_file() {
                return Some(Maven { kind: "path", path: text_of(&mvn) });
            }
        }
    }
    for var in ["MAVEN_HOME", "M2_HOME"] {
        if let Some(home) = std::env::var_os(var).map(PathBuf::from) {
            let mvn = home.join("bin").join("mvn.cmd");
            if mvn.is_file() {
                return Some(Maven { kind: "path", path: text_of(&mvn) });
            }
        }
    }
    let base = data_dir().ok()?.join("maven");
    let mut dirs: Vec<PathBuf> = fs::read_dir(&base).ok()?.flatten().map(|e| e.path()).collect();
    dirs.sort();
    dirs.into_iter().rev().map(|d| d.join("bin").join("mvn.cmd")).find(|p| p.is_file()).map(|p| Maven { kind: "cypher", path: text_of(&p) })
}

// ───────────────────────── 도구 상태 ─────────────────────────

#[derive(Serialize)]
pub struct Tools {
    /// 쓸 JDK(자바 21 이상). 없으면 None.
    jdk: Option<Jdk>,
    /// 고른 JDK를 쓸 수 없거나 21 이상을 찾지 못한 까닭.
    jdk_problem: Option<String>,
    /// 찾은 JDK들(고를 때 보인다).
    candidates: Vec<Jdk>,
    /// 설치된 jdtls 폴더.
    jdtls: Option<String>,
    jdtls_version: &'static str,
    /// jdtls를 설치하는 중이다.
    installing: bool,
    maven: Option<Maven>,
    /// Cypher가 받는 Maven의 판과, 그것을 설치하는 중인지.
    maven_version: &'static str,
    maven_installing: bool,
    min_jdk: u32,
}

/// JDK·jdtls·Maven의 상태. `jdk`는 사용자가 고른 JDK 폴더(없으면 자동으로 찾는다), `root`는 Maven 래퍼를 찾을 프로젝트 폴더.
#[tauri::command]
pub async fn java_tools(jdk: Option<String>, root: Option<String>) -> Result<Tools, String> {
    blocking(move || {
        let mut problem = None;
        let mut chosen = None;
        if let Some(home) = jdk.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            match check_jdk(home, "chosen") {
                Ok(found) if found.major >= MIN_JDK => chosen = Some(found),
                Ok(found) => problem = Some(format!("고른 JDK는 자바 {}입니다. 분석 서버(jdtls)는 자바 {MIN_JDK} 이상에서 돕니다.", found.major)),
                Err(e) => problem = Some(format!("고른 JDK 폴더를 쓸 수 없습니다: {e}")),
            }
        }
        let candidates = find_jdks();
        let jdk = chosen.or_else(|| candidates.iter().find(|j| j.major >= MIN_JDK).cloned());
        if jdk.is_none() && problem.is_none() {
            problem = Some(match candidates.iter().map(|j| j.major).max() {
                Some(best) => format!("자바 {MIN_JDK} 이상의 JDK가 필요합니다(찾은 것 가운데 가장 높은 판: {best})."),
                None => format!("JDK를 찾지 못했습니다. 자바 {MIN_JDK} 이상의 JDK를 설치하거나 폴더를 고르세요."),
            });
        }
        let root = root.map(PathBuf::from).filter(|p| p.is_absolute() && p.is_dir() && share_of(&p.to_string_lossy()).is_none());
        Ok(Tools {
            jdk,
            jdk_problem: problem,
            candidates,
            jdtls: installed_jdtls().map(|p| text_of(&p)),
            jdtls_version: JDTLS_VERSION,
            installing: INSTALLING.load(Ordering::SeqCst),
            maven: find_maven(root.as_deref()),
            maven_version: MAVEN_VERSION,
            maven_installing: MAVEN_INSTALLING.load(Ordering::SeqCst),
            min_jdk: MIN_JDK,
        })
    })
    .await
}

// ───────────────────────── 설치 ─────────────────────────

/// 설치가 끝나면(성공·실패 모두) 표시를 내린다. jdtls와 Maven은 따로 센다(둘을 함께 받을 수 있다).
struct Installing(&'static AtomicBool);

impl Installing {
    fn take(flag: &'static AtomicBool) -> Option<Installing> {
        flag.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).ok().map(|_| Installing(flag))
    }
}

impl Drop for Installing {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

fn megabytes(bytes: u64) -> String {
    format!("{:.1}MB", bytes as f64 / 1_048_576.0)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// 받을 것: 주소, 크기, 해시(sha256이나 sha512, 16진수 소문자).
struct Download {
    what: &'static str,
    url: &'static str,
    size: u64,
    sha256: Option<&'static str>,
    sha512: Option<&'static str>,
}

/// 파일을 받아 `to`에 저장하며 크기와 해시를 확인한다. 진행을 5%마다 알린다.
fn download(spec: &Download, to: &Path, say: &dyn Fn(String)) -> Result<(), String> {
    let what = spec.what;
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(10)).timeout_read(Duration::from_secs(60)).redirects(5).build();
    say(format!("내려받는 중: {}", spec.url));
    let response = agent.get(spec.url).set("User-Agent", "Cypher").call().map_err(|e| format!("{what}을(를) 내려받지 못했습니다: {e}"))?;
    let mut reader = response.into_reader().take(spec.size + 1);
    let mut file = fs::File::create(to).map_err(err)?;
    let mut sha256 = Sha256::new();
    let mut sha512 = Sha512::new();
    let mut total = 0u64;
    let mut buf = vec![0u8; 64 * 1024];
    let step = |n: u64| n.saturating_mul(20) / spec.size.max(1);
    loop {
        let read = reader.read(&mut buf).map_err(|e| format!("내려받는 중에 연결이 끊겼습니다: {e}"))?;
        if read == 0 {
            break;
        }
        if step(total + read as u64) != step(total) {
            let now = total + read as u64;
            say(format!("받는 중… {} / {} ({}%)", megabytes(now), megabytes(spec.size), now * 100 / spec.size.max(1)));
        }
        total += read as u64;
        sha256.update(&buf[..read]);
        sha512.update(&buf[..read]);
        file.write_all(&buf[..read]).map_err(err)?;
    }
    file.flush().map_err(err)?;
    if total != spec.size {
        return Err(format!("받은 파일의 크기가 다릅니다({total}바이트, 기대한 크기 {}바이트).", spec.size));
    }
    if let Some(expected) = spec.sha256 {
        if hex(&sha256.finalize()) != expected {
            return Err("받은 파일의 sha256이 맞지 않아 설치하지 않았습니다.".into());
        }
        say("sha256을 확인했습니다.".into());
    }
    if let Some(expected) = spec.sha512 {
        if hex(&sha512.finalize()) != expected {
            return Err("받은 파일의 sha512가 맞지 않아 설치하지 않았습니다.".into());
        }
        say("sha512를 확인했습니다.".into());
    }
    Ok(())
}

fn download_jdtls(to: &Path, say: &dyn Fn(String)) -> Result<(), String> {
    download(&Download { what: "jdtls", url: JDTLS_URL, size: JDTLS_SIZE, sha256: Some(JDTLS_SHA256), sha512: None }, to, say)
}

/// tar.gz를 `to` 폴더에 푼다. 압축 안의 경로가 밖으로 나가거나 쓸 수 없는 이름이면 멈춘다. 링크·장치는 풀지 않는다.
fn unpack(archive: &Path, to: &Path) -> Result<(), String> {
    fs::create_dir_all(to).map_err(err)?;
    let file = fs::File::open(archive).map_err(err)?;
    let gz = flate2::read::GzDecoder::new(std::io::BufReader::new(file));
    let mut written = 0u64;
    let mut entries = 0usize;
    core::tar_walk(gz, |entry, data| {
        entries += 1;
        if entries > MAX_ENTRIES {
            return Err(std::io::Error::other("압축 안의 항목이 너무 많습니다"));
        }
        let Some(parts) = core::safe_relative(&entry.path) else {
            return Err(std::io::Error::other(format!("압축 안에 쓸 수 없는 경로가 있습니다: {}", entry.path)));
        };
        if parts.is_empty() {
            return Ok(());
        }
        let target = parts.iter().fold(to.to_path_buf(), |path, part| path.join(part));
        match entry.kind {
            TarKind::Dir => fs::create_dir_all(&target),
            TarKind::File => {
                written += entry.size;
                if written > MAX_UNPACKED {
                    return Err(std::io::Error::other("푼 파일이 너무 큽니다"));
                }
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)?;
                }
                let mut out = fs::File::create(&target)?;
                std::io::copy(data, &mut out)?;
                Ok(())
            }
            TarKind::Link | TarKind::Other => Ok(()),
        }
    })
    .map_err(|e| format!("압축을 풀지 못했습니다: {e}"))
}

/// 지난번에 끝나지 못한 설치의 작업 폴더(하루 넘은 것)를 치운다.
fn clean_work(base: &Path) {
    let Ok(entries) = fs::read_dir(base) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with(".work-") {
            continue;
        }
        let old = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > Duration::from_secs(24 * 3600));
        if old {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// zip(메모리에 읽어 둔 것)을 `to` 폴더에 푼다. 압축 안의 경로가 밖으로 나가거나 쓸 수 없는 이름이면 멈춘다.
/// 링크는 풀지 않고, 저장·deflate가 아닌 압축 방식이나 CRC가 맞지 않는 항목이 있으면 멈춘다.
fn unzip(data: &[u8], to: &Path, max_total: u64) -> Result<(), String> {
    let entries = core::zip_entries(data)?;
    if entries.len() > MAX_ENTRIES {
        return Err("압축 안의 항목이 너무 많습니다".into());
    }
    fs::create_dir_all(to).map_err(err)?;
    let mut written = 0u64;
    for entry in entries {
        let Some(parts) = core::safe_relative(&entry.name) else {
            return Err(format!("압축 안에 쓸 수 없는 경로가 있습니다: {}", entry.name));
        };
        if parts.is_empty() || entry.link {
            continue;
        }
        let target = parts.iter().fold(to.to_path_buf(), |path, part| path.join(part));
        if entry.dir {
            fs::create_dir_all(&target).map_err(err)?;
            continue;
        }
        written = written.saturating_add(entry.size);
        if written > max_total {
            return Err("푼 파일이 너무 큽니다".into());
        }
        let raw = &data[entry.data_start..entry.data_start + entry.compressed as usize];
        let body = match entry.method {
            0 => raw.to_vec(),
            8 => {
                let mut out = Vec::with_capacity(entry.size.min(64 << 20) as usize);
                flate2::read::DeflateDecoder::new(raw)
                    .take(entry.size + 1)
                    .read_to_end(&mut out)
                    .map_err(|e| format!("압축을 풀지 못했습니다({}): {e}", entry.name))?;
                out
            }
            other => return Err(format!("풀 수 없는 압축 방식입니다({other}): {}", entry.name)),
        };
        let mut crc = flate2::Crc::new();
        crc.update(&body);
        if body.len() as u64 != entry.size || crc.sum() != entry.crc {
            return Err(format!("압축 안의 파일이 깨졌습니다: {}", entry.name));
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(err)?;
        }
        fs::write(&target, &body).map_err(|e| format!("{}을(를) 쓰지 못했습니다: {e}", target.display()))?;
    }
    Ok(())
}

/// Cypher가 받는 Maven(1절: 프로젝트에 래퍼가 없고 PATH에도 없을 때). 판을 고정한다(maven-metadata의 latest는 rc일 수 있다).
const MAVEN_VERSION: &str = "3.10.2";
const MAVEN_URL: &str = "https://repo.maven.apache.org/maven2/org/apache/maven/apache-maven/3.10.2/apache-maven-3.10.2-bin.zip";
const MAVEN_SIZE: u64 = 9_389_985;
const MAVEN_SHA512: &str = "a24007fbf26eb885de8ba07c54fa05bb12e97082d16bfcd37283708b9db60232768435a0165ef0ed7c1309af843c11bf797f9959b9ca0a7343b055a165d8761c";
static MAVEN_INSTALLING: AtomicBool = AtomicBool::new(false);

/// Cypher가 받은 Maven의 폴더(`%LOCALAPPDATA%\cypher\maven\apache-maven-<판>`).
fn maven_dir() -> Result<PathBuf, String> {
    Ok(data_dir()?.join("maven").join(format!("apache-maven-{MAVEN_VERSION}")))
}

/// Maven을 받아 `%LOCALAPPDATA%\cypher\maven`에 놓는다. 설치한 `mvn.cmd`의 경로.
fn install_maven(say: &dyn Fn(String)) -> Result<String, String> {
    let _installing = Installing::take(&MAVEN_INSTALLING).ok_or("이미 Maven을 설치하는 중입니다.")?;
    let target = maven_dir()?;
    if target.join("bin").join("mvn.cmd").is_file() {
        say(format!("이미 설치되어 있습니다: {}", target.display()));
        return Ok(text_of(&target.join("bin").join("mvn.cmd")));
    }
    let base = data_dir()?.join("maven");
    fs::create_dir_all(&base).map_err(err)?;
    clean_work(&base);
    let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let work = base.join(format!(".work-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&work).map_err(err)?;
    let result = (|| -> Result<(), String> {
        let archive = work.join("maven.zip");
        download(&Download { what: "Maven", url: MAVEN_URL, size: MAVEN_SIZE, sha256: None, sha512: Some(MAVEN_SHA512) }, &archive, say)?;
        say("푸는 중…".into());
        let data = fs::read(&archive).map_err(err)?;
        let out = work.join("out");
        unzip(&data, &out, 64 << 20)?;
        let inner = out.join(format!("apache-maven-{MAVEN_VERSION}"));
        if !inner.join("bin").join("mvn.cmd").is_file() || !inner.join("boot").is_dir() {
            return Err("받은 Maven에 bin\\mvn.cmd나 boot 폴더가 없습니다.".into());
        }
        if target.exists() {
            fs::remove_dir_all(&target).map_err(|e| format!("옛 Maven 폴더를 치우지 못했습니다: {e}"))?;
        }
        fs::rename(&inner, &target).map_err(|e| format!("Maven을 제자리에 놓지 못했습니다: {e}"))?;
        Ok(())
    })();
    let _ = fs::remove_dir_all(&work);
    result?;
    let mvn = target.join("bin").join("mvn.cmd");
    say(format!("설치했습니다: {}", mvn.display()));
    crate::log(&format!("Maven을 설치했습니다(판 {MAVEN_VERSION}): {}", target.display()));
    Ok(text_of(&mvn))
}

/// 도구를 설치한다(사용자가 [설치]를 눌렀을 때만 화면이 부른다). `what`: `jdtls`·`maven`. 진행은 `on_output`으로 한 줄씩 알린다.
/// 임시 폴더에 받아 풀고, 다 되면 이름을 바꿔 놓는다(중간에 끊겨도 반쯤 깔린 것을 쓰지 않게). 설치한 폴더(Maven은 mvn.cmd)를 돌려준다.
#[tauri::command]
pub async fn java_install(what: String, on_output: Channel<String>) -> Result<String, String> {
    if what == "maven" {
        return blocking(move || {
            let say = |line: String| {
                let _ = on_output.send(line);
            };
            install_maven(&say)
        })
        .await;
    }
    if what != "jdtls" {
        return Err(format!("설치할 수 없는 것입니다: {what}"));
    }
    blocking(move || {
        let _installing = Installing::take(&INSTALLING).ok_or("이미 설치하는 중입니다.")?;
        let say = |line: String| {
            let _ = on_output.send(line);
        };
        if let Some(dir) = installed_jdtls() {
            say(format!("이미 설치되어 있습니다: {}", dir.display()));
            return Ok(text_of(&dir));
        }
        let base = data_dir()?.join("jdtls");
        fs::create_dir_all(&base).map_err(err)?;
        clean_work(&base);
        let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let work = base.join(format!(".work-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&work).map_err(err)?;
        let result = (|| -> Result<PathBuf, String> {
            let archive = work.join("jdtls.tar.gz");
            download_jdtls(&archive, &say)?;
            say("푸는 중…".into());
            let out = work.join("out");
            unpack(&archive, &out)?;
            if launcher(&out).is_none() || !out.join("config_win").join("config.ini").is_file() {
                return Err("받은 jdtls에 실행 파일(launcher jar)이나 Windows 설정(config_win)이 없습니다.".into());
            }
            let target = jdtls_dir()?;
            if target.exists() {
                // 반쯤 남은 폴더(옛 판의 실패 등): 설치된 것이 아니므로 치우고 놓는다.
                fs::remove_dir_all(&target).map_err(|e| format!("옛 jdtls 폴더를 치우지 못했습니다: {e}"))?;
            }
            fs::rename(&out, &target).map_err(|e| format!("jdtls를 제자리에 놓지 못했습니다: {e}"))?;
            Ok(target)
        })();
        let _ = fs::remove_dir_all(&work);
        let target = result?;
        say(format!("설치했습니다: {}", target.display()));
        crate::log(&format!("jdtls {JDTLS_VERSION}을 설치했습니다: {}", target.display()));
        Ok(text_of(&target))
    })
    .await
}

// ───────────────────────── 프로젝트 정보 ─────────────────────────

#[derive(Serialize, Default)]
pub struct JavaProject {
    /// 그 폴더에 pom.xml이 있는지.
    pom: bool,
    /// pom.xml을 읽지 못한 까닭.
    error: Option<String>,
    group_id: Option<String>,
    artifact_id: Option<String>,
    name: Option<String>,
    packaging: Option<String>,
    /// 이 pom의 모듈(여러 모듈 프로젝트의 뿌리면 비어 있지 않다).
    modules: Vec<String>,
    /// 이 폴더를 모듈로 둔 위쪽 프로젝트 가운데 맨 위의 폴더(이 폴더가 여러 모듈 프로젝트의 한 모듈이면).
    aggregator: Option<String>,
    /// 그 폴더에 pom.xml이 없을 때, 위쪽에서 가장 가까운 pom.xml의 폴더.
    parent_pom: Option<String>,
    spring_boot: bool,
    /// 의존성에 Lombok이 있다.
    lombok: bool,
    /// pom에 적힌 자바 판(정수).
    java_version: Option<u32>,
    /// 이 프로젝트(또는 여러 모듈의 뿌리)에 mvnw.cmd가 있다.
    mvnw: bool,
    /// 이 프로젝트에 함께 적용되는 Maven 설정이 있는 위쪽 폴더들(가까운 것부터): 부모 pom(`pom.xml`), `.mvn\`.
    /// 화면은 이 폴더들을 모두 이미 신뢰했을 때만 새 프로젝트를 묻지 않고 신뢰한다.
    upper: Vec<String>,
}

/// pom.xml을 읽는다(크기 제한).
fn read_pom_at(dir: &Path) -> Result<core::Pom, String> {
    let path = dir.join("pom.xml");
    let meta = fs::metadata(&path).map_err(err)?;
    if meta.len() > 8 << 20 {
        return Err("pom.xml이 너무 큽니다".into());
    }
    let bytes = fs::read(&path).map_err(err)?;
    core::read_pom(&String::from_utf8_lossy(&bytes))
}

/// 두 경로가 같은지(대소문자·구분자·끝의 `\` 무시. 정규화하지 않은 글로 견준다).
fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        let mut parts: Vec<String> = Vec::new();
        for c in p.components() {
            match c {
                Component::ParentDir => {
                    parts.pop();
                }
                Component::CurDir | Component::RootDir => {}
                other => parts.push(other.as_os_str().to_string_lossy().to_lowercase()),
            }
        }
        parts
    };
    norm(a) == norm(b)
}

/// `dir`을 모듈로 둔 위쪽 pom이 있는 폴더(4단계 위까지 본다).
fn aggregator_of(dir: &Path) -> Option<PathBuf> {
    let mut up = dir.parent();
    for _ in 0..4 {
        let candidate = up?;
        if candidate.join("pom.xml").is_file() {
            if let Ok(pom) = read_pom_at(candidate) {
                if pom.modules.iter().any(|m| same_path(&candidate.join(m.replace('/', "\\")), dir)) {
                    return Some(candidate.to_path_buf());
                }
            }
        }
        up = candidate.parent();
    }
    None
}

/// 프로젝트 폴더를 알아본다: pom.xml, 이름, 모듈, 위쪽의 여러 모듈 프로젝트, Spring Boot, 자바 판, 위쪽의 Maven 설정.
#[tauri::command]
pub async fn java_project_info(root: String) -> Result<JavaProject, String> {
    blocking(move || {
        if share_of(&root).is_some() {
            return Err("공유 폴더(네트워크)의 프로젝트는 열지 않습니다.".into());
        }
        let root = PathBuf::from(&root);
        if !root.is_absolute() || !root.is_dir() {
            return Err(format!("폴더가 없습니다: {}", root.display()));
        }
        let mut info = JavaProject::default();
        if root.join("pom.xml").is_file() {
            info.pom = true;
            match read_pom_at(&root) {
                Ok(pom) => {
                    info.group_id = pom.group_id;
                    info.artifact_id = pom.artifact_id;
                    info.name = pom.name;
                    info.packaging = pom.packaging;
                    info.modules = pom.modules;
                    info.spring_boot = pom.spring_boot;
                    info.lombok = pom.lombok;
                    info.java_version = pom.java_version;
                }
                Err(e) => info.error = Some(e),
            }
            // 맨 위의 여러 모듈 프로젝트까지 올라간다.
            let mut top = None;
            let mut at = root.clone();
            for _ in 0..8 {
                let Some(up) = aggregator_of(&at) else { break };
                top = Some(up.clone());
                at = up;
            }
            info.aggregator = top.map(|p| p.to_string_lossy().into_owned());
        }
        // 위쪽 폴더를 드라이브 맨 위까지 본다.
        let mut up = root.parent();
        for _ in 0..64 {
            let Some(dir) = up else { break };
            let has_pom = dir.join("pom.xml").is_file();
            if has_pom && !info.pom && info.parent_pom.is_none() {
                info.parent_pom = Some(dir.to_string_lossy().into_owned());
            }
            if has_pom || dir.join(".mvn").is_dir() {
                info.upper.push(dir.to_string_lossy().into_owned());
            }
            up = dir.parent();
        }
        let base = info.aggregator.as_ref().map(PathBuf::from).unwrap_or_else(|| root.clone());
        info.mvnw = root.join("mvnw.cmd").is_file() || base.join("mvnw.cmd").is_file();
        Ok(info)
    })
    .await
}

// ───────────────────────── 분석 서버 ─────────────────────────

#[derive(Serialize)]
pub struct JavaLspStarted {
    handle: u32,
    pid: u32,
    /// jdtls 폴더와 판.
    path: String,
    version: String,
    /// 프로젝트 폴더를 감시하고 있다(못 걸었으면 거짓: 화면이 아는 변경만 서버에 알린다).
    watching: bool,
    /// 이 프로젝트의 분석 자료 폴더.
    data: String,
}

/// 띄운 서버의 프로젝트 열쇠를 내놓는다(서버가 끝났거나 띄우지 못했을 때).
struct Busy(String);

impl Busy {
    /// 같은 프로젝트의 서버가 없으면 잡는다. 있으면 끝나기를 잠깐 기다린다.
    fn take(key: &str) -> Option<Busy> {
        let deadline = Instant::now() + BUSY_WAIT;
        loop {
            {
                let mut busy = lock(&BUSY);
                if busy.insert(key.to_string()) {
                    return Some(Busy(key.to_string()));
                }
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        lock(&BUSY).remove(&self.0);
    }
}

/// 30일 넘게 쓰지 않은 분석 자료 폴더를 치운다(떠 있는 서버의 것은 두고).
fn clean_data(base: &Path) {
    let Ok(entries) = fs::read_dir(base) else { return };
    let busy: HashSet<String> = lock(&BUSY).clone();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if busy.contains(&name) || name.len() != 16 || !name.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        let used = fs::metadata(entry.path().join("last-used")).or_else(|_| entry.metadata()).and_then(|m| m.modified()).ok();
        if used.and_then(|t| t.elapsed().ok()).is_some_and(|age| age > DATA_KEEP) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// Lombok jar로 받을 수 있는 경로인지: 전체 경로, 공유 폴더 아님, 이름이 `lombok*.jar`, 실제 파일.
fn check_lombok(path: &str) -> Result<PathBuf, String> {
    if share_of(path).is_some() {
        return Err("lombok: 공유 폴더(네트워크)의 jar는 쓰지 않습니다.".into());
    }
    let given = PathBuf::from(path);
    if !given.is_absolute() || given.components().any(|c| matches!(c, Component::CurDir | Component::ParentDir)) {
        return Err("lombok: 전체 경로가 아닙니다.".into());
    }
    let name = given.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if !name.starts_with("lombok") || !name.ends_with(".jar") {
        return Err("lombok: lombok jar가 아닙니다.".into());
    }
    let canonical = fs::canonicalize(&given).map_err(|_| format!("lombok: 파일이 없습니다: {path}"))?;
    if !canonical.is_file() {
        return Err(format!("lombok: 파일이 아닙니다: {path}"));
    }
    Ok(PathBuf::from(text_of(&canonical)))
}

/// jdtls를 `root`에서 창 없이 띄운다(SPIKE 2.2의 명령). `jdk`는 쓸 JDK 폴더(21 이상), `lombok`은 `-javaagent`로 줄 jar(없으면 생략).
/// 서버의 메시지·끝남은 `rust_lsp_start`와 같은 모양으로 `on_message`에 보내고, 감시한 파일 변경은
/// `{"$cypher":"files","changes":[{"path":…,"type":1|2|3}],"overflow":…}`로 보낸다. 돌려주는 번호로 `rust_lsp_send`·`rust_lsp_stop`을 부른다.
#[tauri::command]
pub async fn java_lsp_start(root: String, jdk: String, lombok: Option<String>, on_message: Channel<InvokeResponseBody>) -> Result<JavaLspStarted, String> {
    let generation = LSP_GENERATION.load(Ordering::SeqCst);
    blocking(move || {
        if share_of(&root).is_some() {
            return Err("공유 폴더(네트워크)의 프로젝트는 분석하지 않습니다.".into());
        }
        let root_path = PathBuf::from(&root);
        if !root_path.is_absolute() || !root_path.is_dir() {
            return Err(format!("폴더가 없습니다: {root}"));
        }
        let jdk = check_jdk(&jdk, "chosen")?;
        if jdk.major < MIN_JDK {
            return Err(format!("분석 서버(jdtls)는 자바 {MIN_JDK} 이상에서 돕니다. 고른 JDK는 자바 {}입니다.", jdk.major));
        }
        let jdtls = installed_jdtls().ok_or("jdtls가 설치되어 있지 않습니다.")?;
        let launcher = launcher(&jdtls).ok_or("jdtls가 설치되어 있지 않습니다.")?;
        let lombok = lombok.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(check_lombok).transpose()?;
        let key = core::project_key(&root);
        let busy = Busy::take(&key).ok_or("이 프로젝트의 분석 서버가 이미 떠 있습니다(같은 프로젝트를 연 다른 항목이 있거나, 앞 서버가 아직 끝나지 않았습니다).")?;
        let seat = Seat::take()
            .ok_or_else(|| format!("분석 서버를 이미 {MAX_SERVERS}개 띄워 두었습니다. 쓰지 않는 프로젝트 항목을 닫은 뒤 다시 해 주세요."))?;

        let base = data_dir()?.join("jdtls-data");
        let dir = base.join(&key);
        let data = dir.join("data");
        let config = dir.join("config");
        fs::create_dir_all(&data).map_err(err)?;
        fs::create_dir_all(&config).map_err(err)?;
        let _ = fs::write(dir.join("project.txt"), root.as_bytes());
        let _ = fs::write(dir.join("last-used"), b"");
        {
            let base = base.clone();
            std::thread::spawn(move || clean_data(&base));
        }

        let java = PathBuf::from(&jdk.home).join("bin").join("java.exe");
        let mut command = Command::new(&java);
        command
            .arg("-Djdk.xml.maxGeneralEntitySizeLimit=0")
            .arg("-Djdk.xml.totalEntitySizeLimit=0")
            .arg("-Declipse.application=org.eclipse.jdt.ls.core.id1")
            .arg("-Dosgi.bundles.defaultStartLevel=4")
            .arg("-Declipse.product=org.eclipse.jdt.ls.core.product")
            .arg("-Dosgi.checkConfiguration=true")
            .arg(format!("-Dosgi.sharedConfiguration.area={}", jdtls.join("config_win").display()))
            .arg("-Dosgi.sharedConfiguration.area.readOnly=true")
            .arg("-Dosgi.configuration.cascaded=true")
            .args(["-Xmx1G", "-Xms100m", "-XX:+UseParallelGC", "-XX:GCTimeRatio=4", "-XX:AdaptiveSizePolicyWeight=90"])
            .arg("-Dsun.zip.disableMemoryMapping=true")
            .arg("--add-modules=ALL-SYSTEM")
            .args(["--add-opens", "java.base/java.util=ALL-UNNAMED", "--add-opens", "java.base/java.lang=ALL-UNNAMED"])
            .arg("-Djava.import.generatesMetadataFilesAtProjectRoot=false")
            .arg("-Djava.lsp.mavensearch.timeout=3")
            .arg("-Dfile.encoding=UTF-8");
        if let Some(jar) = &lombok {
            command.arg(format!("-javaagent:{}", jar.display()));
        }
        command
            .arg("-jar")
            .arg(&launcher)
            .arg("-configuration")
            .arg(&config)
            .arg("-data")
            .arg(&data)
            .current_dir(&root_path)
            .env("JAVA_HOME", &jdk.home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW);
        let child = command.spawn().map_err(|e| format!("jdtls를 띄우지 못했습니다({}): {e}", java.display()))?;

        // 감시: 못 걸면 조용히 없이 돈다.
        let watcher = watch::start(&root_path, on_message.clone());
        let watching = watcher.is_some();
        let on_end: Box<dyn FnOnce() + Send> = Box::new(move || {
            if let Some(watcher) = watcher {
                watcher.stop();
            }
            drop(busy);
        });
        let (handle, pid) = rust::relay(child, "jdtls", generation, seat, on_message, Some(on_end))?;
        Ok(JavaLspStarted {
            handle,
            pid,
            path: text_of(&jdtls),
            version: format!("jdtls {JDTLS_VERSION}"),
            watching,
            data: text_of(&dir),
        })
    })
    .await
}

// ───────────────────────── Maven 실행 ─────────────────────────
//
// [출력] 창의 Maven 실행은 cargo 실행(`rust_run_start`)과 같은 가상 터미널 세션·작업 개체를 쓴다(멈춤·되살리기는 `rust_run_stop`·
// `rust_run_reset`). 다른 점: Maven은 배치 파일(`mvnw.cmd`·`mvn.cmd`)이라 명령 해석기(cmd.exe)를 거친다. 그래서
// ① 프로그램은 백엔드가 찾은 Maven뿐이고(화면은 고르지 못한다) 인자에 명령 해석기가 다르게 읽는 글자를 받지 않는다(core::maven_args_problem),
// ② Maven 앞에서 코드 페이지를 UTF-8(65001)로 바꾼다: 가상 터미널의 기본 코드 페이지(한국어 Windows는 949)로는 자바가 쓴 한글
// (System.out, JUnit 메시지, Spring Boot 로그)이 깨진다. 시험해 본 조합은 target\java-ide\PROGRESS.md 2단계에 적었다.

/// 명령 해석기의 명령줄에 그대로 넣어도 되는 경로인지(따옴표로 감싸도 cmd가 다시 읽는 `%`·`^`·`!` 등이 없다).
/// 괄호와 명령 해석기가 구분자로 읽는 `,` `;` `=`는 공백이 있어 따옴표로 감싸질 때만 받는다(`C:\Program Files (x86)\…`).
fn cmd_safe_path(path: &str) -> bool {
    let quoted = path.contains(' ') || path.contains('\t');
    !path.chars().any(|c| matches!(c, '%' | '^' | '&' | '|' | '<' | '>' | '!' | '"') || c.is_control())
        && (quoted || !path.contains(['(', ')', ',', ';', '=']))
}

/// Maven을 실행할 폴더: 프로젝트 폴더 안이거나, 프로젝트를 품은 여러 모듈 프로젝트의 폴더(pom.xml이 있는 위쪽 폴더).
fn java_run_dir(root: &Path, cwd: Option<&str>) -> Result<PathBuf, String> {
    let Some(cwd) = cwd.map(str::trim).filter(|c| !c.is_empty()) else {
        return Ok(root.to_path_buf());
    };
    let share = share_of(cwd);
    if share.is_some() && share != share_of(&root.to_string_lossy()) {
        return Err(format!("공유 폴더(네트워크)에서는 실행하지 않습니다: {cwd}"));
    }
    let given = PathBuf::from(cwd);
    if !given.is_absolute() || given.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir)) {
        return Err(format!("실행할 폴더가 전체 경로가 아닙니다: {cwd}"));
    }
    let dir = fs::canonicalize(&given).map_err(|e| format!("실행할 폴더가 없습니다({cwd}): {e}"))?;
    if !dir.is_dir() {
        return Err(format!("실행할 폴더가 아닙니다: {cwd}"));
    }
    if within(root, &dir) || (within(&dir, root) && dir.join("pom.xml").is_file()) {
        Ok(dir)
    } else {
        Err(format!("프로젝트 밖의 폴더에서는 실행하지 않습니다: {cwd}"))
    }
}

/// Maven이 쓸 JDK: 고른 것(쓸 수 없으면 오류), 없으면 찾은 것 가운데 21 이상의 첫째, 그것도 없으면 가장 높은 판. 하나도 없으면 None
/// (사용자 환경의 JAVA_HOME을 그대로 둔다).
fn run_jdk(jdk: Option<&str>) -> Result<Option<Jdk>, String> {
    if let Some(home) = jdk.map(str::trim).filter(|s| !s.is_empty()) {
        return check_jdk(home, "chosen").map(Some).map_err(|e| format!("고른 JDK 폴더를 쓸 수 없습니다: {e}"));
    }
    let found = find_jdks();
    let best = found.iter().find(|j| j.major >= MIN_JDK).cloned().or_else(|| found.iter().max_by_key(|j| j.major).cloned());
    Ok(best)
}

/// Maven을 가상 터미널로 띄운다. `args`는 Maven에 넘길 인자들(`["test", "-Dtest=CalculatorTest#add"]`), `jdk`는 JAVA_HOME으로 줄 JDK 폴더.
/// Maven은 백엔드가 찾는다(프로젝트·위쪽의 mvnw.cmd → PATH·MAVEN_HOME·M2_HOME의 mvn.cmd → Cypher가 받은 것). 못 찾으면 `no-maven`으로 시작하는 오류.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn java_run_start(
    app: tauri::AppHandle,
    root: String,
    cwd: Option<String>,
    jdk: Option<String>,
    args: Vec<String>,
    cols: u16,
    rows: u16,
    on_output: Channel<InvokeResponseBody>,
) -> Result<rust::RunStarted, String> {
    if let Some(problem) = core::maven_args_problem(&args) {
        return Err(problem);
    }
    let generation = rust::run_generation();
    blocking(move || {
        let root = rust::canonical_root(&root)?;
        let dir = java_run_dir(&root, cwd.as_deref())?;
        let dir = PathBuf::from(plain_path(&dir.to_string_lossy()));
        let maven = find_maven(Some(&dir)).ok_or("no-maven: Maven을 찾지 못했습니다(프로젝트에 mvnw.cmd가 없고 PATH에도 mvn이 없습니다).")?;
        if !cmd_safe_path(&maven.path) {
            return Err(format!("Maven 경로에 명령 해석기가 다르게 읽는 글자가 있어 실행하지 않습니다: {}", maven.path));
        }
        let jdk = run_jdk(jdk.as_deref())?;
        let mut vars: Vec<(String, String)> = vec![("TERM_PROGRAM".into(), "cypher".into()), ("COLORTERM".into(), "truecolor".into())];
        let mut path_first = None;
        if let Some(jdk) = &jdk {
            vars.push(("JAVA_HOME".into(), jdk.home.clone()));
            path_first = Some(PathBuf::from(&jdk.home).join("bin")).filter(|bin| bin.is_dir());
        }
        let system = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let shell = system.join("System32").join("cmd.exe");
        if !shell.is_file() {
            return Err(format!("명령 해석기를 찾지 못했습니다: {}", shell.display()));
        }
        // `cmd /d /c chcp 65001>nul & call "<Maven>" 인자…`. 조각마다 따로 넘겨야 가상 터미널 라이브러리가 따옴표로 감싸지 않는다
        // (공백이 든 조각만 감싼다: `/c` 뒤가 따옴표로 시작하지 않으므로 명령 해석기가 따옴표를 떼지 않는다).
        let mut argv: Vec<String> = ["/d", "/c", "chcp", "65001>nul", "&", "call"].iter().map(|s| s.to_string()).collect();
        argv.push(maven.path.clone());
        argv.extend(args);
        let options = cypher_pty::SpawnOptions {
            program: shell.to_string_lossy().into_owned(),
            args: argv,
            cwd: dir.clone(),
            env: vars,
            env_remove: rust::RUN_ENV_REMOVE.iter().map(|name| name.to_string()).collect(),
            path_first,
            shell_fallback: false,
            cols: cols.clamp(20, 1000),
            rows: rows.clamp(5, 1000),
        };
        let (id, pid) = rust::spawn_run(&app, options, generation, "Maven", on_output)?;
        Ok(rust::RunStarted::new(id, pid, maven.path, text_of(&dir)))
    })
    .await
}

// ───────────────────────── 새 프로젝트 ─────────────────────────

#[derive(Serialize)]
pub struct NewJavaProject {
    path: String,
    /// 만들었지만 알릴 것(git 저장소를 만들지 못했다 등).
    note: Option<String>,
}

/// 만들 폴더: `parent`는 있는 전체 경로, 그 안의 `name` 폴더는 아직 없어야 한다.
fn new_target(parent: &str, name: &str) -> Result<PathBuf, String> {
    let parent = PathBuf::from(parent.trim());
    if !parent.is_absolute() || !parent.is_dir() {
        return Err(format!("만들 곳이 없습니다: {}", parent.display()));
    }
    if share_of(&parent.to_string_lossy()).is_some() {
        return Err("공유 폴더(네트워크)에는 만들지 않습니다.".into());
    }
    let target = parent.join(name);
    if target.exists() {
        return Err(format!("같은 이름의 폴더가 이미 있습니다: {}", target.display()));
    }
    Ok(target)
}

/// `git init`(git이 없거나 실패하면 그 까닭).
fn git_init(dir: &Path) -> Option<String> {
    let output = Command::new("git").arg("init").arg("-q").current_dir(dir).stdin(Stdio::null()).creation_flags(CREATE_NO_WINDOW).output();
    match output {
        Ok(output) if output.status.success() => None,
        Ok(output) => Some(format!("git 저장소를 만들지 못했습니다: {}", String::from_utf8_lossy(&output.stderr).trim())),
        Err(e) => Some(format!("git을 찾지 못해 git 저장소는 만들지 않았습니다: {e}")),
    }
}

/// 새 Maven 프로젝트를 만든다(템플릿: pom.xml, `App.java`, JUnit 5 시험, `.gitignore`). `java`는 자바 판(maven.compiler.release).
#[tauri::command]
pub async fn java_new_project(parent: String, group: String, artifact: String, package: String, java: u32, vcs: bool) -> Result<NewJavaProject, String> {
    blocking(move || {
        let (group, artifact, package) = (group.trim().to_string(), artifact.trim().to_string(), package.trim().to_string());
        if let Some(problem) = core::maven_id_problem("그룹(groupId)", &group).or_else(|| core::artifact_problem(&artifact)).or_else(|| core::package_problem(&package)) {
            return Err(problem);
        }
        if !(8..=99).contains(&java) {
            return Err(format!("자바 판이 올바르지 않습니다: {java}"));
        }
        let target = new_target(&parent, &artifact)?;
        let written = (|| -> Result<(), String> {
            for (relative, text) in core::maven_template(&group, &artifact, &package, java) {
                let path = relative.split('/').fold(target.clone(), |path, part| path.join(part));
                if let Some(dir) = path.parent() {
                    fs::create_dir_all(dir).map_err(err)?;
                }
                fs::write(&path, text).map_err(|e| format!("{}을(를) 쓰지 못했습니다: {e}", path.display()))?;
            }
            Ok(())
        })();
        if let Err(e) = written {
            let _ = fs::remove_dir_all(&target);
            return Err(e);
        }
        let note = if vcs { git_init(&target) } else { None };
        Ok(NewJavaProject { path: text_of(&target), note })
    })
    .await
}

// ───────────────────────── Spring Initializr ─────────────────────────

const INITIALIZR: &str = "https://start.spring.io";
const INITIALIZR_ACCEPT: &str = "application/vnd.initializr.v2.3+json";
const MAX_META: u64 = 4 << 20;
const MAX_STARTER: u64 = 32 << 20;
/// 받아 둔 메타데이터를 다시 쓰는 시간.
const META_KEEP: Duration = Duration::from_secs(3600);

#[derive(Serialize, Clone)]
pub struct Choice {
    id: String,
    name: String,
}

#[derive(Serialize, Clone)]
pub struct Select {
    default: Option<String>,
    values: Vec<Choice>,
}

#[derive(Serialize, Clone)]
pub struct Dependency {
    id: String,
    name: String,
    description: String,
    /// 이 의존성을 쓸 수 있는 Spring Boot 판의 범위(Initializr 표기: `[3.5.0,4.1.0-M1)`).
    version_range: Option<String>,
}

#[derive(Serialize, Clone)]
pub struct DependencyGroup {
    name: String,
    values: Vec<Dependency>,
}

/// 화면에 보일 Initializr 메타데이터(서버가 준 것에서 필요한 것만, 길이를 잘라).
#[derive(Serialize, Clone)]
pub struct InitializrMeta {
    boot: Select,
    java: Select,
    packaging: Select,
    config: Select,
    group: String,
    artifact: String,
    dependencies: Vec<DependencyGroup>,
}

static META: LazyLock<Mutex<Option<(Instant, InitializrMeta)>>> = LazyLock::new(Default::default);

/// 서버가 준 글을 길이를 잘라 받는다(제어 문자는 뺀다).
fn short(value: &serde_json::Value, max: usize) -> String {
    value.as_str().unwrap_or("").chars().filter(|c| !c.is_control()).take(max).collect()
}

fn select_of(value: &serde_json::Value) -> Select {
    let values = value["values"]
        .as_array()
        .map(|list| {
            list.iter()
                .take(100)
                .map(|v| Choice { id: short(&v["id"], 100), name: short(&v["name"], 200) })
                .filter(|c| !c.id.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let default = value["default"].as_str().map(|s| s.chars().take(100).collect());
    Select { default, values }
}

fn parse_meta(text: &str) -> Result<InitializrMeta, String> {
    let json: serde_json::Value = serde_json::from_str(text).map_err(|e| format!("start.spring.io의 응답을 읽지 못했습니다: {e}"))?;
    let groups = json["dependencies"]["values"].as_array().ok_or("start.spring.io의 응답에 의존성 목록이 없습니다.")?;
    let dependencies = groups
        .iter()
        .take(100)
        .map(|group| DependencyGroup {
            name: short(&group["name"], 200),
            values: group["values"]
                .as_array()
                .map(|list| {
                    list.iter()
                        .take(300)
                        .map(|d| Dependency {
                            id: short(&d["id"], 100),
                            name: short(&d["name"], 200),
                            description: short(&d["description"], 600),
                            version_range: d["versionRange"].as_str().map(|s| s.chars().take(100).collect()),
                        })
                        .filter(|d| !d.id.is_empty())
                        .collect()
                })
                .unwrap_or_default(),
        })
        .collect();
    let meta = InitializrMeta {
        boot: select_of(&json["bootVersion"]),
        java: select_of(&json["javaVersion"]),
        packaging: select_of(&json["packaging"]),
        config: select_of(&json["configurationFileFormat"]),
        group: short(&json["groupId"]["default"], 100),
        artifact: short(&json["artifactId"]["default"], 100),
        dependencies,
    };
    if meta.boot.values.is_empty() || meta.java.values.is_empty() {
        return Err("start.spring.io의 응답에 Spring Boot·자바 판 목록이 없습니다.".into());
    }
    Ok(meta)
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(10)).timeout_read(Duration::from_secs(60)).redirects(3).build()
}

/// 서버가 준 오류 응답에서 알릴 글(`message`)을 꺼낸다.
fn server_message(response: ureq::Response) -> String {
    let mut body = String::new();
    let _ = response.into_reader().take(64 << 10).read_to_string(&mut body);
    let json: Option<serde_json::Value> = serde_json::from_str(&body).ok();
    json.map(|j| short(&j["message"], 300)).filter(|m| !m.is_empty()).unwrap_or_default()
}

fn fetch_meta() -> Result<InitializrMeta, String> {
    let response = agent().get(&format!("{INITIALIZR}/")).set("Accept", INITIALIZR_ACCEPT).set("User-Agent", "Cypher").call().map_err(|e| match e {
        ureq::Error::Status(code, response) => format!("start.spring.io가 오류로 답했습니다({code}) {}", server_message(response)),
        other => format!("start.spring.io에 접속하지 못했습니다: {other}"),
    })?;
    let mut text = String::new();
    response.into_reader().take(MAX_META + 1).read_to_string(&mut text).map_err(|e| format!("start.spring.io의 응답을 받지 못했습니다: {e}"))?;
    if text.len() as u64 > MAX_META {
        return Err("start.spring.io의 응답이 너무 큽니다.".into());
    }
    let meta = parse_meta(&text)?;
    *lock(&META) = Some((Instant::now(), meta.clone()));
    Ok(meta)
}

/// 받아 둔 것(한 시간 안의 것)이나 새로 받은 메타데이터.
fn current_meta() -> Result<InitializrMeta, String> {
    if let Some((at, meta)) = lock(&META).as_ref() {
        if at.elapsed() < META_KEEP {
            return Ok(meta.clone());
        }
    }
    fetch_meta()
}

/// start.spring.io의 메타데이터(Spring Boot 판, 자바 판, 패키징, 설정 파일 형식, 의존성 목록). 사용자가 Spring Boot 새 프로젝트 화면을 열 때만 부른다.
#[tauri::command]
pub async fn java_initializr_meta(fresh: Option<bool>) -> Result<InitializrMeta, String> {
    blocking(move || if fresh == Some(true) { fetch_meta() } else { current_meta() }).await
}

/// start.spring.io에서 프로젝트 zip을 받아 `parent\<artifact>`에 푼다. 판·패키징·형식·의존성은 메타데이터에 있는 값만 받는다.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn java_initializr_create(
    parent: String,
    boot: String,
    java: String,
    group: String,
    artifact: String,
    package: String,
    packaging: String,
    config: String,
    dependencies: Vec<String>,
    vcs: bool,
) -> Result<NewJavaProject, String> {
    blocking(move || {
        let (group, artifact, package) = (group.trim().to_string(), artifact.trim().to_string(), package.trim().to_string());
        if let Some(problem) = core::maven_id_problem("그룹(groupId)", &group).or_else(|| core::artifact_problem(&artifact)).or_else(|| core::package_problem(&package)) {
            return Err(problem);
        }
        if dependencies.len() > 60 {
            return Err("의존성이 너무 많습니다(60개까지).".into());
        }
        let meta = current_meta()?;
        let has = |select: &Select, id: &str| select.values.iter().any(|c| c.id == id);
        if !has(&meta.boot, &boot) {
            return Err(format!("start.spring.io가 주지 않은 Spring Boot 판입니다: {boot}"));
        }
        if !has(&meta.java, &java) {
            return Err(format!("start.spring.io가 주지 않은 자바 판입니다: {java}"));
        }
        if !has(&meta.packaging, &packaging) || !has(&meta.config, &config) {
            return Err("start.spring.io가 주지 않은 패키징이나 설정 파일 형식입니다.".into());
        }
        for id in &dependencies {
            if !meta.dependencies.iter().any(|g| g.values.iter().any(|d| &d.id == id)) {
                return Err(format!("start.spring.io가 주지 않은 의존성입니다: {id}"));
            }
        }
        let target = new_target(&parent, &artifact)?;
        let joined = dependencies.join(",");
        let mut pairs = vec![
            ("type", "maven-project"),
            ("language", "java"),
            ("bootVersion", boot.as_str()),
            ("javaVersion", java.as_str()),
            ("groupId", group.as_str()),
            ("artifactId", artifact.as_str()),
            ("name", artifact.as_str()),
            ("packageName", package.as_str()),
            ("packaging", packaging.as_str()),
            ("configurationFileFormat", config.as_str()),
        ];
        if !joined.is_empty() {
            pairs.push(("dependencies", joined.as_str()));
        }
        let url = format!("{INITIALIZR}/starter.zip?{}", core::query_string(&pairs));
        let response = agent().get(&url).set("User-Agent", "Cypher").call().map_err(|e| match e {
            ureq::Error::Status(code, response) => format!("start.spring.io가 프로젝트를 만들지 않았습니다({code}). {}", server_message(response)),
            other => format!("start.spring.io에 접속하지 못했습니다: {other}"),
        })?;
        let mut data = Vec::new();
        response.into_reader().take(MAX_STARTER + 1).read_to_end(&mut data).map_err(|e| format!("프로젝트 zip을 받지 못했습니다: {e}"))?;
        if data.len() as u64 > MAX_STARTER {
            return Err("받은 프로젝트 zip이 너무 큽니다.".into());
        }
        // 같은 곳의 임시 폴더에 풀고 확인한 뒤 이름을 바꾼다(중간에 실패해도 반쯤 만든 프로젝트가 남지 않게).
        let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let work = target.with_file_name(format!(".cypher-new-{}-{nanos}", std::process::id()));
        let unpacked = unzip(&data, &work, 256 << 20).and_then(|()| {
            if work.join("pom.xml").is_file() {
                Ok(())
            } else {
                Err("받은 zip에 pom.xml이 없습니다.".into())
            }
        });
        if let Err(e) = unpacked {
            let _ = fs::remove_dir_all(&work);
            return Err(e);
        }
        if let Err(e) = fs::rename(&work, &target) {
            let _ = fs::remove_dir_all(&work);
            return Err(format!("프로젝트 폴더를 제자리에 놓지 못했습니다: {e}"));
        }
        let note = if vcs { git_init(&target) } else { None };
        Ok(NewJavaProject { path: text_of(&target), note })
    })
    .await
}

// ───────────────────────── 폴더 감시 ─────────────────────────

/// 감시한 변경을 묶어 화면에 알릴 꼴로 바꾼다: (상대 경로, Windows 동작) → [{path, type}]. type은 LSP의 FileChangeType(1 만듦, 2 바뀜, 3 지움).
fn changes_of(root: &Path, events: &[(String, u32)]) -> (Vec<serde_json::Value>, bool) {
    let mut order: Vec<String> = Vec::new();
    let mut kinds: HashMap<String, (String, u8)> = HashMap::new();
    let mut builds: HashMap<String, bool> = HashMap::new(); // 'target' 위 폴더 → pom.xml이 있는지(빌드 산출물인지)
    for (relative, action) in events {
        let Some((kind, target_at)) = core::watch_kind(relative) else { continue };
        if let Some(at) = target_at {
            let parts: Vec<&str> = relative.split('\\').filter(|p| !p.is_empty()).collect();
            let above = parts[..at].join("\\");
            let build = *builds.entry(above.to_lowercase()).or_insert_with(|| root.join(&above).join("pom.xml").is_file());
            if build {
                continue;
            }
        }
        let change: u8 = match action {
            1 | 5 => 1,
            2 | 4 => 3,
            _ => 2,
        };
        let path = root.join(relative);
        if kind == WatchKind::Bare {
            // 확장자 없는 것: 폴더가 생기거나 없어진 것만(폴더 안이 바뀐 "바뀜"은 소음이다). 생긴 것은 정말 폴더인지 본다.
            if change == 2 || (change == 1 && !path.is_dir()) {
                continue;
            }
        }
        let key = relative.to_lowercase();
        match kinds.get_mut(&key) {
            Some(entry) => {
                // 만든 뒤 바뀐 것은 만든 것으로 둔다. 그 밖에는 나중 것으로.
                if !(entry.1 == 1 && change == 2) {
                    entry.1 = change;
                }
            }
            None => {
                order.push(key.clone());
                kinds.insert(key, (text_of(&path), change));
            }
        }
        if order.len() > WATCH_MAX {
            return (Vec::new(), true);
        }
    }
    let list = order.iter().filter_map(|key| kinds.get(key)).map(|(path, kind)| serde_json::json!({ "path": path, "type": kind })).collect();
    (list, false)
}

mod watch {
    //! `ReadDirectoryChangesW`(겹친 입출력)로 폴더 나무를 감시한다. 멈춤 신호와 입출력 완료를 함께 기다리므로 일이 없으면 CPU를 쓰지 않는다.
    use super::{changes_of, control, WATCH_BATCH};
    use std::ffi::c_void;
    use std::path::{Path, PathBuf};
    use std::time::Instant;
    use tauri::ipc::{Channel, InvokeResponseBody};

    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        event: *mut c_void,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileW(name: *const u16, access: u32, share: u32, security: *const c_void, disposition: u32, flags: u32, template: *mut c_void) -> *mut c_void;
        fn ReadDirectoryChangesW(
            dir: *mut c_void,
            buffer: *mut c_void,
            length: u32,
            subtree: i32,
            filter: u32,
            returned: *mut u32,
            overlapped: *mut Overlapped,
            routine: *const c_void,
        ) -> i32;
        fn CreateEventW(security: *const c_void, manual: i32, initial: i32, name: *const u16) -> *mut c_void;
        fn SetEvent(event: *mut c_void) -> i32;
        fn ResetEvent(event: *mut c_void) -> i32;
        fn WaitForMultipleObjects(count: u32, handles: *const *mut c_void, all: i32, milliseconds: u32) -> u32;
        fn GetOverlappedResult(file: *mut c_void, overlapped: *mut Overlapped, transferred: *mut u32, wait: i32) -> i32;
        fn CancelIoEx(file: *mut c_void, overlapped: *mut Overlapped) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    const FILE_LIST_DIRECTORY: u32 = 0x1;
    const SHARE_ALL: u32 = 0x1 | 0x2 | 0x4;
    const OPEN_EXISTING: u32 = 3;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
    /// 파일 이름·폴더 이름·마지막 쓰기 시각이 바뀐 것.
    const FILTER: u32 = 0x1 | 0x2 | 0x10;
    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_TIMEOUT: u32 = 258;
    const INFINITE: u32 = u32::MAX;
    /// 변경 목록을 받을 버퍼(바이트). 넘치면 Windows가 0바이트로 알린다(→ 뿌리 폴더가 바뀐 것으로).
    const BUFFER: usize = 64 * 1024;

    /// 감시를 멈추는 손잡이. 멈추면 감시 스레드가 입출력을 취소하고 손잡이들을 닫고 끝난다.
    pub struct Watcher {
        stop: usize,
    }

    impl Watcher {
        pub fn stop(self) {
            // SAFETY: 감시 스레드가 끝나기 전에는 닫지 않는 이벤트 손잡이다(스레드는 이 신호를 받아야 닫는다).
            unsafe {
                SetEvent(self.stop as *mut c_void);
            }
        }
    }

    /// 감시 스레드가 쥔 손잡이들. 끝날 때 한 번 닫는다.
    struct Handles {
        dir: usize,
        io: usize,
        stop: usize,
    }

    impl Drop for Handles {
        fn drop(&mut self) {
            // SAFETY: 이 스레드가 만든 손잡이를 한 번씩 닫는다(입출력은 이미 취소하고 끝나기를 기다렸다).
            unsafe {
                CloseHandle(self.dir as *mut c_void);
                CloseHandle(self.io as *mut c_void);
                CloseHandle(self.stop as *mut c_void);
            }
        }
    }

    /// `root` 나무를 감시하기 시작한다. 걸지 못하면 None.
    pub fn start(root: &Path, channel: Channel<InvokeResponseBody>) -> Option<Watcher> {
        let wide: Vec<u16> = root.as_os_str().to_string_lossy().encode_utf16().chain(Some(0)).collect();
        // SAFETY: 널로 끝나는 경로와 상수 인자로 폴더 손잡이·이벤트를 만든다. 실패하면 만든 것을 닫는다.
        let (dir, io, stop) = unsafe {
            let dir = CreateFileW(wide.as_ptr(), FILE_LIST_DIRECTORY, SHARE_ALL, std::ptr::null(), OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED, std::ptr::null_mut());
            if dir.is_null() || dir as isize == -1 {
                return None;
            }
            let io = CreateEventW(std::ptr::null(), 1, 0, std::ptr::null());
            let stop = CreateEventW(std::ptr::null(), 1, 0, std::ptr::null());
            if io.is_null() || stop.is_null() {
                CloseHandle(dir);
                if !io.is_null() {
                    CloseHandle(io);
                }
                if !stop.is_null() {
                    CloseHandle(stop);
                }
                return None;
            }
            (dir as usize, io as usize, stop as usize)
        };
        let handles = Handles { dir, io, stop };
        let root = root.to_path_buf();
        std::thread::Builder::new().name("java-watch".into()).spawn(move || run(handles, root, channel)).ok()?;
        Some(Watcher { stop })
    }

    /// 감시 스레드. 변경을 모아 WATCH_BATCH마다 보낸다.
    fn run(handles: Handles, root: PathBuf, channel: Channel<InvokeResponseBody>) {
        let dir = handles.dir as *mut c_void;
        let io = handles.io as *mut c_void;
        let stop = handles.stop as *mut c_void;
        // FILE_NOTIFY_INFORMATION은 4바이트 경계에 놓인다.
        let mut buffer = vec![0u32; BUFFER / 4];
        let mut pending: Vec<(String, u32)> = Vec::new();
        let mut overflow = false;
        let mut due: Option<Instant> = None;
        // 멈추라고 해서 끝났는지(아니면 감시가 스스로 끊긴 것이다: 화면에 알린다).
        let mut asked = false;
        let flush = |pending: &mut Vec<(String, u32)>, overflow: &mut bool| {
            let (changes, too_many) = changes_of(&root, pending);
            let overflow_now = *overflow || too_many;
            pending.clear();
            *overflow = false;
            if overflow_now {
                let root_text = super::text_of(&root);
                let _ = channel.send(control(serde_json::json!({ "$cypher": "files", "changes": [{ "path": root_text, "type": 2 }], "overflow": true })));
            } else if !changes.is_empty() {
                let _ = channel.send(control(serde_json::json!({ "$cypher": "files", "changes": changes })));
            }
        };
        'outer: loop {
            let mut overlapped = Overlapped { internal: 0, internal_high: 0, offset: 0, offset_high: 0, event: io };
            // SAFETY: 살아 있는 폴더 손잡이·버퍼·OVERLAPPED를 넘긴다. 입출력이 끝나거나 취소될 때까지 버퍼와 OVERLAPPED는 이 함수의 지역에 그대로 있다
            // (취소한 뒤에는 GetOverlappedResult로 끝나기를 기다린 다음에 벗어난다).
            let issued = unsafe {
                ResetEvent(io);
                ReadDirectoryChangesW(dir, buffer.as_mut_ptr() as *mut c_void, BUFFER as u32, 1, FILTER, std::ptr::null_mut(), &mut overlapped, std::ptr::null())
            };
            if issued == 0 {
                crate::log(&format!("폴더 감시를 이어 가지 못했습니다: {}", root.display()));
                break;
            }
            loop {
                let timeout = match due {
                    Some(at) => at.saturating_duration_since(Instant::now()).as_millis().min(u32::MAX as u128 - 1) as u32,
                    None => INFINITE,
                };
                let waits = [stop, io];
                // SAFETY: 살아 있는 이벤트 손잡이 둘을 기다린다.
                let woke = unsafe { WaitForMultipleObjects(2, waits.as_ptr(), 0, timeout) };
                if woke == WAIT_OBJECT_0 {
                    // 멈춤: 입출력을 취소하고 끝나기를 기다린 뒤 나간다.
                    asked = true;
                    let mut ignored = 0u32;
                    // SAFETY: 위에서 건 입출력을 취소하고, 버퍼를 놓기 전에 끝나기를 기다린다.
                    unsafe {
                        CancelIoEx(dir, &mut overlapped);
                        GetOverlappedResult(dir, &mut overlapped, &mut ignored, 1);
                    }
                    break 'outer;
                }
                if woke == WAIT_TIMEOUT {
                    flush(&mut pending, &mut overflow);
                    due = None;
                    continue;
                }
                if woke != WAIT_OBJECT_0 + 1 {
                    // 기다리기 실패: 입출력을 정리하고 감시를 그만둔다.
                    let mut ignored = 0u32;
                    // SAFETY: 위와 같다.
                    unsafe {
                        CancelIoEx(dir, &mut overlapped);
                        GetOverlappedResult(dir, &mut overlapped, &mut ignored, 1);
                    }
                    break 'outer;
                }
                let mut size = 0u32;
                // SAFETY: 완료 신호를 받은 입출력의 결과를 읽는다(기다리지 않는다).
                let done = unsafe { GetOverlappedResult(dir, &mut overlapped, &mut size, 0) };
                if done == 0 {
                    // 폴더가 지워졌거나 접근이 끊겼다.
                    break 'outer;
                }
                if size == 0 {
                    overflow = true; // 버퍼가 넘쳤다: 무엇이 바뀌었는지 모른다
                } else {
                    // SAFETY: Windows가 채운 size바이트를 바이트로 읽는다(버퍼는 u32 배열이라 4바이트 경계에 있다).
                    let bytes = unsafe { std::slice::from_raw_parts(buffer.as_ptr() as *const u8, (size as usize).min(BUFFER)) };
                    parse(bytes, &mut pending);
                    if pending.len() > super::WATCH_MAX * 2 {
                        pending.clear();
                        overflow = true;
                    }
                }
                if due.is_none() {
                    due = Some(Instant::now() + WATCH_BATCH);
                }
                break; // 다음 입출력을 건다
            }
        }
        if !asked {
            // 감시가 끊겼다(폴더가 지워졌거나 접근이 끊김): 모아 둔 변경을 넘기고, 화면이 감시 없이 돌게 알린다.
            flush(&mut pending, &mut overflow);
            let _ = channel.send(control(serde_json::json!({ "$cypher": "files", "changes": [], "ended": true })));
        }
        drop(handles);
    }

    /// FILE_NOTIFY_INFORMATION 목록을 (상대 경로, 동작)으로 읽는다.
    fn parse(bytes: &[u8], out: &mut Vec<(String, u32)>) {
        let mut offset = 0usize;
        loop {
            if offset + 12 > bytes.len() {
                break;
            }
            let read = |at: usize| u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
            let next = read(offset) as usize;
            let action = read(offset + 4);
            let length = read(offset + 8) as usize;
            let start = offset + 12;
            if start + length > bytes.len() {
                break;
            }
            let name: Vec<u16> = bytes[start..start + length].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            out.push((String::from_utf16_lossy(&name), action));
            if next == 0 {
                break;
            }
            offset += next;
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn overlapped_크기가_windows와_같다() {
            assert_eq!(std::mem::size_of::<Overlapped>(), 32);
        }

        #[test]
        fn 변경_목록을_읽는다() {
            let mut bytes = Vec::new();
            let name: Vec<u8> = "a\\B.java".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
            let first_len = 12 + name.len();
            let next = first_len.div_ceil(4) * 4;
            bytes.extend((next as u32).to_le_bytes());
            bytes.extend(1u32.to_le_bytes());
            bytes.extend((name.len() as u32).to_le_bytes());
            bytes.extend(&name);
            bytes.resize(next, 0);
            let second: Vec<u8> = "pom.xml".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
            bytes.extend(0u32.to_le_bytes());
            bytes.extend(3u32.to_le_bytes());
            bytes.extend((second.len() as u32).to_le_bytes());
            bytes.extend(&second);
            let mut out = Vec::new();
            parse(&bytes, &mut out);
            assert_eq!(out, vec![("a\\B.java".to_string(), 1), ("pom.xml".to_string(), 3)]);
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cypher-java-ide-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 시험용 zip(deflate): (이름, 내용).
    fn deflate_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        use flate2::write::DeflateEncoder;
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, body) in files {
            let mut encoder = DeflateEncoder::new(Vec::new(), flate2::Compression::default());
            encoder.write_all(body).unwrap();
            let packed = encoder.finish().unwrap();
            let mut crc = flate2::Crc::new();
            crc.update(body);
            let offset = out.len() as u32;
            let head = |v: &mut Vec<u8>, sig: u32| {
                v.extend(sig.to_le_bytes());
            };
            head(&mut out, 0x0403_4b50);
            out.extend([20, 0, 0, 0, 8, 0, 0, 0, 0, 0]);
            out.extend(crc.sum().to_le_bytes());
            out.extend((packed.len() as u32).to_le_bytes());
            out.extend((body.len() as u32).to_le_bytes());
            out.extend((name.len() as u16).to_le_bytes());
            out.extend(0u16.to_le_bytes());
            out.extend(name.as_bytes());
            out.extend(&packed);
            head(&mut central, 0x0201_4b50);
            central.extend([20, 0, 20, 0, 0, 0, 8, 0, 0, 0, 0, 0]);
            central.extend(crc.sum().to_le_bytes());
            central.extend((packed.len() as u32).to_le_bytes());
            central.extend((body.len() as u32).to_le_bytes());
            central.extend((name.len() as u16).to_le_bytes());
            central.extend([0u8; 12]);
            central.extend(offset.to_le_bytes());
            central.extend(name.as_bytes());
        }
        let cd_offset = out.len() as u32;
        out.extend(&central);
        out.extend(0x0605_4b50u32.to_le_bytes());
        out.extend([0u8; 4]);
        out.extend((files.len() as u16).to_le_bytes());
        out.extend((files.len() as u16).to_le_bytes());
        out.extend((central.len() as u32).to_le_bytes());
        out.extend(cd_offset.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out
    }

    #[test]
    fn zip을_풀고_밖으로_나가는_경로는_막는다() {
        let dir = scratch("unzip");
        let good = deflate_zip(&[("demo/pom.xml", "<project/>".repeat(50).as_bytes()), ("demo/src/한글.txt", "안녕".as_bytes())]);
        unzip(&good, &dir.join("out"), 1 << 20).unwrap();
        assert_eq!(fs::read_to_string(dir.join("out").join("demo").join("pom.xml")).unwrap(), "<project/>".repeat(50));
        assert_eq!(fs::read_to_string(dir.join("out").join("demo").join("src").join("한글.txt")).unwrap(), "안녕");
        for bad in ["../evil.txt", "C:/evil.txt", "a/../../evil.txt", "a\\..\\..\\evil.txt"] {
            let zip = deflate_zip(&[(bad, b"x")]);
            assert!(unzip(&zip, &dir.join("bad"), 1 << 20).is_err(), "{bad}");
        }
        assert!(!dir.join("evil.txt").exists());
        let big = deflate_zip(&[("a.txt", &vec![b'a'; 4096])]);
        assert!(unzip(&big, &dir.join("big"), 1000).is_err());
        let mut broken = good.clone();
        let at = 30 + "demo/pom.xml".len() + 2;
        broken[at] ^= 0xff;
        assert!(unzip(&broken, &dir.join("broken"), 1 << 20).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn 명령_해석기에_넣을_경로를_가린다() {
        assert!(cmd_safe_path(r"C:\work\demo\mvnw.cmd"));
        assert!(cmd_safe_path(r"C:\Program Files (x86)\maven\bin\mvn.cmd"));
        assert!(cmd_safe_path(r"C:\작업\데모\mvnw.cmd"));
        assert!(!cmd_safe_path(r"C:\a&b\mvnw.cmd"));
        assert!(!cmd_safe_path(r"C:\100%\mvnw.cmd"));
        assert!(!cmd_safe_path(r"C:\a(b)\mvnw.cmd"));
        assert!(!cmd_safe_path(r"C:\a,b\mvnw.cmd"));
        assert!(!cmd_safe_path(r"C:\a;b\mvnw.cmd"));
        assert!(!cmd_safe_path(r"C:\a=b\mvnw.cmd"));
        assert!(cmd_safe_path(r"C:\a, b\mvnw.cmd"));
        assert!(!cmd_safe_path(r"C:\a!b\mvnw.cmd"));
    }

    #[test]
    fn initializr_메타데이터를_추린다() {
        let text = r#"{"bootVersion":{"default":"4.2.1","values":[{"id":"4.2.1","name":"4.2.1"},{"id":"4.1.4","name":"4.1.4"}]},
            "javaVersion":{"default":"17","values":[{"id":"21","name":"21"},{"id":"17","name":"17"}]},
            "packaging":{"default":"jar","values":[{"id":"jar","name":"Jar"}]},
            "configurationFileFormat":{"default":"properties","values":[{"id":"properties","name":"Properties"}]},
            "groupId":{"default":"com.example"},"artifactId":{"default":"demo"},
            "dependencies":{"values":[{"name":"Web","values":[{"id":"web","name":"Spring Web","description":"웹\u0007","versionRange":"[3.5.0,5.0.0)"}]}]}}"#;
        let meta = parse_meta(text).unwrap();
        assert_eq!(meta.boot.default.as_deref(), Some("4.2.1"));
        assert_eq!(meta.java.values.len(), 2);
        assert_eq!(meta.dependencies[0].values[0].description, "웹");
        assert_eq!(meta.dependencies[0].values[0].version_range.as_deref(), Some("[3.5.0,5.0.0)"));
        assert!(parse_meta(r#"{"dependencies":{"values":[]}}"#).is_err());
    }

    #[test]
    fn 감시한_변경을_묶는다() {
        let root = scratch("changes");
        fs::create_dir_all(root.join("src").join("pkg")).unwrap();
        fs::write(root.join("pom.xml"), "<project/>").unwrap();
        let events = vec![
            ("src\\A.java".to_string(), 1),
            ("src\\A.java".to_string(), 3),
            ("src\\pkg".to_string(), 1),
            ("src\\pkg".to_string(), 3),
            ("target\\classes\\X.java".to_string(), 1),
            ("README.md".to_string(), 3),
            ("src\\B.java".to_string(), 4),
            ("src\\C.java".to_string(), 5),
            ("LICENSE".to_string(), 1),
        ];
        let (list, overflow) = changes_of(&root, &events);
        assert!(!overflow);
        let pairs: Vec<(String, u64)> = list.iter().map(|v| (v["path"].as_str().unwrap().to_string(), v["type"].as_u64().unwrap())).collect();
        let at = |rel: &str| text_of(&root.join(rel));
        assert_eq!(pairs, vec![(at("src\\A.java"), 1), (at("src\\pkg"), 1), (at("src\\B.java"), 3), (at("src\\C.java"), 1)]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn 위쪽_모듈_프로젝트를_찾는다() {
        let root = scratch("aggregator");
        fs::create_dir_all(root.join("core")).unwrap();
        fs::write(root.join("pom.xml"), "<project><modules><module>core</module></modules></project>").unwrap();
        fs::write(root.join("core").join("pom.xml"), "<project><artifactId>core</artifactId></project>").unwrap();
        assert!(aggregator_of(&root.join("core")).is_some_and(|p| same_path(&p, &root)));
        assert!(aggregator_of(&root).is_none() || !same_path(&aggregator_of(&root).unwrap(), &root));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn lombok_jar만_받는다() {
        let root = scratch("lombok");
        let jar = root.join("lombok-1.18.36.jar");
        fs::write(&jar, b"x").unwrap();
        assert!(check_lombok(&jar.to_string_lossy()).is_ok());
        let other = root.join("evil.jar");
        fs::write(&other, b"x").unwrap();
        assert!(check_lombok(&other.to_string_lossy()).is_err());
        assert!(check_lombok("lombok.jar").is_err());
        assert!(check_lombok(r"\\server\share\lombok.jar").is_err());
        assert!(check_lombok(&root.join("lombok-none.jar").to_string_lossy()).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn jdk_폴더를_검사한다() {
        let root = scratch("jdk");
        assert!(check_jdk(&root.to_string_lossy(), "chosen").is_err());
        fs::create_dir_all(root.join("bin")).unwrap();
        // java.exe라는 이름의 실행 파일을 만들지 않는다(가짜 실행 파일 금지): release만 있으면 여전히 거절해야 한다.
        fs::write(root.join("release"), "JAVA_VERSION=\"21.0.1\"\n").unwrap();
        assert!(check_jdk(&root.to_string_lossy(), "chosen").is_err());
        assert!(check_jdk("relative\\jdk", "chosen").is_err());
        let _ = fs::remove_dir_all(&root);
    }
}
