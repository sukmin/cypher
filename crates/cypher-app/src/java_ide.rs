//! Java 프로젝트 항목: 도구(JDK·jdtls·Maven) 찾기, jdtls 설치, 프로젝트 정보(pom.xml), 분석 서버(jdtls) 띄우기, 프로젝트 폴더 감시.
//!
//! - 분석 서버는 Eclipse JDT Language Server(jdtls)다. 앱에 싣지 않고, 사용자가 [설치]를 누르면 `download.eclipse.org`에서 받아
//!   sha256을 확인한 뒤 `%LOCALAPPDATA%\cypher\jdtls\<판>\`에 푼다(판·주소·해시는 아래에 고정).
//! - 자바의 역할은 둘이다. ① 분석 서버를 돌릴 자바(25 이상, JRE도 됨) ② 프로젝트 JDK(8 이상, `javac`가 있는 것): 분석이 기준으로 삼는
//!   라이브러리이자 Maven의 JAVA_HOME. 고르는 규칙은 `cypher_core::java_ide`의 순수 함수(`pick_project_jdk`·`runtimes`)에 있다.
//! - JDK는 PC에서 찾고(`find_jdks`), 없는 판은 사용자가 버튼을 누를 때 Eclipse Temurin을 받아 `%LOCALAPPDATA%\cypher\jdks\`에 푼다(`TEMURIN` 표).
//! - 서버 중계(작업 개체, 프레임 읽기·쓰기, 종료 알림)와 서버 수 한도는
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
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tauri::ipc::{Channel, InvokeResponseBody};

/// 받아 쓰는 jdtls의 판·주소·크기·sha256(SPIKE 2.1에서 확인한 것).
const JDTLS_VERSION: &str = "1.64.0";
const JDTLS_URL: &str = "https://download.eclipse.org/jdtls/milestones/1.64.0/jdt-language-server-1.64.0-202612071418.tar.gz";
const JDTLS_SIZE: u64 = 50_600_952;
const JDTLS_SHA256: &str = "3621cbc4649c676873676bfde8bcf07bf3ed08da19e04bd98ab8aff5debdf6fd";
/// jdtls가 도는 가장 낮은 자바 판. jdtls 자신의 안내는 21이지만 1.64.0에 든 Eclipse 번들(jdt.core, core.resources 등 13개)이 25를 요구해,
/// 21로 띄우면 "Could not resolve module"로 끝난다(직접 확인). jdtls를 올리면 번들 MANIFEST의 `osgi.ee`를 다시 볼 것.
const MIN_JDK: u32 = 25;

/// Cypher가 받아 주는 Eclipse Temurin JDK(Windows x64 zip) 하나.
struct Temurin {
    major: u32,
    version: &'static str,
    /// zip 안의 맨 위 폴더 이름이자 푼 폴더의 이름.
    folder: &'static str,
    url: &'static str,
    size: u64,
    sha256: &'static str,
}

/// 받을 수 있는 판의 고정 표: LTS(8·11·17·21·25)와 지금 나온 가장 새 판(27). 2026-12-23에 Adoptium API와 배포 주소의 `.sha256.txt`, 받은 파일로 확인했다.
const TEMURIN: &[Temurin] = &[
    Temurin {
        major: 8,
        version: "1.8.0_514",
        folder: "jdk8u514-b01",
        url: "https://github.com/adoptium/temurin8-binaries/releases/download/jdk8u514-b01/OpenJDK8U-jdk_x64_windows_hotspot_8u514b01.zip",
        size: 106_534_452,
        sha256: "c26f8d03fdebd096851fd1affedf1bffea065073931caa898ea4af64d06e8a47",
    },
    Temurin {
        major: 11,
        version: "11.0.33.1",
        folder: "jdk-11.0.33.1+1",
        url: "https://github.com/adoptium/temurin11-binaries/releases/download/jdk-11.0.33.1%2B1/OpenJDK11U-jdk_x64_windows_hotspot_11.0.33.1_1.zip",
        size: 199_546_220,
        sha256: "e4018284a707cbf7b76ac0daaaa8cfad256fb3282a4b0c1d8b2da2e8f3d14fcb",
    },
    Temurin {
        major: 17,
        version: "17.0.21.1",
        folder: "jdk-17.0.21.1+2",
        url: "https://github.com/adoptium/temurin17-binaries/releases/download/jdk-17.0.21.1%2B2/OpenJDK17U-jdk_x64_windows_hotspot_17.0.21.1_2.zip",
        size: 191_150_540,
        sha256: "eafba0944f777abdc74d5aad16049c9b5a1275b6ce99e2939ba9f7f3e6f08c87",
    },
    Temurin {
        major: 21,
        version: "21.0.13.1",
        folder: "jdk-21.0.13.1+2",
        url: "https://github.com/adoptium/temurin21-binaries/releases/download/jdk-21.0.13.1%2B2/OpenJDK21U-jdk_x64_windows_hotspot_21.0.13.1_2.zip",
        size: 205_447_663,
        sha256: "bbebea1469996b276683c9299c227b294f85c847039c82633218186a4ad4fbf2",
    },
    Temurin {
        major: 25,
        version: "25.0.5.1",
        folder: "jdk-25.0.5.1+2",
        url: "https://github.com/adoptium/temurin25-binaries/releases/download/jdk-25.0.5.1%2B2/OpenJDK25U-jdk_x64_windows_hotspot_25.0.5.1_2.zip",
        size: 141_295_462,
        sha256: "849d380ab0a64d9098e7d3a2de28beb73841c3b255c8284f019ccd8748c5eb5b",
    },
    Temurin {
        major: 27,
        version: "27.0.1.1",
        folder: "jdk-27.0.1.1+4",
        url: "https://github.com/adoptium/temurin27-binaries/releases/download/jdk-27.0.1.1%2B4/OpenJDK27U-jdk_x64_windows_hotspot_27.0.1.1_4.zip",
        size: 142_778_498,
        sha256: "e3e9ac4d0f9213ae8b79021063bcfe3111aabf42b94b9a28e836fe75e719fd87",
    },
];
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

/// 받는 중인 Temurin의 주 판(0: 없음. 한 번에 하나)과, 그만두라는 표시.
static JDK_INSTALLING: AtomicU32 = AtomicU32::new(0);
static JDK_CANCEL: AtomicBool = AtomicBool::new(false);
/// 떠 있는 분석 서버(프로젝트 열쇠)가 쓰는 폴더들(서버를 돌리는 자바, 프로젝트 JDK, API jar를 준 톰캣). 쓰는 것은 지우지 못하게.
pub(crate) static JDKS_IN_USE: LazyLock<Mutex<HashMap<String, Vec<String>>>> = LazyLock::new(Default::default);
/// 설치 중인지(한 번에 하나).
static INSTALLING: AtomicBool = AtomicBool::new(false);
/// 분석 서버가 떠 있는(또는 띄우는 중인) 프로젝트의 열쇠.
static BUSY: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);

pub(crate) fn data_dir() -> Result<PathBuf, String> {
    crate::data_dir().ok_or_else(|| "LOCALAPPDATA 폴더를 찾지 못했습니다.".to_string())
}

/// 경로를 보통 글로(`\\?\` 앞붙이를 뗀다).
pub(crate) fn text_of(path: &Path) -> String {
    plain_path(&path.to_string_lossy())
}

// ───────────────────────── JDK ─────────────────────────

#[derive(Serialize, Clone)]
pub struct Jdk {
    home: String,
    version: String,
    major: u32,
    /// `bin\javac.exe`가 있다(없으면 JRE: 분석 서버를 돌리는 데만 쓴다).
    compiler: bool,
    /// 어디서 찾았는지: `listed`(사용자가 등록한 폴더) · `JAVA_HOME` · `PATH` · `found`(흔한 자리·레지스트리) · `cypher`(Cypher가 받은 Temurin)
    source: &'static str,
}

/// 화면이 준 JDK 폴더를 검사한다: 전체 경로, 공유 폴더 아님, `.`·`..` 없음, `bin\java.exe`와 `release`가 있음.
fn check_jdk(home: &str, source: &'static str) -> Result<Jdk, String> {
    if share_of(home).is_some() {
        return Err("공유 폴더(네트워크)의 JDK는 쓰지 않습니다.".into());
    }
    let path = PathBuf::from(home);
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::CurDir | Component::ParentDir)) {
        return Err("JDK 폴더 경로가 전체 경로가 아닙니다.".into());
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
    let (version, major) = core::jdk_release_version(&text).ok_or_else(|| format!("JDK 버전을 읽지 못했습니다: {home}"))?;
    let compiler = canonical.join("bin").join("javac.exe").is_file();
    Ok(Jdk { home: text_of(&canonical), version, major, compiler, source })
}

/// Cypher가 받은 Temurin을 두는 폴더.
fn jdks_dir() -> Result<PathBuf, String> {
    Ok(data_dir()?.join("jdks"))
}

/// 레지스트리(`HKLM\SOFTWARE\JavaSoft`)에 적힌 JDK 폴더들. Oracle 등의 설치 프로그램이 적는다.
fn registry_jdks() -> Vec<String> {
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::System::Registry::{RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ};
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let mut homes = Vec::new();
    for base in [r"SOFTWARE\JavaSoft\JDK", r"SOFTWARE\JavaSoft\Java Development Kit"] {
        let base = wide(base);
        let mut key = HKEY::default();
        // SAFETY: 널로 끝나는 이름과 지역 변수의 자리만 넘긴다. 연 열쇠는 아래에서 닫는다.
        if unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, PCWSTR(base.as_ptr()), None, KEY_READ, &mut key) }.is_err() {
            continue;
        }
        for index in 0..64 {
            let mut name = [0u16; 256];
            let mut length = name.len() as u32;
            // SAFETY: 열린 열쇠와, 길이를 함께 알려 준 버퍼다.
            if unsafe { RegEnumKeyExW(key, index, Some(PWSTR(name.as_mut_ptr())), &mut length, None, None, None, None) }.is_err() {
                break;
            }
            let mut data = [0u16; 1024];
            let mut bytes = std::mem::size_of_val(&data) as u32;
            let value = wide("JavaHome");
            // SAFETY: name은 널로 끝나고(RegEnumKeyExW가 붙인다), data의 크기를 바이트로 알려 준다.
            let read = unsafe { RegGetValueW(key, PCWSTR(name.as_ptr()), PCWSTR(value.as_ptr()), RRF_RT_REG_SZ, None, Some(data.as_mut_ptr().cast()), Some(&mut bytes)) };
            if read.is_ok() {
                let end = data.iter().position(|&c| c == 0).unwrap_or(data.len());
                homes.push(String::from_utf16_lossy(&data[..end]));
            }
        }
        // SAFETY: 위에서 연 열쇠를 한 번 닫는다.
        let _ = unsafe { RegCloseKey(key) };
    }
    homes
}

/// 이 PC에서 자바를 찾는다(찾는 차례대로, 같은 폴더는 한 번만): 사용자가 등록한 폴더(`listed`) → JAVA_HOME → PATH → 흔한 자리 → 레지스트리 → Cypher가 받은 것.
fn find_jdks(listed: &[String]) -> Vec<Jdk> {
    let mut found: Vec<Jdk> = Vec::new();
    let mut push = |jdk: Jdk| {
        if !found.iter().any(|f| f.home.eq_ignore_ascii_case(&jdk.home)) {
            found.push(jdk);
        }
    };
    for home in listed.iter().take(100) {
        if let Ok(jdk) = check_jdk(home.trim(), "listed") {
            push(jdk);
        }
    }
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
    const VENDORS: &[&str] = &[
        "Java", "Eclipse Adoptium", "Eclipse Foundation", "AdoptOpenJDK", "Amazon Corretto", "Zulu", "BellSoft", "Semeru", "OpenJDK", "RedHat", "ojdkbuild",
    ];
    for var in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"] {
        if let Some(pf) = std::env::var_os(var).map(PathBuf::from) {
            bases.extend(VENDORS.iter().map(|vendor| (pf.join(vendor), None)));
            bases.push((pf.join("Microsoft"), Some("jdk-")));
        }
    }
    // 관리자 권한 없이 사용자 자리에 설치한 것
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        bases.push((local.join("Programs").join("Eclipse Adoptium"), None));
    }
    if let Some(profile) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
        bases.push((profile.join(".jdks"), None));
        // scoop: apps\<이름>\current(지금 판으로 이은 폴더). 자바가 아닌 앱은 bin\java.exe가 없어 걸러진다.
        if let Ok(apps) = fs::read_dir(profile.join("scoop").join("apps")) {
            for app in apps.flatten().take(500) {
                if let Ok(jdk) = check_jdk(&text_of(&app.path().join("current")), "found") {
                    push(jdk);
                }
            }
        }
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
    for home in registry_jdks() {
        if let Ok(jdk) = check_jdk(&home, "found") {
            push(jdk);
        }
    }
    if let Some(entries) = jdks_dir().ok().and_then(|dir| fs::read_dir(dir).ok()) {
        for entry in entries.flatten().filter(|e| !e.file_name().to_string_lossy().starts_with('.')) {
            if let Ok(jdk) = check_jdk(&text_of(&entry.path()), "cypher") {
                push(jdk);
            }
        }
    }
    found
}

/// 고르기 함수에 넘길 사실만.
fn facts(jdks: &[Jdk]) -> Vec<core::JdkFacts> {
    jdks.iter().map(|jdk| core::JdkFacts { home: jdk.home.clone(), major: jdk.major, compiler: jdk.compiler }).collect()
}

/// 사용자가 등록하려는 JDK 폴더를 검사한다(`bin\javac.exe`가 있고 자바 8 이상). 쓸 수 있으면 그 JDK.
#[tauri::command]
pub async fn java_jdk_check(path: String) -> Result<Jdk, String> {
    blocking(move || {
        let jdk = check_jdk(path.trim(), "listed")?;
        if !jdk.compiler {
            return Err(format!("컴파일러(bin\\javac.exe)가 없는 폴더입니다(JRE). JDK 폴더를 선택하세요: {}", jdk.home));
        }
        if jdk.major < core::MIN_PROJECT_JDK {
            return Err(format!("자바 {} 이상의 JDK만 쓸 수 있습니다(선택한 JDK: 자바 {}).", core::MIN_PROJECT_JDK, jdk.version));
        }
        Ok(jdk)
    })
    .await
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

impl Maven {
    /// 띄울 배치 파일(`mvnw.cmd`·`mvn.cmd`).
    pub(crate) fn path(&self) -> &str {
        &self.path
    }
}

/// 쓸 Maven을 찾는다: 프로젝트·위쪽의 래퍼 → PATH·MAVEN_HOME·M2_HOME → Cypher가 받은 것.
pub(crate) fn find_maven(root: Option<&Path>) -> Option<Maven> {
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

/// 받을 수 있는 Temurin 한 줄.
#[derive(Serialize)]
pub struct TemurinRow {
    major: u32,
    version: &'static str,
    size: u64,
}

#[derive(Serialize)]
pub struct Tools {
    /// 프로젝트 JDK(분석의 기준이자 Maven의 JAVA_HOME). 하나도 없으면 None.
    project: Option<Jdk>,
    /// 사용자가 이 프로젝트에 고른 폴더를 쓸 수 없는 까닭(그때는 자동으로 고른 것이 project다).
    chosen_problem: Option<String>,
    /// 분석 서버를 돌릴 자바(`server_min` 이상). 없으면 None.
    server: Option<Jdk>,
    server_min: u32,
    /// 찾은 것 모두(JRE도. `compiler`로 가린다).
    jdks: Vec<Jdk>,
    /// 분석 서버 설정 `java.configuration.runtimes`.
    runtimes: Vec<core::Runtime>,
    /// 분석 서버가 아는 가장 높은 자바 판.
    known_java: u32,
    /// Cypher가 받아 줄 수 있는 JDK와, 받는 중인 것의 주 판.
    temurin: Vec<TemurinRow>,
    jdk_installing: Option<u32>,
    /// 설치된 jdtls 폴더.
    jdtls: Option<String>,
    jdtls_version: &'static str,
    /// jdtls를 설치하는 중이다.
    installing: bool,
    maven: Option<Maven>,
    /// Cypher가 받는 Maven의 판과, 그것을 설치하는 중인지.
    maven_version: &'static str,
    maven_installing: bool,
}

/// JDK·jdtls·Maven의 상태. `root`는 Maven 래퍼를 찾을 프로젝트 폴더, `want`는 프로젝트가 바라는 자바 판(모르면 None),
/// `chosen`은 사용자가 이 프로젝트에 고른 JDK 폴더, `listed`는 등록해 둔 JDK 폴더들.
#[tauri::command]
pub async fn java_tools(root: Option<String>, want: Option<u32>, chosen: Option<String>, listed: Option<Vec<String>>) -> Result<Tools, String> {
    blocking(move || {
        let jdks = find_jdks(&listed.unwrap_or_default());
        let facts = facts(&jdks);
        let chosen = chosen.map(|c| c.trim().to_string()).filter(|c| !c.is_empty());
        let java_home = std::env::var_os("JAVA_HOME").and_then(|home| check_jdk(&home.to_string_lossy(), "JAVA_HOME").ok()).map(|jdk| jdk.home);
        let project = core::pick_project_jdk(&facts, want, chosen.as_deref(), java_home.as_deref());
        let chosen_problem = chosen
            .filter(|home| project.is_none_or(|p| !same_path(Path::new(&jdks[p].home), Path::new(home))))
            .map(|home| format!("이 프로젝트에 지정한 JDK 폴더를 쓸 수 없어 자동으로 선택합니다: {home}"));
        let server = core::pick_server_java(&facts, MIN_JDK);
        let root = root.map(PathBuf::from).filter(|p| p.is_absolute() && p.is_dir() && share_of(&p.to_string_lossy()).is_none());
        Ok(Tools {
            project: project.map(|i| jdks[i].clone()),
            chosen_problem,
            server: server.map(|i| jdks[i].clone()),
            server_min: MIN_JDK,
            runtimes: core::runtimes(&facts, project, want),
            jdks,
            known_java: core::MAX_KNOWN_JAVA,
            temurin: TEMURIN.iter().map(|t| TemurinRow { major: t.major, version: t.version, size: t.size }).collect(),
            jdk_installing: Some(JDK_INSTALLING.load(Ordering::SeqCst)).filter(|&major| major != 0),
            jdtls: installed_jdtls().map(|p| text_of(&p)),
            jdtls_version: JDTLS_VERSION,
            installing: INSTALLING.load(Ordering::SeqCst),
            maven: find_maven(root.as_deref()),
            maven_version: MAVEN_VERSION,
            maven_installing: MAVEN_INSTALLING.load(Ordering::SeqCst),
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

/// 사용자가 그만둔 설치의 오류 글.
const CANCELLED: &str = "설치를 취소했습니다.";

/// 푼 폴더를 제자리에 놓는다(이름 바꾸기). 막 푼 실행 파일을 백신이 살펴보는 동안에는 이름을 바꿀 수 없어, 10초까지 다시 해 본다.
pub(crate) fn place(from: &Path, to: &Path) -> std::io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match fs::rename(from, to) {
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && Instant::now() < deadline => std::thread::sleep(Duration::from_millis(300)),
            other => return other,
        }
    }
}

/// 받을 것: 주소, 크기, 해시(sha256이나 sha512, 16진수 소문자).
pub(crate) struct Download {
    pub what: &'static str,
    pub url: &'static str,
    pub size: u64,
    pub sha256: Option<&'static str>,
    pub sha512: Option<&'static str>,
}

/// 파일을 받아 `to`에 저장하며 크기와 해시를 확인한다. 진행을 5%마다 알린다. `cancel`이 서면 그만둔다.
pub(crate) fn download(spec: &Download, to: &Path, say: &dyn Fn(String), cancel: Option<&AtomicBool>) -> Result<(), String> {
    let what = spec.what;
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(10)).timeout_read(Duration::from_secs(60)).redirects(5).build();
    say(format!("다운로드 중: {}", spec.url));
    let response = agent.get(spec.url).set("User-Agent", "Cypher").call().map_err(|e| format!("{what}을(를) 다운로드하지 못했습니다: {e}"))?;
    receive(spec, response.into_reader(), to, say, cancel)
}

/// 받은 흐름을 `to`에 저장하며 크기와 해시를 확인한다. 하나라도 다르면 오류(부른 쪽은 임시 폴더째 버린다).
fn receive(spec: &Download, body: impl Read, to: &Path, say: &dyn Fn(String), cancel: Option<&AtomicBool>) -> Result<(), String> {
    let mut reader = body.take(spec.size + 1);
    let mut file = fs::File::create(to).map_err(err)?;
    let mut sha256 = Sha256::new();
    let mut sha512 = Sha512::new();
    let mut total = 0u64;
    let mut buf = vec![0u8; 64 * 1024];
    let step = |n: u64| n.saturating_mul(20) / spec.size.max(1);
    loop {
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            return Err(CANCELLED.into());
        }
        let read = reader.read(&mut buf).map_err(|e| format!("다운로드 중에 연결이 끊겼습니다: {e}"))?;
        if read == 0 {
            break;
        }
        if step(total + read as u64) != step(total) {
            let now = total + read as u64;
            say(format!("다운로드 중… {} / {} ({}%)", megabytes(now), megabytes(spec.size), now * 100 / spec.size.max(1)));
        }
        total += read as u64;
        sha256.update(&buf[..read]);
        sha512.update(&buf[..read]);
        file.write_all(&buf[..read]).map_err(err)?;
    }
    file.flush().map_err(err)?;
    if total != spec.size {
        return Err(format!("다운로드한 파일의 크기가 다릅니다({total}바이트, 예상 크기 {}바이트).", spec.size));
    }
    if let Some(expected) = spec.sha256 {
        if hex(&sha256.finalize()) != expected {
            return Err("다운로드한 파일의 SHA-256이 일치하지 않아 설치하지 않았습니다.".into());
        }
        say("SHA-256을 확인했습니다.".into());
    }
    if let Some(expected) = spec.sha512 {
        if hex(&sha512.finalize()) != expected {
            return Err("다운로드한 파일의 SHA-512가 일치하지 않아 설치하지 않았습니다.".into());
        }
        say("SHA-512를 확인했습니다.".into());
    }
    Ok(())
}

fn download_jdtls(to: &Path, say: &dyn Fn(String)) -> Result<(), String> {
    download(&Download { what: "jdtls", url: JDTLS_URL, size: JDTLS_SIZE, sha256: Some(JDTLS_SHA256), sha512: None }, to, say, None)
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
            return Err(std::io::Error::other("압축 파일 안의 항목이 너무 많습니다"));
        }
        let Some(parts) = core::safe_relative(&entry.path) else {
            return Err(std::io::Error::other(format!("압축 파일 안에 쓸 수 없는 경로가 있습니다: {}", entry.path)));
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
                    return Err(std::io::Error::other("압축을 푼 파일이 너무 큽니다"));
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

/// 받아 풀 작업 폴더(`.work-…`)를 만든다. 부른 쪽이 끝에 지운다.
pub(crate) fn work_dir(base: &Path) -> Result<PathBuf, String> {
    fs::create_dir_all(base).map_err(err)?;
    clean_work(base);
    let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let work = base.join(format!(".work-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&work).map_err(err)?;
    Ok(work)
}

/// zip(메모리에 읽어 둔 것)을 `to` 폴더에 푼다. 압축 안의 경로가 밖으로 나가거나 쓸 수 없는 이름이면 멈춘다.
/// 링크는 풀지 않고, 저장·deflate가 아닌 압축 방식이나 CRC가 맞지 않는 항목이 있으면 멈춘다.
pub(crate) fn unzip(data: &[u8], to: &Path, max_total: u64) -> Result<(), String> {
    let entries = core::zip_entries(data)?;
    if entries.len() > MAX_ENTRIES {
        return Err("압축 파일 안의 항목이 너무 많습니다".into());
    }
    fs::create_dir_all(to).map_err(err)?;
    let mut written = 0u64;
    for entry in entries {
        let Some(parts) = core::safe_relative(&entry.name) else {
            return Err(format!("압축 파일 안에 쓸 수 없는 경로가 있습니다: {}", entry.name));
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
            return Err("압축을 푼 파일이 너무 큽니다".into());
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
            other => return Err(format!("지원하지 않는 압축 방식입니다({other}): {}", entry.name)),
        };
        let mut crc = flate2::Crc::new();
        crc.update(&body);
        if body.len() as u64 != entry.size || crc.sum() != entry.crc {
            return Err(format!("압축 파일 안의 파일이 손상되었습니다: {}", entry.name));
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
    let work = work_dir(&base)?;
    let result = (|| -> Result<(), String> {
        let archive = work.join("maven.zip");
        download(&Download { what: "Maven", url: MAVEN_URL, size: MAVEN_SIZE, sha256: None, sha512: Some(MAVEN_SHA512) }, &archive, say, None)?;
        say("압축을 푸는 중…".into());
        let data = fs::read(&archive).map_err(err)?;
        let out = work.join("out");
        unzip(&data, &out, 64 << 20)?;
        let inner = out.join(format!("apache-maven-{MAVEN_VERSION}"));
        if !inner.join("bin").join("mvn.cmd").is_file() || !inner.join("boot").is_dir() {
            return Err("다운로드한 Maven에 bin\\mvn.cmd나 boot 폴더가 없습니다.".into());
        }
        if target.exists() {
            fs::remove_dir_all(&target).map_err(|e| format!("이전 Maven 폴더를 삭제하지 못했습니다: {e}"))?;
        }
        place(&inner, &target).map_err(|e| format!("Maven을 설치 폴더로 옮기지 못했습니다: {e}"))?;
        Ok(())
    })();
    let _ = fs::remove_dir_all(&work);
    result?;
    let mvn = target.join("bin").join("mvn.cmd");
    say(format!("설치했습니다: {}", mvn.display()));
    crate::log(&format!("Maven을 설치했습니다(판 {MAVEN_VERSION}): {}", target.display()));
    Ok(text_of(&mvn))
}

/// 받는 중인 Temurin 표시를 내린다.
struct JdkInstalling;

impl Drop for JdkInstalling {
    fn drop(&mut self) {
        JDK_INSTALLING.store(0, Ordering::SeqCst);
    }
}

/// Temurin JDK를 받아 `%LOCALAPPDATA%\cypher\jdks\<판>`에 놓는다. 설치한 폴더.
fn install_temurin(major: u32, say: &dyn Fn(String)) -> Result<String, String> {
    let spec = TEMURIN.iter().find(|t| t.major == major).ok_or_else(|| format!("Cypher에서 설치할 수 없는 JDK입니다: 자바 {major}"))?;
    JDK_INSTALLING
        .compare_exchange(0, major, Ordering::SeqCst, Ordering::SeqCst)
        .map_err(|now| format!("이미 Temurin {now} 설치가 진행 중입니다."))?;
    let _installing = JdkInstalling;
    JDK_CANCEL.store(false, Ordering::SeqCst);
    let base = jdks_dir()?;
    let target = base.join(spec.folder);
    if check_jdk(&text_of(&target), "cypher").is_ok_and(|jdk| jdk.compiler) {
        say(format!("이미 설치되어 있습니다: {}", target.display()));
        return Ok(text_of(&target));
    }
    let work = work_dir(&base)?;
    let result = (|| -> Result<(), String> {
        let archive = work.join("jdk.zip");
        download(&Download { what: "Temurin JDK", url: spec.url, size: spec.size, sha256: Some(spec.sha256), sha512: None }, &archive, say, Some(&JDK_CANCEL))?;
        say("압축을 푸는 중…".into());
        let out = work.join("out");
        unzip(&fs::read(&archive).map_err(err)?, &out, MAX_UNPACKED)?;
        if JDK_CANCEL.load(Ordering::SeqCst) {
            return Err(CANCELLED.into());
        }
        let inner = out.join(spec.folder);
        let jdk = check_jdk(&text_of(&inner), "cypher")?;
        if jdk.major != major || !jdk.compiler {
            return Err(format!("다운로드한 JDK가 자바 {major}의 JDK가 아닙니다(자바 {}).", jdk.version));
        }
        if target.exists() {
            fs::remove_dir_all(&target).map_err(|e| format!("설치가 끝나지 않은 폴더를 삭제하지 못했습니다: {e}"))?;
        }
        place(&inner, &target).map_err(|e| format!("JDK를 설치 폴더로 옮기지 못했습니다: {e}"))
    })();
    let _ = fs::remove_dir_all(&work);
    result?;
    say(format!("설치했습니다: {}", target.display()));
    crate::log(&format!("Temurin {} JDK를 설치했습니다: {}", spec.version, target.display()));
    Ok(text_of(&target))
}

/// 받는 중인 Temurin을 그만둔다(받은 만큼 버린다).
#[tauri::command]
pub fn java_jdk_cancel() {
    JDK_CANCEL.store(true, Ordering::SeqCst);
}

/// Cypher가 받은 JDK를 지운다. 다른 폴더의 JDK는 지우지 않고, 쓰고 있는 것(떠 있는 분석 서버, 그 폴더에서 도는 프로세스)도 지우지 않는다.
#[tauri::command]
pub async fn java_jdk_remove(home: String) -> Result<(), String> {
    blocking(move || {
        let base = fs::canonicalize(jdks_dir()?).map_err(|_| "Cypher가 설치한 JDK가 없습니다.".to_string())?;
        remove_received(&base, &home, "JDK")
    })
    .await
}

/// `base` 바로 아래에 받아 둔 것(`what`: JDK·톰캣) 하나를 지운다. 쓰고 있으면 지우지 않는다.
pub(crate) fn remove_received(base: &Path, home: &str, what: &str) -> Result<(), String> {
    let dir = fs::canonicalize(home).map_err(|_| format!("폴더가 없습니다: {home}"))?;
    if dir.parent() != Some(base) {
        return Err(format!("Cypher가 설치한 {what}만 삭제할 수 있습니다: {home}"));
    }
    let shown = text_of(&dir);
    if crate::java_tomcat::in_use(&shown) {
        return Err(format!("분석 서버가 사용 중이라 삭제하지 않았습니다. 이 폴더를 쓰는 프로젝트 항목에서 다른 {what} 폴더를 선택하거나 항목을 닫은 뒤 다시 시도하세요."));
    }
    let mut system = sysinfo::System::new();
    system.refresh_processes_specifics(sysinfo::ProcessesToUpdate::All, true, sysinfo::ProcessRefreshKind::nothing().with_exe(sysinfo::UpdateKind::Always));
    if system.processes().values().filter_map(|p| p.exe()).any(|exe| within(Path::new(&shown), exe)) {
        return Err(format!("이 {what} 폴더의 프로그램이 실행 중이라 삭제하지 않았습니다. 실행을 중지한 뒤 다시 시도하세요."));
    }
    // 먼저 이름을 바꾼다: 안의 파일을 누가 열고 있으면(실행 중인 톰캣의 jar 등) 여기서 막혀, 반쯤 지운 것이 남지 않는다.
    let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let away = base.join(format!(".work-del-{nanos}"));
    fs::rename(&dir, &away).map_err(|e| format!("이 {what} 폴더를 사용 중인 프로그램이 있어 삭제하지 못했습니다. 실행을 중지한 뒤 다시 시도하세요: {e}"))?;
    if let Err(e) = fs::remove_dir_all(&away) {
        crate::log(&format!("지운 {what} 폴더의 남은 파일을 치우지 못했습니다({}): {e}", away.display()));
    }
    crate::log(&format!("받은 {what} 폴더를 지웠습니다: {shown}"));
    Ok(())
}

/// 도구를 설치한다(사용자가 [설치]를 눌렀을 때만 화면이 부른다). `what`: `jdtls`·`maven`·`temurin-<주 판>`·`tomcat-<주 판>`. 진행은 `on_output`으로 한 줄씩 알린다.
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
    if let Some(major) = what.strip_prefix("temurin-").and_then(|m| m.parse::<u32>().ok()) {
        return blocking(move || {
            let say = |line: String| {
                let _ = on_output.send(line);
            };
            install_temurin(major, &say)
        })
        .await;
    }
    if let Some(major) = what.strip_prefix("tomcat-").and_then(|m| m.parse::<u32>().ok()) {
        return blocking(move || {
            let say = |line: String| {
                let _ = on_output.send(line);
            };
            crate::java_tomcat::install_tomcat(major, &say)
        })
        .await;
    }
    if what != "jdtls" {
        return Err(format!("설치할 수 없는 항목입니다: {what}"));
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
        let work = work_dir(&base)?;
        let result = (|| -> Result<PathBuf, String> {
            let archive = work.join("jdtls.tar.gz");
            download_jdtls(&archive, &say)?;
            say("압축을 푸는 중…".into());
            let out = work.join("out");
            unpack(&archive, &out)?;
            if launcher(&out).is_none() || !out.join("config_win").join("config.ini").is_file() {
                return Err("다운로드한 jdtls에 실행 파일(launcher jar)이나 Windows 설정(config_win)이 없습니다.".into());
            }
            let target = jdtls_dir()?;
            if target.exists() {
                // 반쯤 남은 폴더(옛 판의 실패 등): 설치된 것이 아니므로 치우고 놓는다.
                fs::remove_dir_all(&target).map_err(|e| format!("이전 jdtls 폴더를 삭제하지 못했습니다: {e}"))?;
            }
            place(&out, &target).map_err(|e| format!("jdtls를 설치 폴더로 옮기지 못했습니다: {e}"))?;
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

/// 설치된 분석 서버에 함께 든 JUnit 4와 hamcrest(Eclipse의 JUnit 4 컨테이너로 테스트를 돌릴 때 쓴다). 없으면 빈 목록.
pub(crate) fn bundled_junit4() -> Vec<cypher_core::java_layout::Library> {
    let Some(plugins) = installed_jdtls().map(|dir| dir.join("plugins")) else { return Vec::new() };
    let mut list: Vec<String> = fs::read_dir(plugins)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let name = e.file_name().to_string_lossy().to_lowercase();
            (name.starts_with("org.junit_4") || name.starts_with("org.hamcrest_")) && name.ends_with(".jar")
        })
        .map(|e| text_of(&e.path()))
        .collect();
    list.sort();
    list.into_iter().map(|path| cypher_core::java_layout::Library { path, source: None }).collect()
}

// ───────────────────────── 프로젝트 정보 ─────────────────────────

#[derive(Serialize, Default)]
pub struct JavaProject {
    /// 종류: `maven` | `eclipse` | `plain`(순수 자바) | `gradle`(편집만) | `none`(자바 프로젝트가 아님).
    pub kind: String,
    /// 도구 줄에 보일 이름표(`Maven · Spring Boot`, `Eclipse · 웹` …).
    pub label: String,
    pub web: bool,
    /// 톰캣에 올릴 수 있는 것: Maven이면 war 모듈들(Spring Boot는 빼고), 아니면 웹 폴더가 있는 프로젝트 자신.
    pub wars: Vec<crate::java_tomcat::War>,
    /// Spring Framework를 쓴다(이 pom이나 모듈).
    pub spring: bool,
    /// 모듈 가운데 Spring Boot가 있다(이 폴더에서 바로 spring-boot:run을 돌릴 수 있다는 뜻은 아니다).
    pub spring_module: bool,
    /// Maven이 아닌 프로젝트의 구성.
    pub layout: Option<crate::java_plain::Layout>,
    /// 그 폴더에 pom.xml이 있는지.
    pub pom: bool,
    /// pom.xml을 읽지 못한 까닭.
    error: Option<String>,
    group_id: Option<String>,
    artifact_id: Option<String>,
    pub name: Option<String>,
    pub packaging: Option<String>,
    /// 이 pom의 모듈(여러 모듈 프로젝트의 뿌리면 비어 있지 않다).
    pub modules: Vec<String>,
    /// 이 폴더를 모듈로 둔 위쪽 프로젝트 가운데 맨 위의 폴더(이 폴더가 여러 모듈 프로젝트의 한 모듈이면).
    aggregator: Option<String>,
    /// 그 폴더에 pom.xml이 없을 때, 위쪽에서 가장 가까운 프로젝트(pom.xml·.classpath)의 폴더.
    parent_pom: Option<String>,
    pub spring_boot: bool,
    /// 의존성에 Lombok이 있다.
    lombok: bool,
    /// 프로젝트가 바라는 자바 판(정수. 모르면 None).
    pub java_version: Option<u32>,
    /// 이 프로젝트(또는 여러 모듈의 뿌리)에 mvnw.cmd가 있다.
    mvnw: bool,
    /// 이 프로젝트에 함께 적용되는 Maven 설정이 있는 위쪽 폴더들(가까운 것부터): 부모 pom(`pom.xml`), `.mvn\`.
    /// 화면은 이 폴더들을 모두 이미 신뢰했을 때만 새 프로젝트를 묻지 않고 신뢰한다.
    upper: Vec<String>,
}

/// pom.xml을 읽는다(크기 제한).
pub(crate) fn read_pom_at(dir: &Path) -> Result<core::Pom, String> {
    let path = dir.join("pom.xml");
    let meta = fs::metadata(&path).map_err(err)?;
    if meta.len() > 8 << 20 {
        return Err("pom.xml이 너무 큽니다".into());
    }
    let bytes = fs::read(&path).map_err(err)?;
    core::read_pom(&String::from_utf8_lossy(&bytes))
}

/// 프로젝트가 바라는 자바 판: 이 pom → 디스크의 부모 pom들(relativePath) → Spring Boot 부모의 기본 → 모듈들 가운데 가장 높은 것.
/// 저장소에만 있는 부모 pom(회사 공용 부모 등)은 읽지 않는다: 그때는 None.
fn wanted_java(dir: &Path, pom: &core::Pom) -> Option<u32> {
    let mut at = dir.to_path_buf();
    let mut now = pom.clone();
    for _ in 0..8 {
        if now.java_version.is_some() {
            return now.java_version;
        }
        let Some(parent) = now.parent.take() else { break };
        if parent.artifact_id.as_deref() == Some("spring-boot-starter-parent") {
            return parent.version.as_deref().and_then(core::boot_default_java);
        }
        let Some(relative) = parent.relative_path else { break };
        let Some(path) = cypher_core::java_layout::join_inside(&at, &relative) else { break };
        let up = if path.is_dir() { path } else { path.parent().map(Path::to_path_buf).unwrap_or(path) };
        let Ok(next) = read_pom_at(&up) else { break };
        // 부모가 맞는지 이름으로 본다(`../pom.xml`은 Maven의 기본값이라 상관없는 프로젝트일 수 있다).
        if next.artifact_id != parent.artifact_id {
            break;
        }
        at = up;
        now = next;
    }
    pom.modules.iter().take(200).filter_map(|m| read_pom_at(&cypher_core::java_layout::join_inside(dir, m)?).ok()?.java_version).max()
}

/// 두 경로가 같은지(대소문자·구분자·끝의 `\` 무시. 정규화하지 않은 글로 견준다).
pub(crate) fn same_path(a: &Path, b: &Path) -> bool {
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

/// 프로젝트 폴더를 알아본다: 종류와 이름표, pom.xml, 이름, 모듈, 위쪽의 여러 모듈 프로젝트, Spring Boot, 자바 판, 위쪽의 Maven 설정.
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
                    info.java_version = wanted_java(&root, &pom);
                    info.group_id = pom.group_id;
                    info.artifact_id = pom.artifact_id;
                    info.name = pom.name;
                    info.packaging = pom.packaging;
                    info.modules = pom.modules;
                    info.spring_boot = pom.spring_boot;
                    info.spring = pom.spring;
                    info.lombok = pom.lombok;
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
            if (has_pom || dir.join(".classpath").is_file()) && !info.pom && info.parent_pom.is_none() {
                info.parent_pom = Some(dir.to_string_lossy().into_owned());
            }
            if has_pom || dir.join(".mvn").is_dir() {
                info.upper.push(dir.to_string_lossy().into_owned());
            }
            up = dir.parent();
        }
        let base = info.aggregator.as_ref().map(PathBuf::from).unwrap_or_else(|| root.clone());
        info.mvnw = root.join("mvnw.cmd").is_file() || base.join("mvnw.cmd").is_file();
        crate::java_plain::describe(&root, &mut info);
        if info.kind != "maven" {
            // 위쪽의 Maven 설정은 Maven이 아닌 프로젝트에 적용되지 않는다.
            info.upper.clear();
        }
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
    /// 서버에 뿌리로 알릴 폴더(Maven이 아닌 프로젝트의 분석용 프로젝트). Maven이면 None(프로젝트 폴더가 뿌리다).
    workspace: Option<String>,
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
        lock(&JDKS_IN_USE).remove(&self.0);
        lock(&BUSY).remove(&self.0);
    }
}

/// 실행 중인 것이 쓰는 작업 폴더(`java-run\<열쇠>`, `tomcat-run\<열쇠>`) → 실행 번호. 끝난 것은 다음에 볼 때 걷는다.
static WORKS: LazyLock<Mutex<HashMap<PathBuf, u32>>> = LazyLock::new(Default::default);

fn work_busy(dir: &Path) -> bool {
    let mut works = lock(&WORKS);
    works.retain(|_, id| rust::run_alive(*id));
    works.contains_key(dir)
}

/// 이 작업 폴더를 쓰는 실행이 없는지 본다(정션 등으로 같은 프로젝트를 두 항목에서 연 것): 있으면 그것의 클래스를 지우게 되므로 실행하지 않는다.
pub(crate) fn free_work(dir: &Path) -> Result<(), String> {
    if work_busy(dir) { Err("같은 폴더를 연 다른 항목에서 이 프로젝트를 이미 실행 중입니다. 그 실행을 중지한 뒤 다시 시도하세요.".into()) } else { Ok(()) }
}

/// 실행 `id`가 도는 동안 작업 폴더를 잡아 둔다.
pub(crate) fn hold_work(dir: PathBuf, id: u32) {
    lock(&WORKS).insert(dir, id);
}

/// 30일 넘게 쓰지 않은 분석·실행 자료 폴더를 치운다(떠 있는 서버·도는 실행의 것은 두고).
pub(crate) fn clean_data(base: &Path) {
    clean_old(base, &|dir| {
        let _ = fs::remove_dir_all(dir);
    });
}

pub(crate) fn clean_old(base: &Path, remove: &dyn Fn(&Path)) {
    let Ok(entries) = fs::read_dir(base) else { return };
    let busy: HashSet<String> = lock(&BUSY).clone();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if busy.contains(&name) || work_busy(&entry.path()) || name.len() != 16 || !name.chars().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        let used = fs::metadata(entry.path().join("last-used")).or_else(|_| entry.metadata()).and_then(|m| m.modified()).ok();
        if used.and_then(|t| t.elapsed().ok()).is_some_and(|age| age > DATA_KEEP) {
            remove(&entry.path());
        }
    }
}

/// 분석 서버에 붙일 Lombok jar: 프로젝트의 것이 너무 낡았으면 같은 저장소에 있는 가장 새 것(`replaced`), 그것도 없으면 None.
#[derive(Serialize)]
pub struct LombokPick {
    jar: Option<String>,
    replaced: bool,
    /// 프로젝트가 쓰는 판.
    version: String,
}

/// `jar`는 프로젝트의 Lombok jar(`…\lombok\<판>\lombok-<판>.jar`). 저장소에 이미 받아 둔 것만 본다(내려받지 않는다).
#[tauri::command]
pub async fn java_lombok_pick(jar: String) -> Result<LombokPick, String> {
    blocking(move || {
        let path = check_lombok(&jar)?;
        let stem = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let version = stem.strip_prefix("lombok-").unwrap_or("").to_string();
        // 저장소의 꼴이 아니면(그 폴더 이름이 판이 아니면) 다른 판을 찾지 않는다.
        let versions = path.parent().filter(|dir| dir.file_name().is_some_and(|n| n.to_string_lossy() == version)).and_then(Path::parent);
        let jar_of = |v: &str| versions.map(|base| base.join(v).join(format!("lombok-{v}.jar")));
        let available: Vec<String> = versions
            .and_then(|base| fs::read_dir(base).ok())
            .map(|entries| entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|v| jar_of(v).is_some_and(|p| p.is_file())).collect())
            .unwrap_or_default();
        Ok(match core::pick_lombok(&version, &available) {
            Some(picked) if picked == version => LombokPick { jar: Some(text_of(&path)), replaced: false, version },
            Some(picked) => LombokPick { jar: jar_of(picked).map(|p| text_of(&p)), replaced: true, version },
            None => LombokPick { jar: None, replaced: false, version },
        })
    })
    .await
}

/// 분석 자료가 지난번과 다른 실행 환경(`runtimes`)으로 만든 것이면 버린다: jdtls는 저장된 프로젝트에 옛 JDK를 그대로 붙여 두고,
/// 다시 띄우며 준 새 설정을 반영하지 않는다(직접 확인. 켜진 채 알림으로 바꾸는 것만 된다).
fn refresh_data(dir: &Path, runtimes: &str) {
    let mark = dir.join("runtimes.txt");
    let now = hex(&Sha256::digest(runtimes.as_bytes()));
    if fs::read_to_string(&mark).is_ok_and(|old| old.trim() == now) {
        return;
    }
    let data = dir.join("data");
    if data.exists() {
        if let Err(e) = fs::remove_dir_all(&data) {
            // 표시를 남기지 않아 다음에 띄울 때 다시 지운다.
            crate::log(&format!("분석 자료를 새로 만들지 못했습니다({}): {e}", data.display()));
            return;
        }
    }
    let _ = fs::write(&mark, now);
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

/// jdtls를 `root`에서 창 없이 띄운다(SPIKE 2.2의 명령). `java`는 서버를 돌릴 자바 폴더(25 이상), `project_jdk`는
/// 프로젝트 JDK 폴더, `tomcat`은 서블릿 API jar를 줄 톰캣 폴더(Maven이 아닌 웹 프로젝트), `runtimes`는 설정에 넣을 실행 환경의 글(바뀌었으면 분석 자료를 새로 만든다), `lombok`은 `-javaagent`로 줄 jar(없으면 생략).
/// 서버의 메시지·끝남은 `rust_lsp_start`와 같은 모양으로 `on_message`에 보내고, 감시한 파일 변경은
/// `{"$cypher":"files","changes":[{"path":…,"type":1|2|3}],"overflow":…}`로 보낸다. 돌려주는 번호로 `rust_lsp_send`·`rust_lsp_stop`을 부른다.
#[tauri::command]
pub async fn java_lsp_start(
    root: String,
    java: String,
    project_jdk: Option<String>,
    tomcat: Option<String>,
    runtimes: String,
    lombok: Option<String>,
    on_message: Channel<InvokeResponseBody>,
) -> Result<JavaLspStarted, String> {
    let generation = LSP_GENERATION.load(Ordering::SeqCst);
    blocking(move || {
        if share_of(&root).is_some() {
            return Err("공유 폴더(네트워크)의 프로젝트는 분석하지 않습니다.".into());
        }
        let root_path = PathBuf::from(&root);
        if !root_path.is_absolute() || !root_path.is_dir() {
            return Err(format!("폴더가 없습니다: {root}"));
        }
        let jdk = check_jdk(&java, "found")?;
        if jdk.major < MIN_JDK {
            return Err(format!("자바: 분석 서버(jdtls)는 자바 {MIN_JDK} 이상에서 실행됩니다(지정한 JDK: 자바 {}).", jdk.major));
        }
        let jdtls = installed_jdtls().ok_or("jdtls가 설치되어 있지 않습니다.")?;
        let launcher = launcher(&jdtls).ok_or("jdtls가 설치되어 있지 않습니다.")?;
        let lombok = lombok.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(check_lombok).transpose()?;
        let key = core::project_key(&root);
        let busy = Busy::take(&key).ok_or("이 프로젝트의 분석 서버가 이미 실행 중입니다(같은 프로젝트를 연 다른 항목이 있거나, 이전 서버가 아직 종료되지 않았습니다).")?;
        let seat = Seat::take()
            .ok_or_else(|| format!("분석 서버가 이미 {MAX_SERVERS}개 실행 중입니다. 쓰지 않는 프로젝트 항목을 닫은 뒤 다시 시도하세요."))?;

        let base = data_dir()?.join("jdtls-data");
        let dir = base.join(&key);
        let data = dir.join("data");
        let config = dir.join("config");
        let major = project_jdk.as_deref().and_then(|home| check_jdk(home, "found").ok()).map(|jdk| jdk.major);
        let tomcat = crate::java_tomcat::chosen_home(tomcat.as_deref());
        lock(&JDKS_IN_USE).insert(key.clone(), std::iter::once(jdk.home.clone()).chain(project_jdk).chain(tomcat.as_deref().map(text_of)).collect());
        // Maven이 아니면 분석용 프로젝트를 만들어 그것을 뿌리로 준다(java_plain.rs). 구성이 바뀌었으면 분석 자료도 새로 만든다.
        let (workspace, layout) = if root_path.join("pom.xml").is_file() {
            (None, String::new())
        } else {
            let shadow = dir.join("project");
            let layout = crate::java_plain::write_shadow(&root_path, &shadow, major, tomcat.as_deref())?;
            (Some(text_of(&shadow)), layout)
        };
        refresh_data(&dir, &format!("{runtimes}{layout}"));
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
        let child = command.spawn().map_err(|e| format!("jdtls를 시작하지 못했습니다({}): {e}", java.display()))?;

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
            workspace,
        })
    })
    .await
}

// ───────────────────────── Maven 실행 ─────────────────────────
//
// [출력] 창의 Maven 실행은 cargo 실행(`rust_run_start`)과 같은 가상 터미널 세션·작업 개체를 쓴다(멈춤·되살리기는 `rust_run_stop`·
// `rust_run_reset`). 다른 점: Maven은 배치 파일(`mvnw.cmd`·`mvn.cmd`)이라 명령 해석기(cmd.exe)를 거친다. 그래서
// ① 프로그램은 백엔드가 찾은 Maven뿐이고(화면은 고르지 못한다) 인자에 명령 해석기가 다르게 읽는 글자를 받지 않는다(core::maven_args_problem),
// ② Maven 앞에서 콘솔의 코드 페이지를 자바에 맞춘다(`console_code_page`): 맞지 않으면 자바가 쓴 한글(System.out, JUnit 메시지,
// Spring Boot 로그)이 깨진다. 시험해 본 조합은 target\java-ide\PROGRESS.md 2단계에 적었다.

/// 명령 해석기의 명령줄에 그대로 넣어도 되는 경로인지(따옴표로 감싸도 cmd가 다시 읽는 `%`·`^`·`!` 등이 없다).
/// 괄호와 명령 해석기가 구분자로 읽는 `,` `;` `=`는 공백이 있어 따옴표로 감싸질 때만 받는다(`C:\Program Files (x86)\…`).
pub(crate) fn cmd_safe_path(path: &str) -> bool {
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
        return Err(format!("실행할 폴더 경로가 전체 경로가 아닙니다: {cwd}"));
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

/// 그 판의 자바가 콘솔에 쓰는 글의 코드 페이지. 자바 18부터는 UTF-8이 기본이라 65001, 17까지는 시스템의 ANSI 코드 페이지(한국어 Windows는 949)다.
/// 17까지의 자바에 65001을 주면 System.out의 한글이 깨진다(JDK 8에서 직접 확인).
fn console_code_page(major: u32) -> u32 {
    if major >= 18 {
        return 65001;
    }
    // SAFETY: 인자가 없고 값만 돌려준다.
    unsafe { windows::Win32::Globalization::GetACP() }
}

/// 실행에 쓸 JDK의 환경.
pub(crate) struct JdkEnv {
    pub vars: Vec<(String, String)>,
    /// PATH 맨 앞에 둘 폴더.
    pub bin: PathBuf,
    pub code_page: u32,
    pub major: u32,
}

/// 실행(Maven 등)에 쓸 JDK의 환경: JAVA_HOME, PATH 맨 앞에 둘 `bin`, 콘솔의 코드 페이지. Maven이 아닌 실행도 이대로 쓸 수 있다.
pub(crate) fn jdk_env(home: &str) -> Result<JdkEnv, String> {
    let jdk = check_jdk(home, "found").map_err(|e| format!("no-jdk: 프로젝트 JDK를 쓸 수 없습니다: {e}"))?;
    if !jdk.compiler {
        return Err(format!("no-jdk: 컴파일러가 없는 폴더(JRE)로는 실행하지 않습니다: {}", jdk.home));
    }
    let bin = PathBuf::from(&jdk.home).join("bin");
    Ok(JdkEnv { vars: vec![("JAVA_HOME".into(), jdk.home)], bin, code_page: console_code_page(jdk.major), major: jdk.major })
}

/// 명령 해석기(`cmd.exe`)로 띄울 것의 꼴. `argv`는 `/d /c …`부터, `vars`는 JDK의 환경, `bin`은 PATH 맨 앞에 둘 폴더.
/// 조각마다 따로 넘겨야 가상 터미널 라이브러리가 따옴표로 감싸지 않는다(공백이 든 조각만 감싼다:
/// `/c` 뒤가 따옴표로 시작하지 않으므로 명령 해석기가 따옴표를 떼지 않는다).
pub(crate) fn cmd_options(argv: Vec<String>, cwd: &Path, vars: Vec<(String, String)>, bin: PathBuf, cols: u16, rows: u16) -> Result<cypher_pty::SpawnOptions, String> {
    let system = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let shell = system.join("System32").join("cmd.exe");
    if !shell.is_file() {
        return Err(format!("명령 해석기를 찾지 못했습니다: {}", shell.display()));
    }
    let mut env: Vec<(String, String)> = vec![("TERM_PROGRAM".into(), "cypher".into()), ("COLORTERM".into(), "truecolor".into())];
    env.extend(vars);
    Ok(cypher_pty::SpawnOptions {
        program: text_of(&shell),
        args: argv,
        cwd: cwd.to_path_buf(),
        env,
        env_remove: rust::RUN_ENV_REMOVE.iter().map(|name| name.to_string()).collect(),
        path_first: Some(bin),
        shell_fallback: false,
        cols: cols.clamp(20, 1000),
        rows: rows.clamp(5, 1000),
    })
}

/// Maven을 가상 터미널로 띄운다. `args`는 Maven에 넘길 인자들(`["test", "-Dtest=CalculatorTest#add"]`), `jdk`는 JAVA_HOME으로 줄 프로젝트 JDK 폴더
/// (화면이 `java_tools`의 `project`로 준다. 없거나 쓸 수 없으면 `no-jdk`로 시작하는 오류).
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
        let home = jdk.as_deref().map(str::trim).filter(|s| !s.is_empty()).ok_or("no-jdk: JDK를 찾지 못했습니다.")?;
        let java = jdk_env(home)?;
        // `cmd /d /c chcp <코드 페이지>>nul & call "<Maven>" 인자…`
        let mut argv: Vec<String> = ["/d", "/c", "chcp", &format!("{}>nul", java.code_page), "&", "call"].iter().map(|s| s.to_string()).collect();
        argv.push(maven.path.clone());
        argv.extend(args);
        let options = cmd_options(argv, &dir, java.vars, java.bin, cols, rows)?;
        let (id, pid) = rust::spawn_run(&app, options, generation, "Maven", on_output)?;
        Ok(rust::RunStarted::new(id, pid, maven.path, text_of(&dir)))
    })
    .await
}

// ───────────────────────── 새 프로젝트 ─────────────────────────

#[derive(Serialize)]
pub struct NewJavaProject {
    pub path: String,
    /// 만들었지만 알릴 것(git 저장소를 만들지 못했다 등).
    pub note: Option<String>,
}

/// 만들 폴더: `parent`는 있는 전체 경로, 그 안의 `name` 폴더는 아직 없어야 한다.
pub(crate) fn new_target(parent: &str, name: &str) -> Result<PathBuf, String> {
    let parent = PathBuf::from(parent.trim());
    if !parent.is_absolute() || !parent.is_dir() {
        return Err(format!("프로젝트를 만들 폴더가 없습니다: {}", parent.display()));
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

/// 파일들(상대 경로 `/` 구분, 글)을 `target` 아래에 쓴다.
pub(crate) fn write_files(target: &Path, files: Vec<(String, String)>) -> Result<(), String> {
    for (relative, text) in files {
        let path = relative.split('/').fold(target.to_path_buf(), |path, part| path.join(part));
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(err)?;
        }
        fs::write(&path, text).map_err(|e| format!("{}을(를) 쓰지 못했습니다: {e}", path.display()))?;
    }
    Ok(())
}

/// `git init`(git이 없거나 실패하면 그 까닭).
pub(crate) fn git_init(dir: &Path) -> Option<String> {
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
            return Err(format!("자바 버전이 올바르지 않습니다: {java}"));
        }
        let target = new_target(&parent, &artifact)?;
        if let Err(e) = write_files(&target, core::maven_template(&group, &artifact, &package, java)) {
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
        return Err("start.spring.io의 응답에 Spring Boot·자바 버전 목록이 없습니다.".into());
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
        ureq::Error::Status(code, response) => format!("start.spring.io가 오류로 응답했습니다({code}) {}", server_message(response)),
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
            return Err(format!("start.spring.io에서 제공하지 않는 Spring Boot 버전입니다: {boot}"));
        }
        if !has(&meta.java, &java) {
            return Err(format!("start.spring.io에서 제공하지 않는 자바 버전입니다: {java}"));
        }
        if !has(&meta.packaging, &packaging) || !has(&meta.config, &config) {
            return Err("start.spring.io에서 제공하지 않는 패키징이나 설정 파일 형식입니다.".into());
        }
        for id in &dependencies {
            if !meta.dependencies.iter().any(|g| g.values.iter().any(|d| &d.id == id)) {
                return Err(format!("start.spring.io에서 제공하지 않는 의존성입니다: {id}"));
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
            ureq::Error::Status(code, response) => format!("start.spring.io에서 프로젝트를 만들지 못했습니다({code}). {}", server_message(response)),
            other => format!("start.spring.io에 접속하지 못했습니다: {other}"),
        })?;
        let mut data = Vec::new();
        response.into_reader().take(MAX_STARTER + 1).read_to_end(&mut data).map_err(|e| format!("프로젝트 zip을 다운로드하지 못했습니다: {e}"))?;
        if data.len() as u64 > MAX_STARTER {
            return Err("다운로드한 프로젝트 zip이 너무 큽니다.".into());
        }
        // 같은 곳의 임시 폴더에 풀고 확인한 뒤 이름을 바꾼다(중간에 실패해도 반쯤 만든 프로젝트가 남지 않게).
        let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let work = target.with_file_name(format!(".cypher-new-{}-{nanos}", std::process::id()));
        let unpacked = unzip(&data, &work, 256 << 20).and_then(|()| {
            if work.join("pom.xml").is_file() {
                Ok(())
            } else {
                Err("다운로드한 zip에 pom.xml이 없습니다.".into())
            }
        });
        if let Err(e) = unpacked {
            let _ = fs::remove_dir_all(&work);
            return Err(e);
        }
        if let Err(e) = fs::rename(&work, &target) {
            let _ = fs::remove_dir_all(&work);
            return Err(format!("프로젝트 폴더를 지정한 위치로 옮기지 못했습니다: {e}"));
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
    fn temurin_표가_올바르다() {
        let majors: Vec<u32> = TEMURIN.iter().map(|t| t.major).collect();
        assert_eq!(majors, vec![8, 11, 17, 21, 25, 27]);
        assert!(majors.contains(&MIN_JDK), "분석 서버용 자바도 이 표에서 받는다");
        for t in TEMURIN {
            assert!(t.url.starts_with(&format!("https://github.com/adoptium/temurin{}-binaries/releases/download/", t.major)) && t.url.ends_with(".zip"));
            assert!(t.url.contains(&t.folder.replace('+', "%2B")) && t.url.contains("-jdk_x64_windows_hotspot_"));
            assert_eq!(core::java_major(t.version), Some(t.major));
            assert!(t.sha256.len() == 64 && t.sha256.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));
            assert!((50 << 20..300 << 20).contains(&t.size));
            assert_eq!(core::safe_relative(t.folder).map(|p| p.len()), Some(1));
        }
    }

    #[test]
    fn 받은_파일의_크기와_해시를_확인한다() {
        let dir = scratch("receive");
        let to = dir.join("a.bin");
        let body = b"hello temurin";
        let sha: &'static str = Box::leak(hex(&Sha256::digest(body)).into_boxed_str());
        let spec = |size: u64, sha256: &'static str| Download { what: "시험", url: "", size, sha256: Some(sha256), sha512: None };
        let quiet = |_: String| {};
        assert!(receive(&spec(13, sha), &body[..], &to, &quiet, None).is_ok());
        assert!(receive(&spec(13, sha), &body[..7], &to, &quiet, None).unwrap_err().contains("크기")); // 중간에 끊김
        assert!(receive(&spec(13, sha), &b"hello temurin!"[..], &to, &quiet, None).unwrap_err().contains("크기")); // 더 김
        assert!(receive(&spec(13, sha), &b"hello temurim"[..], &to, &quiet, None).unwrap_err().contains("SHA-256")); // 내용이 다름
        let stop = AtomicBool::new(true);
        assert_eq!(receive(&spec(13, sha), &body[..], &to, &quiet, Some(&stop)).unwrap_err(), CANCELLED);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn 실행_환경이_바뀌면_분석_자료를_버린다() {
        let dir = scratch("refresh");
        let file = dir.join("data").join("x");
        let make = || {
            fs::create_dir_all(dir.join("data")).unwrap();
            fs::write(&file, b"x").unwrap();
        };
        make(); // 표시가 없는 옛 자료(0.34.0이 만든 것)
        refresh_data(&dir, "a");
        assert!(!file.exists());
        make();
        refresh_data(&dir, "a");
        assert!(file.exists());
        refresh_data(&dir, "b");
        assert!(!file.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn 바라는_자바_판을_부모와_모듈에서도_찾는다() {
        let root = scratch("wanted");
        let pom = |rel: &str, body: &str| {
            let dir = root.join(rel);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("pom.xml"), format!("<project>{body}</project>")).unwrap();
        };
        let want = |rel: &str| wanted_java(&root.join(rel), &read_pom_at(&root.join(rel)).unwrap());
        pom("p", "<artifactId>p</artifactId><properties><java.version>11</java.version></properties>");
        pom("p/m", "<artifactId>m</artifactId><parent><artifactId>p</artifactId></parent>");
        assert_eq!(want("p/m"), Some(11));
        pom("p/other", "<artifactId>o</artifactId><parent><artifactId>회사-부모</artifactId></parent>");
        assert_eq!(want("p/other"), None); // 저장소의 부모: 옆의 pom을 부모로 잘못 읽지 않는다
        pom("b", "<artifactId>b</artifactId><parent><artifactId>spring-boot-starter-parent</artifactId><version>2.7.18</version></parent>");
        assert_eq!(want("b"), Some(8));
        pom("t", "<artifactId>t</artifactId><modules><module>a</module><module>c</module></modules>");
        pom("t/a", "<artifactId>a</artifactId><properties><maven.compiler.target>1.8</maven.compiler.target></properties>");
        pom("t/c", "<artifactId>c</artifactId><properties><maven.compiler.release>17</maven.compiler.release></properties>");
        assert_eq!(want("t"), Some(17));
        let _ = fs::remove_dir_all(&root);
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
        assert!(check_jdk(&root.to_string_lossy(), "listed").is_err());
        fs::create_dir_all(root.join("bin")).unwrap();
        // java.exe라는 이름의 실행 파일을 만들지 않는다(가짜 실행 파일 금지): release만 있으면 여전히 거절해야 한다.
        fs::write(root.join("release"), "JAVA_VERSION=\"21.0.1\"\n").unwrap();
        assert!(check_jdk(&root.to_string_lossy(), "listed").is_err());
        assert!(check_jdk("relative\\jdk", "listed").is_err());
        let _ = fs::remove_dir_all(&root);
    }
}
