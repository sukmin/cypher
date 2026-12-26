//! Rust 프로젝트 항목: 도구 찾기·설치, `cargo new`, 프로젝트 정보, 분석 서버(rust-analyzer) 중계, 프로젝트 파일 읽기·쓰기.
//!
//! - 분석 서버는 이 PC에 설치된 rust-analyzer를 쓴다(앱에 넣어 배포하지 않는다). 화면이 띄우라고 할 때만 띄운다.
//!   표준 입출력의 LSP 프레임(`Content-Length` 머리)을 잘라 **메시지 글 그대로** 화면의 채널로 보내고(여기서는 파싱하지 않는다),
//!   화면이 보낸 글에 머리를 씌워 서버의 입력에 쓴다. 쓰기는 서버마다 둔 쓰기 스레드가 하므로 화면 스레드를 막지 않는다.
//! - 고아 프로세스 금지: 서버는 Windows 작업 개체(Job Object, "닫히면 모두 끝냄")에 넣는다. 서버가 띄우는 cargo check·매크로 서버도
//!   그 묶음에 든다. 앱이 끝나면(정상 종료든 충돌이든 PID 강제 종료든) 묶음의 손잡이가 닫히면서 Windows가 묶음째 끝낸다.
//!   화면이 다시 읽히면 화면이 `rust_lsp_reset`을 불러 주인 없는 서버를 치운다.
//! - 파일 쓰기·만들기·이름 바꾸기·삭제는 프로젝트 뿌리 안에서만 한다(정규화한 뒤 검사해 `..`·심볼릭 링크로 밖에 나가지 못한다, `.git` 안은 금지).
//!   읽기는 뿌리 안과 라이브러리 소스(Cargo의 registry·git, rustup의 toolchains)만 받고, 라이브러리 소스는 읽기 전용으로 알린다.
//! - 순수 로직(프레임, 이름·경로 검사, Cargo.toml 읽기)은 `cypher_core::rust_ide`에 있다.

use cypher_core::rust_ide::{self as core};
use cypher_core::textfile;
use cypher_pty::{PtySession, SpawnOptions};
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};
use tauri::ipc::{Channel, InvokeResponseBody};

pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// 서버가 보내는 메시지 하나의 가장 큰 크기. 넘으면 흐름이 깨진 것으로 보고 서버를 내린다.
const MAX_MESSAGE: usize = 64 << 20;
/// 서버의 오류 출력은 끝의 이만큼만 쥐고 있다가, 서버가 끝나면 화면에 알린다.
const STDERR_TAIL: usize = 8 << 10;
/// 화면이 끝내라고 한 뒤(shutdown·exit를 보낸 뒤) 이만큼 기다려도 살아 있으면 묶음째 끝낸다.
const STOP_WAIT: Duration = Duration::from_secs(3);
/// 한꺼번에 띄워 둘 수 있는 서버 수(항목마다 하나. 너무 많이 띄워 PC가 멈추지 않게).
pub(crate) const MAX_SERVERS: usize = 8;
/// 편집기로 여는 파일의 가장 큰 크기.
const MAX_FILE: u64 = 16 << 20;
/// 화면이 마지막으로 본 뒤에 디스크의 파일이 바뀌어 쓰지 않았을 때의 오류 글 머리(메모와 같다).
const CHANGED_ON_DISK: &str = "changed-on-disk";
/// 화면이 본 파일이 그사이 디스크에서 지워져 쓰지 않았을 때의 오류 글 머리(밖에서 지운 파일을 자동 저장이 말없이 되살리지 않게).
const DELETED_ON_DISK: &str = "deleted-on-disk";
/// 휴지통이 없는 드라이브(네트워크·이동식 드라이브)라 지우지 않았을 때의 오류 글 머리. 화면은 이것을 보고 아주 지울지 묻는다.
/// 휴지통이 있는 드라이브에서 휴지통으로 보내지 못한 것(잠긴 파일 등)은 이 머리를 쓰지 않는다(아주 지우기를 권하지 않는다).
const NO_TRASH: &str = "trash-unavailable";

pub(crate) fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work).await.map_err(err)?
}

// ───────────────────────── 도구 ─────────────────────────

fn home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").map(PathBuf::from)
}

/// Cargo가 쓰는 폴더(`CARGO_HOME`, 없으면 `%USERPROFILE%\.cargo`).
fn cargo_home() -> Option<PathBuf> {
    std::env::var_os("CARGO_HOME").map(PathBuf::from).or_else(|| home().map(|h| h.join(".cargo")))
}

/// rustup이 쓰는 폴더(`RUSTUP_HOME`, 없으면 `%USERPROFILE%\.rustup`).
fn rustup_home() -> Option<PathBuf> {
    std::env::var_os("RUSTUP_HOME").map(PathBuf::from).or_else(|| home().map(|h| h.join(".rustup")))
}

/// 도구를 부를 경로: Cargo 폴더의 bin에 있으면 그것, 없으면 이름만(PATH에서 찾는다).
/// Cypher를 켠 뒤에 rustup을 설치했으면 Cypher의 PATH에는 아직 없으므로 bin 폴더를 먼저 본다.
fn tool(name: &str) -> PathBuf {
    cargo_home()
        .map(|h| h.join("bin").join(format!("{name}.exe")))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from(name))
}

/// 자식 프로세스에 줄 PATH: Cargo의 bin 폴더가 없으면 앞에 더한다(rust-analyzer가 cargo를 찾을 수 있게).
fn child_path() -> Option<OsString> {
    let bin = cargo_home()?.join("bin");
    if !bin.is_dir() {
        return None;
    }
    let now = std::env::var_os("PATH").unwrap_or_default();
    let has = std::env::split_paths(&now).any(|p| p.to_string_lossy().eq_ignore_ascii_case(&bin.to_string_lossy()));
    if has {
        return None;
    }
    std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&now))).ok()
}

/// 명령을 창 없이 돌려 출력을 받는다. `wait`가 지나도 끝나지 않으면 끝내고 오류를 돌려준다.
struct Ran {
    ok: bool,
    out: String,
    err: String,
}

fn run(mut command: Command, wait: Duration) -> Result<Ran, String> {
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).creation_flags(CREATE_NO_WINDOW);
    if let Some(path) = child_path() {
        command.env("PATH", path);
    }
    let mut child = command.spawn().map_err(err)?;
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(pipe) = pipe {
                let _ = pipe.take(1 << 20).read_to_end(&mut bytes);
            }
            String::from_utf8_lossy(&bytes).into_owned()
        })
    };
    let out = drain(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let error = drain(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let deadline = Instant::now() + wait;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(30)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                // 손자 프로세스가 출력을 쥐고 있을 수 있어 읽는 스레드는 기다리지 않는다.
                return Err("제한 시간 안에 끝나지 않았습니다.".into());
            }
        }
    };
    Ok(Ran { ok: status.success(), out: out.join().unwrap_or_default(), err: error.join().unwrap_or_default() })
}

/// 도구의 판 번호 줄(`cargo 1.90.0 (…)`). 돌지 않으면 None.
fn version(program: &Path, dir: &Path) -> Option<String> {
    let mut command = Command::new(program);
    command.arg("--version").current_dir(dir).env("RUSTUP_AUTO_INSTALL", "0");
    let ran = run(command, Duration::from_secs(20)).ok()?;
    ran.ok.then(|| ran.out.lines().next().unwrap_or("").trim().to_string()).filter(|line| !line.is_empty())
}

/// 그 폴더에서 쓸 rust-analyzer와 그 판 번호.
///
/// `~/.cargo/bin/rust-analyzer.exe`는 rustup의 껍데기라, 구성 요소를 설치하지 않았으면 파일이 있어도 돌지 않는다.
/// 그래서 `rustup which rust-analyzer`(그 폴더의 툴체인 설정을 따른다)로 실제 파일을 찾고, `--version`이 실제로 도는지 본다.
fn find_analyzer(dir: &Path) -> Result<(PathBuf, String), String> {
    let mut which = Command::new(tool("rustup"));
    which.args(["which", "rust-analyzer"]).current_dir(dir).env("RUSTUP_AUTO_INSTALL", "0");
    if let Ok(ran) = run(which, Duration::from_secs(20)) {
        let found = PathBuf::from(ran.out.trim());
        if ran.ok && found.is_file() {
            if let Some(line) = version(&found, dir) {
                return Ok((found, line));
            }
        }
    }
    let fallback = tool("rust-analyzer");
    if let Some(line) = version(&fallback, dir) {
        return Ok((fallback, line));
    }
    Err("rust-analyzer가 설치되어 있지 않습니다. 빈 화면의 [설치]를 누르거나 `rustup component add rust-analyzer rust-src`를 실행하세요.".into())
}

#[derive(Serialize)]
pub struct Tools {
    /// 판 번호 줄. 없거나 돌지 않으면 None.
    rustup: Option<String>,
    cargo: Option<String>,
    rustc: Option<String>,
    analyzer: Option<String>,
    analyzer_path: Option<String>,
    /// 표준 라이브러리 소스(rust-src)가 있는지. 없으면 표준 라이브러리의 정의로 갈 수 없다.
    rust_src: bool,
    /// `cargo clippy`를 쓸 수 있는지(clippy 구성 요소). [출력] 창의 실행 구성에 clippy를 보일지 정한다.
    clippy: bool,
}

/// 도구가 있는지와 판 번호. `root`를 주면 그 폴더의 툴체인 설정(rust-toolchain.toml)을 따른다.
#[tauri::command]
pub async fn rust_tools(root: Option<String>) -> Result<Tools, String> {
    blocking(move || {
        let dir = root.map(PathBuf::from).filter(|p| p.is_dir()).or_else(home).unwrap_or_else(|| PathBuf::from("."));
        let rustup = version(&tool("rustup"), &dir);
        let cargo = version(&tool("cargo"), &dir);
        let rustc = version(&tool("rustc"), &dir);
        let (analyzer, analyzer_path) = match find_analyzer(&dir) {
            Ok((path, line)) => (Some(line), Some(path.to_string_lossy().into_owned())),
            Err(_) => (None, None),
        };
        let rust_src = rustc.is_some() && {
            let mut sysroot = Command::new(tool("rustc"));
            sysroot.args(["--print", "sysroot"]).current_dir(&dir).env("RUSTUP_AUTO_INSTALL", "0");
            run(sysroot, Duration::from_secs(20))
                .ok()
                .filter(|ran| ran.ok)
                .is_some_and(|ran| Path::new(ran.out.trim()).join("lib").join("rustlib").join("src").join("rust").join("library").is_dir())
        };
        let clippy = cargo.is_some() && {
            let mut ask = Command::new(tool("cargo"));
            ask.args(["clippy", "--version"]).current_dir(&dir).env("RUSTUP_AUTO_INSTALL", "0");
            run(ask, Duration::from_secs(20)).is_ok_and(|ran| ran.ok)
        };
        Ok(Tools { rustup, cargo, rustc, analyzer, analyzer_path, rust_src, clippy })
    })
    .await
}

/// rust-analyzer와 표준 라이브러리 소스를 설치한다(`rustup component add rust-analyzer rust-src`). 사용자가 [설치]를 눌렀을 때만 부른다.
/// 출력은 한 줄씩 `on_output`으로 보낸다. rustup 자체가 없으면 설치하지 않고 안내를 돌려준다.
#[tauri::command]
pub async fn rust_tools_install(root: Option<String>, on_output: Channel<String>) -> Result<bool, String> {
    blocking(move || {
        let dir = root.map(PathBuf::from).filter(|p| p.is_dir()).or_else(home).unwrap_or_else(|| PathBuf::from("."));
        let rustup = tool("rustup");
        if version(&rustup, &dir).is_none() {
            return Err("rustup이 없습니다. https://rustup.rs 에서 Rust를 설치한 뒤 Cypher를 다시 시작하세요.".into());
        }
        let mut command = Command::new(rustup);
        command
            .args(["component", "add", "rust-analyzer", "rust-src"])
            .current_dir(&dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW);
        if let Some(path) = child_path() {
            command.env("PATH", path);
        }
        let mut child = command.spawn().map_err(|e| format!("rustup을 시작하지 못했습니다: {e}"))?;
        let pump = |pipe: Option<Box<dyn Read + Send>>, channel: Channel<String>| {
            std::thread::spawn(move || {
                let Some(pipe) = pipe else { return };
                for line in BufReader::new(pipe).lines().map_while(Result::ok).take(5000) {
                    let line = line.trim_end().to_string();
                    if !line.is_empty() {
                        let _ = channel.send(line);
                    }
                }
            })
        };
        let out = pump(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>), on_output.clone());
        let error = pump(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>), on_output);
        // 내려받기에 시간이 걸린다. 그래도 끝없이 기다리지는 않는다.
        let deadline = Instant::now() + Duration::from_secs(20 * 60);
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(100)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("설치가 20분 안에 끝나지 않아 중지했습니다.".into());
                }
            }
        };
        let _ = out.join();
        let _ = error.join();
        Ok(status.success())
    })
    .await
}

// ───────────────────────── 새 프로젝트·프로젝트 정보 ─────────────────────────

/// `cargo new`로 새 프로젝트를 만든다. `kind`는 `bin`(실행 파일)이나 `lib`(라이브러리), `vcs`면 git 저장소로 시작한다.
/// 만든 폴더의 경로를 돌려준다. 이름이 Cargo 규칙에 맞지 않거나 폴더가 이미 있으면 만들지 않는다.
#[tauri::command]
pub async fn rust_new_project(parent: String, name: String, kind: String, vcs: bool) -> Result<String, String> {
    blocking(move || {
        let name = name.trim().to_string();
        if let Some(problem) = core::crate_name_problem(&name) {
            return Err(problem.into());
        }
        let parent = PathBuf::from(&parent);
        if !parent.is_absolute() || !parent.is_dir() {
            return Err(format!("프로젝트를 만들 폴더가 없습니다: {}", parent.display()));
        }
        let target = parent.join(&name);
        if target.exists() {
            return Err(format!("같은 이름의 폴더가 이미 있습니다: {}", target.display()));
        }
        let mut command = Command::new(tool("cargo"));
        command
            .arg("new")
            .arg(if kind == "lib" { "--lib" } else { "--bin" })
            .args(["--vcs", if vcs { "git" } else { "none" }])
            .arg(&name)
            .current_dir(&parent)
            .env("CARGO_TERM_COLOR", "never");
        let ran = run(command, Duration::from_secs(120)).map_err(|e| format!("cargo new: {e}"))?;
        if !ran.ok || !target.join("Cargo.toml").is_file() {
            let detail = ran.err.trim();
            return Err(if detail.is_empty() { "cargo new가 실패했습니다.".into() } else { format!("cargo new가 실패했습니다: {detail}") });
        }
        Ok(target.to_string_lossy().into_owned())
    })
    .await
}

#[derive(Serialize)]
pub struct ProjectInfo {
    /// 그 폴더에 Cargo.toml이 있는지.
    manifest: bool,
    /// 패키지 이름(가상 워크스페이스면 None).
    package: Option<String>,
    /// 그 폴더의 Cargo.toml에 `[workspace]`가 있다.
    workspace: bool,
    /// 위쪽 폴더에 `[workspace]`가 있으면 그 폴더(이 패키지가 그 워크스페이스에 들어 있을 수 있다).
    workspace_root: Option<String>,
    /// 그 폴더에 Cargo.toml이 없을 때, 위쪽에서 가장 가까운 Cargo.toml의 폴더.
    parent_package: Option<String>,
    /// Cargo.toml을 읽지 못한 까닭.
    error: Option<String>,
    /// 이 프로젝트에 함께 적용되는 Cargo 설정이 있는 위쪽 폴더들(가까운 것부터): Cargo.toml(작업 공간), `.cargo\config(.toml)`
    /// (rustc-wrapper 등), `rust-toolchain(.toml)`. 화면은 새 프로젝트를 묻지 않고 신뢰해도 되는지 이것으로 정한다
    /// (이 폴더들을 모두 이미 신뢰했을 때만). Cargo 폴더(CARGO_HOME)의 설정은 사용자 것이라 세지 않는다.
    upper: Vec<String>,
}

/// 위쪽 폴더에서 이 이름들 가운데 하나가 있으면 그 폴더의 설정이 아래 프로젝트에도 적용된다(cargo·rustup이 위로 올라가며 찾는다).
const UPPER_FILES: &[&str] = &["Cargo.toml", "rust-toolchain", "rust-toolchain.toml", ".cargo\\config", ".cargo\\config.toml"];

/// `root`의 위쪽 폴더 가운데 Cargo 설정(UPPER_FILES)이 있는 것들(가까운 것부터, 드라이브 맨 위까지).
/// `cargo_home`(사용자의 Cargo 폴더)의 `config(.toml)`은 세지 않는다: 그 폴더가 `%USERPROFILE%\.cargo`면 `%USERPROFILE%`의 `.cargo\config`는 빼고 본다.
fn upper_settings(root: &Path, cargo_home: Option<&Path>) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut up = root.parent();
    for _ in 0..64 {
        let Some(dir) = up else { break };
        let own_home = cargo_home.is_some_and(|home| {
            let a = dir.join(".cargo");
            a.as_os_str().to_string_lossy().eq_ignore_ascii_case(&home.as_os_str().to_string_lossy())
        });
        let has = UPPER_FILES.iter().any(|name| {
            let user_config = name.starts_with(".cargo\\");
            !(user_config && own_home) && dir.join(name).is_file()
        });
        if has {
            found.push(dir.to_path_buf());
        }
        up = dir.parent();
    }
    found
}

/// 프로젝트 폴더를 알아본다: Cargo.toml이 있는지, 패키지 이름, 워크스페이스 뿌리(위쪽 폴더에 `[workspace]`가 있으면 그것).
#[tauri::command]
pub async fn rust_project_info(root: String) -> Result<ProjectInfo, String> {
    blocking(move || {
        let root = PathBuf::from(&root);
        if !root.is_absolute() || !root.is_dir() {
            return Err(format!("폴더가 없습니다: {}", root.display()));
        }
        let upper = upper_settings(&root, cargo_home().as_deref()).iter().map(|dir| dir.to_string_lossy().into_owned()).collect();
        let mut info = ProjectInfo { manifest: false, package: None, workspace: false, workspace_root: None, parent_package: None, error: None, upper };
        let manifest = root.join("Cargo.toml");
        if manifest.is_file() {
            info.manifest = true;
            match fs::read_to_string(&manifest).map_err(err).and_then(|text| core::read_manifest(&text)) {
                Ok(read) => {
                    info.package = read.package;
                    info.workspace = read.workspace;
                }
                Err(e) => info.error = Some(e),
            }
        }
        // 위쪽 폴더를 드라이브 맨 위까지 본다(너무 깊으면 멈춘다).
        let mut up = root.parent();
        for _ in 0..40 {
            let Some(dir) = up else { break };
            let candidate = dir.join("Cargo.toml");
            if candidate.is_file() {
                if !info.manifest && info.parent_package.is_none() {
                    info.parent_package = Some(dir.to_string_lossy().into_owned());
                }
                let workspace = fs::read_to_string(&candidate).ok().and_then(|text| core::read_manifest(&text).ok()).is_some_and(|m| m.workspace);
                if workspace && !info.workspace {
                    info.workspace_root = Some(dir.to_string_lossy().into_owned());
                    break;
                }
            }
            up = dir.parent();
        }
        Ok(info)
    })
    .await
}

// ───────────────────────── 작업 개체(Job Object) ─────────────────────────

/// Windows의 작업 개체: 서버와 서버가 띄우는 모든 프로세스(cargo check, 매크로 서버)를 한 묶음으로 다룬다.
/// "닫히면 모두 끝냄"(KILL_ON_JOB_CLOSE)을 걸어 두므로, 앱이 어떻게 끝나든(충돌·강제 종료 포함) 손잡이가 닫히면서 묶음이 모두 끝난다.
pub(crate) mod job {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;

    #[repr(C)]
    #[derive(Default)]
    struct BasicLimit {
        per_process_user_time: i64,
        per_job_user_time: i64,
        limit_flags: u32,
        minimum_working_set: usize,
        maximum_working_set: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct ExtendedLimit {
        basic: BasicLimit,
        io: [u64; 6],
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory: usize,
        peak_job_memory: usize,
    }

    const EXTENDED_LIMIT_INFORMATION: i32 = 9;
    const KILL_ON_JOB_CLOSE: u32 = 0x2000;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(job: *mut c_void, class: i32, info: *const c_void, length: u32) -> i32;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        fn TerminateJobObject(job: *mut c_void, exit_code: u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
    }

    const INFINITE: u32 = u32::MAX;

    /// 프로세스의 손잡이(수로 쥔 것). `wait_exit`에 넘긴다.
    pub fn process_handle(child: &std::process::Child) -> usize {
        child.as_raw_handle() as usize
    }

    /// 프로세스가 끝날 때까지 기다린다(타이머 없이 Windows가 깨운다). `handle`은 `process_handle`로 얻은 것이고,
    /// 기다리는 동안 그 손잡이의 주인(`Child`)이 버려지지 않게 부르는 쪽이 쥐고 있어야 한다.
    pub fn wait_exit(handle: usize) {
        // SAFETY: 주인이 살아 있는 프로세스 손잡이를 빌려 쓴다(닫지 않는다).
        unsafe {
            WaitForSingleObject(handle as *mut c_void, INFINITE);
        }
    }

    const PROCESS_TERMINATE: u32 = 0x0001;
    const PROCESS_SET_QUOTA: u32 = 0x0100;

    /// 작업 개체의 손잡이. 스레드 사이에 건넬 수 있게 수로 쥔다.
    pub struct Job(usize);

    impl Job {
        /// "닫히면 모두 끝냄"을 켠 빈 묶음.
        fn new() -> Option<Job> {
            // SAFETY: 이름 없는 작업 개체를 만들고, 크기를 맞춘 설정 구조체를 넘긴다.
            // 만든 손잡이는 Job이 쥐고 있다가 버려질 때 한 번 닫는다.
            unsafe {
                let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if handle.is_null() {
                    return None;
                }
                let job = Job(handle as usize);
                let mut limit = ExtendedLimit::default();
                limit.basic.limit_flags = KILL_ON_JOB_CLOSE;
                let set = SetInformationJobObject(
                    handle,
                    EXTENDED_LIMIT_INFORMATION,
                    &limit as *const ExtendedLimit as *const c_void,
                    std::mem::size_of::<ExtendedLimit>() as u32,
                );
                (set != 0).then_some(job)
            }
        }

        /// 그 프로세스를 새 묶음에 넣는다. 넣지 못하면 None(그때는 프로세스 나무를 따라 끝낸다).
        pub fn holding(child: &std::process::Child) -> Option<Job> {
            let job = Job::new()?;
            // SAFETY: 살아 있는 자식 프로세스의 손잡이(child가 쥐고 있다)를 이 Job의 손잡이에 넣는다.
            unsafe { (AssignProcessToJobObject(job.0 as *mut c_void, child.as_raw_handle() as *mut c_void) != 0).then_some(job) }
        }

        /// PID로 연 프로세스를 새 묶음에 넣는다(가상 터미널로 띄운 cargo처럼 손잡이를 직접 쥐지 않은 것).
        /// 부르는 쪽이 그 프로세스의 손잡이를 쥐고 있어야 한다(그동안에는 PID가 다른 프로세스에 다시 쓰이지 않는다).
        pub fn holding_pid(pid: u32) -> Option<Job> {
            let job = Job::new()?;
            // SAFETY: OpenProcess가 준 손잡이를 묶음에 넣은 뒤 한 번 닫는다. 실패하면 null이라 아무것도 하지 않는다.
            unsafe {
                let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
                if process.is_null() {
                    return None;
                }
                let put = AssignProcessToJobObject(job.0 as *mut c_void, process) != 0;
                CloseHandle(process);
                put.then_some(job)
            }
        }

        /// 묶음에 든 프로세스를 모두 끝낸다.
        pub fn kill(&self) {
            // SAFETY: 이 Job이 쥐고 있는 살아 있는 손잡이다.
            unsafe {
                TerminateJobObject(self.0 as *mut c_void, 1);
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: 이 Job이 만든 손잡이를 한 번만 닫는다(닫히면 묶음에 남은 프로세스도 끝난다).
            unsafe {
                CloseHandle(self.0 as *mut c_void);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn 설정_구조체의_크기가_windows와_같다() {
            // JOBOBJECT_BASIC_LIMIT_INFORMATION 64바이트, JOBOBJECT_EXTENDED_LIMIT_INFORMATION 144바이트(64비트).
            assert_eq!(std::mem::size_of::<BasicLimit>(), 64);
            assert_eq!(std::mem::size_of::<ExtendedLimit>(), 144);
        }
    }
}

/// 작업 개체에 넣지 못했을 때: 프로세스 나무를 따라 끝낸다(Windows 폴더의 taskkill을 직접 부른다).
pub(crate) fn kill_tree(pid: u32) {
    let taskkill = std::env::var_os("SystemRoot").map(|root| PathBuf::from(root).join("System32").join("taskkill.exe"));
    if let Some(taskkill) = taskkill.filter(|path| path.is_file()) {
        let _ = Command::new(taskkill)
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
}

// ───────────────────────── 분석 서버 중계 ─────────────────────────

struct Server {
    pid: u32,
    child: Mutex<Child>,
    job: Option<job::Job>,
    /// 쓰기 스레드로 보낼 메시지. 끝낼 때 비워(None) 쓰기 스레드가 남은 것을 다 쓰고 입력을 닫게 한다.
    input: Mutex<Option<mpsc::Sender<Vec<u8>>>>,
    /// 오류 출력의 끝부분.
    stderr: Arc<Mutex<VecDeque<u8>>>,
    /// 서버의 출력이 끝났다(읽기 스레드가 EOF를 받았거나 흐름이 깨져 읽기를 멈췄다).
    finished: AtomicBool,
}

impl Server {
    /// 묶음째 끝낸다(묶음에 넣지 못했으면 프로세스 나무를 따라).
    fn kill(&self) {
        match &self.job {
            Some(job) => job.kill(),
            None => kill_tree(self.pid),
        }
        let _ = lock(&self.child).kill();
    }

    /// 프로세스가 끝났으면 그 종료 코드(끝나지 않았으면 None, 알 수 없으면 Some(None)).
    fn exited(&self) -> Option<Option<i32>> {
        match lock(&self.child).try_wait() {
            Ok(Some(status)) => Some(status.code()),
            Ok(None) => None,
            Err(_) => Some(None),
        }
    }
}

static SERVERS: LazyLock<Mutex<HashMap<u32, Arc<Server>>>> = LazyLock::new(Default::default);
static NEXT: AtomicU32 = AtomicU32::new(1);
/// 화면이 새로 뜰 때(`rust_lsp_reset`)마다 오르는 세대 번호. 띄우는 도중에 화면이 새로 떴으면(옛 화면의 요청) 방금 띄운 서버를 넣지 않고 끝낸다.
pub(crate) static LSP_GENERATION: AtomicU64 = AtomicU64::new(0);
/// 띄우는 중인 서버 수(목록에 아직 넣지 않은 것). 목록의 수와 함께 MAX_SERVERS를 넘지 않게 자리를 미리 잡는다.
static STARTING: AtomicUsize = AtomicUsize::new(0);

/// 띄우는 동안 잡아 둔 자리. 버려지면(성공해 목록에 넣었거나 실패했거나) 자리를 내놓는다.
pub(crate) struct Seat;

impl Seat {
    /// 자리를 잡는다. 목록의 서버와 띄우는 중인 것을 합쳐 MAX_SERVERS면 잡지 못한다(동시에 여럿을 띄워도 넘지 않는다).
    pub(crate) fn take() -> Option<Seat> {
        let servers = lock(&SERVERS);
        if servers.len() + STARTING.load(Ordering::SeqCst) >= MAX_SERVERS {
            return None;
        }
        STARTING.fetch_add(1, Ordering::SeqCst);
        Some(Seat)
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        STARTING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// 화면의 채널로 보내는 앱 쪽 알림(LSP 메시지와 같은 채널로 간다. `$cypher` 열쇠로 가린다).
pub(crate) fn control(value: serde_json::Value) -> InvokeResponseBody {
    InvokeResponseBody::Raw(serde_json::to_vec(&value).unwrap_or_default())
}

#[derive(Serialize)]
pub struct LspStarted {
    handle: u32,
    pid: u32,
    /// 띄운 rust-analyzer의 경로와 판 번호.
    path: String,
    version: String,
}

/// rust-analyzer를 `root`에서 창 없이 띄운다. 서버가 보내는 메시지는 글 그대로(UTF-8 바이트) `on_message`로 보내고,
/// 서버가 끝나면 `{"$cypher":"exit","code":…,"stderr":"…","broken":…,"stopped":…}`를 보낸다(`stopped`: 화면이 끝내게 한 것). 돌려주는 번호로 `rust_lsp_send`·`rust_lsp_stop`을 부른다.
#[tauri::command]
pub async fn rust_lsp_start(root: String, on_message: Channel<InvokeResponseBody>) -> Result<LspStarted, String> {
    // 이 요청을 받았을 때의 세대. 띄우는 사이 화면이 새로 떴으면(rust_lsp_reset) 이 요청은 주인이 없다.
    let generation = LSP_GENERATION.load(Ordering::SeqCst);
    blocking(move || {
        let root = PathBuf::from(&root);
        if !root.is_absolute() || !root.is_dir() {
            return Err(format!("폴더가 없습니다: {}", root.display()));
        }
        let seat = Seat::take()
            .ok_or_else(|| format!("분석 서버가 이미 {MAX_SERVERS}개 실행 중입니다. 쓰지 않는 Rust 프로젝트 항목을 닫은 뒤 다시 시도하세요."))?;
        let (program, version) = find_analyzer(&root)?;
        let mut command = Command::new(&program);
        command
            .current_dir(&root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW);
        if let Some(path) = child_path() {
            command.env("PATH", path);
        }
        let child = command.spawn().map_err(|e| format!("rust-analyzer를 시작하지 못했습니다({}): {e}", program.display()))?;
        let (handle, pid) = relay(child, "rust-analyzer", generation, seat, on_message, None)?;
        Ok(LspStarted { handle, pid, path: program.to_string_lossy().into_owned(), version })
    })
    .await
}

/// 띄운 분석 서버(`child`, 표준 입출력을 파이프로 띄운 것)를 작업 개체에 넣고 목록에 올린 뒤, 중계 스레드(쓰기·읽기·오류 출력·끝남 지켜보기)를 띄운다.
/// `name`은 기록과 오류 글에 쓰는 서버 이름, `generation`은 요청을 받았을 때의 세대, `seat`은 미리 잡아 둔 자리다.
/// 서버가 끝나면 `on_end`를 부른 뒤 `{"$cypher":"exit",…}`를 보낸다. 돌려주는 것: (번호, PID).
/// Rust(rust-analyzer)와 Java(jdtls)가 함께 쓴다.
pub(crate) fn relay(
    mut child: Child,
    name: &'static str,
    generation: u64,
    seat: Seat,
    on_message: Channel<InvokeResponseBody>,
    on_end: Option<Box<dyn FnOnce() + Send>>,
) -> Result<(u32, u32), String> {
    let job = job::Job::holding(&child);
    if job.is_none() {
        crate::log(&format!("{name}를 작업 개체에 넣지 못했습니다(끝낼 때 프로세스 나무를 따라 끝낸다)"));
    }
    let (Some(mut stdin), Some(stdout), Some(stderr)) = (child.stdin.take(), child.stdout.take(), child.stderr.take()) else {
        let _ = child.kill();
        if let Some(on_end) = on_end {
            on_end();
        }
        return Err(format!("{name}와 연결하지 못했습니다."));
    };
    let pid = child.id();
    let process = job::process_handle(&child);
    let (sender, receiver) = mpsc::channel::<Vec<u8>>();
    let server = Arc::new(Server {
        pid,
        child: Mutex::new(child),
        job,
        input: Mutex::new(Some(sender)),
        stderr: Arc::new(Mutex::new(VecDeque::with_capacity(STDERR_TAIL))),
        finished: AtomicBool::new(false),
    });
    let handle = NEXT.fetch_add(1, Ordering::Relaxed);
    {
        let mut servers = lock(&SERVERS);
        // 띄우는 사이 화면이 새로 떴다(옛 화면이 부탁한 것): 넣지 않고 바로 끝낸다. 세대는 목록을 잠근 채 견주어,
        // rust_lsp_reset이 목록을 비운 뒤에 옛 서버가 끼어드는 일이 없다.
        if LSP_GENERATION.load(Ordering::SeqCst) != generation {
            drop(servers);
            server.kill();
            if let Some(on_end) = on_end {
                on_end();
            }
            return Err("화면이 새로 고쳐져 분석 서버를 시작하지 않았습니다.".into());
        }
        servers.insert(handle, server.clone());
    }
    drop(seat);

    // 서버가 끝나는 것을 따로 지켜본다. 서버가 띄운 손자(cargo check 등)가 출력 통로의 사본을 쥐고 있으면 서버가 끝나도 읽기가
    // 끝나지 않는다(EOF가 오지 않는다). 서버가 끝나고 잠시 뒤에도 읽기가 끝나지 않았으면 묶음째 끝내 통로를 닫는다.
    // 서버가 끝나면 이 스레드도 끝난다(끝낼 때는 늘 묶음째 끝내므로 영영 기다리지 않는다).
    let watched = server.clone();
    std::thread::spawn(move || {
        job::wait_exit(process);
        let deadline = Instant::now() + Duration::from_millis(1500);
        while !watched.finished.load(Ordering::SeqCst) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
        if !watched.finished.load(Ordering::SeqCst) {
            // 손잡이(watched.child)를 쥐고 있으므로 PID가 다른 프로세스에 다시 쓰이지 않았다.
            match &watched.job {
                Some(job) => job.kill(),
                None => kill_tree(watched.pid),
            }
        }
    });

    // 쓰기: 화면이 보낸 차례대로 머리를 씌워 쓴다. 보내는 쪽이 모두 사라지면(끝낼 때) 남은 것을 다 쓰고 입력을 닫는다.
    std::thread::spawn(move || {
        for body in receiver {
            if stdin.write_all(&core::encode_frame(&body)).and_then(|()| stdin.flush()).is_err() {
                break;
            }
        }
    });

    // 오류 출력: 끝의 몇 KB만 쥔다.
    let tail = server.stderr.clone();
    std::thread::spawn(move || {
        let mut stderr = stderr;
        let mut chunk = [0u8; 4096];
        while let Ok(n) = stderr.read(&mut chunk) {
            if n == 0 {
                break;
            }
            let mut tail = lock(&tail);
            tail.extend(&chunk[..n]);
            while tail.len() > STDERR_TAIL {
                tail.pop_front();
            }
        }
    });

    // 읽기: 프레임을 잘라 글 그대로 보낸다. 흐름이 끝나면(서버가 끝남) 끝났음을 알리고 남은 프로세스를 치운다.
    let reader = server.clone();
    std::thread::spawn(move || {
        let mut stdout = BufReader::with_capacity(1 << 16, stdout);
        let broken = loop {
            match core::read_frame(&mut stdout, MAX_MESSAGE) {
                Ok(Some(body)) => {
                    let _ = on_message.send(InvokeResponseBody::Raw(body));
                }
                Ok(None) => break None,
                Err(e) => break Some(e.to_string()),
            }
        };
        reader.finished.store(true, Ordering::SeqCst);
        if broken.is_some() {
            reader.kill(); // 흐름이 깨지면 다음 프레임이 어디서 시작하는지 알 수 없다.
        }
        // 프로세스가 끝나기를 잠깐 기다린다(출력을 닫고도 한동안 도는 경우가 있다). 그래도 돌면 묶음째 끝낸다.
        let deadline = Instant::now() + Duration::from_secs(5);
        let code = loop {
            if let Some(code) = reader.exited() {
                break code;
            }
            if Instant::now() >= deadline {
                reader.kill();
                break None;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        // 서버가 띄워 둔 것(cargo check, 매크로 서버)이 남지 않게 묶음째 끝낸다.
        if let Some(job) = &reader.job {
            job.kill();
        }
        std::thread::sleep(Duration::from_millis(100)); // 오류 출력을 마저 받는다
        let stderr = {
            let tail = lock(&reader.stderr);
            let bytes: Vec<u8> = tail.iter().copied().collect();
            String::from_utf8_lossy(&bytes).into_owned()
        };
        // 목록에 아직 있으면 스스로 끝난 것(죽음)이다. 없으면 화면이 끝내게 한 것(rust_lsp_stop·rust_lsp_reset)이라 기록하지 않는다.
        let unexpected = {
            let mut servers = lock(&SERVERS);
            let ours = servers.get(&handle).is_some_and(|s| Arc::ptr_eq(s, &reader));
            if ours {
                servers.remove(&handle);
            }
            ours
        };
        if unexpected && code != Some(0) {
            let last: String = stderr.lines().rev().take(5).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" | ");
            crate::log(&format!("{name}(pid {pid})가 끝났습니다: 코드 {code:?} {} {}", broken.as_deref().unwrap_or(""), last.chars().take(600).collect::<String>()));
        }
        if let Some(on_end) = on_end {
            on_end();
        }
        let _ = on_message.send(control(serde_json::json!({ "$cypher": "exit", "code": code, "stderr": stderr, "broken": broken, "stopped": !unexpected })));
    });

    Ok((handle, pid))
}

/// 화면이 만든 LSP 메시지들(JSON 글)을 차례대로 서버에 보낸다. 쓰기 스레드의 차례에 넣기만 하므로 바로 돌아온다.
/// 화면은 앞의 호출이 끝난 뒤에 다음 호출을 하고(비동기 명령은 겹쳐 돌 수 있다), 그사이 쌓인 것은 한 번에 보낸다.
#[tauri::command]
pub async fn rust_lsp_send(handle: u32, messages: Vec<String>) -> Result<(), String> {
    let server = lock(&SERVERS).get(&handle).cloned().ok_or("분석 서버가 종료되었습니다.")?;
    let input = lock(&server.input);
    let sender = input.as_ref().ok_or("분석 서버를 종료하는 중입니다.")?;
    for message in messages {
        sender.send(message.into_bytes()).map_err(|_| "분석 서버가 종료되었습니다.".to_string())?;
    }
    Ok(())
}

/// 서버를 끝낸다. 화면은 먼저 `shutdown` 요청과 `exit` 알림을 보낸다. 이 명령은 입력을 닫고, 잠시 뒤에도 살아 있으면 묶음째 끝낸다.
fn stop(server: Arc<Server>) {
    lock(&server.input).take(); // 쓰기 스레드가 남은 메시지(exit)를 다 쓰고 입력을 닫는다.
    std::thread::spawn(move || {
        let deadline = Instant::now() + STOP_WAIT;
        while server.exited().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        server.kill(); // 끝났어도 묶음에 남은 것(cargo check 등)을 치운다.
    });
}

#[tauri::command]
pub async fn rust_lsp_stop(handle: u32) -> Result<(), String> {
    let server = lock(&SERVERS).remove(&handle);
    if let Some(server) = server {
        stop(server);
    }
    Ok(())
}

/// 화면이 새로 떴다: 화면이 모르는 서버(다시 읽기 전에 띄운 것)를 모두 끝낸다. 띄우는 중이던 것도 넣지 않고 끝내게 세대를 올린다.
/// 끝내기에 taskkill을 기다릴 수 있어(작업 개체에 넣지 못한 서버) 화면 스레드가 아닌 곳에서 한다.
#[tauri::command]
pub async fn rust_lsp_reset() -> Result<usize, String> {
    blocking(|| {
        let all: Vec<Arc<Server>> = {
            let mut servers = lock(&SERVERS);
            LSP_GENERATION.fetch_add(1, Ordering::SeqCst);
            servers.drain().map(|(_, server)| server).collect()
        };
        let count = all.len();
        for server in all {
            server.kill();
            stop(server);
        }
        Ok(count)
    })
    .await
}

// ───────────────────────── cargo 실행 ─────────────────────────
//
// [출력] 창의 cargo 실행은 명령 항목(`run_start`)과 같은 가상 터미널 세션으로 띄운다: 세션 목록(`AppState::sessions`)에 넣어
// 입력·크기 조절·흐름 멈춤은 세션의 명령(`session_write`·`session_resize`·`session_pause`)을 그대로 쓰고, 끝나면 `session-exit`로 알린다.
// 다른 점은 둘이다. ① 셸을 거치지 않고 cargo를 인자 목록으로 바로 띄운다(인자에 든 따옴표·`;`·`&`가 명령이 되지 않는다).
// ② cargo를 작업 개체에 넣어 [■ 멈춤]·항목 닫기·앱 종료 때 cargo가 띄운 것(rustc, 실행한 프로그램, 테스트)까지 남김없이 끝낸다.

/// 실행 중인 cargo: 세션 번호 → 그 cargo의 PID와 작업 개체.
struct Run {
    pid: Option<u32>,
    job: Option<job::Job>,
}

static RUNS: LazyLock<Mutex<HashMap<u32, Run>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
/// 화면이 새로 뜰 때(`rust_run_reset`)마다 오르는 세대 번호. 띄우는 사이 화면이 새로 떴으면 방금 띄운 cargo를 넣지 않고 끝낸다.
static RUN_GENERATION: AtomicU64 = AtomicU64::new(0);

impl Run {
    /// cargo와 그것이 띄운 것을 모두 끝낸다. 프로세스 나무를 먼저 따라 끝내고(뿌리가 살아 있을 때만 나무를 따라갈 수 있다:
    /// rustup 프록시가 작업 개체에 넣기 전에 띄운 진짜 cargo까지), 그다음 묶음째 끝낸다.
    /// RUNS에 있는 동안만 부르므로(끝나면 그 자리에서 빠진다) PID가 다른 프로세스에 다시 쓰였을 걱정은 작다.
    fn kill(&self) {
        if let Some(pid) = self.pid {
            kill_tree(pid);
        }
        if let Some(job) = &self.job {
            job.kill();
        }
    }
}

/// PATH(와 Cargo 폴더의 bin)에서 `cargo.exe`를 찾는다. 배치 파일(`cargo.cmd`·`cargo.bat`)은 명령 해석기(cmd.exe)를 거쳐
/// 인자가 셸 문법으로 읽히므로 쓰지 않는다.
fn cargo_exe() -> Result<PathBuf, String> {
    if let Some(found) = cargo_home().map(|home| home.join("bin").join("cargo.exe")).filter(|path| path.is_file()) {
        return Ok(found);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("cargo.exe"))
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| "cargo.exe를 찾지 못했습니다. rustup으로 Rust를 설치했는지 확인하세요(배치 파일 cargo.cmd는 쓰지 않습니다).".into())
}

/// 환경 변수 값의 가장 긴 길이와, 한 번에 넘길 수 있는 수.
const MAX_RUN_ENV_VALUE: usize = 4096;
const MAX_RUN_ENV: usize = 32;

#[derive(Serialize)]
pub struct RunStarted {
    id: u32,
    pid: Option<u32>,
    /// 실제로 띄운 cargo의 경로(또는 PATH에서 찾을 이름).
    program: String,
    /// 실제로 쓴 작업 폴더.
    cwd: String,
}

/// 실행할 폴더: 프로젝트 폴더 안이거나, 프로젝트를 품은 Cargo 작업 공간의 폴더(Cargo.toml이 있는 위쪽 폴더)여야 한다.
fn run_dir(root: &Path, cwd: Option<&str>) -> Result<PathBuf, String> {
    let Some(cwd) = cwd.filter(|c| !c.trim().is_empty()) else {
        return Ok(root.to_path_buf());
    };
    let dir = fs::canonicalize(given(root, cwd)?).map_err(|e| format!("실행할 폴더가 없습니다({cwd}): {e}"))?;
    if !dir.is_dir() {
        return Err(format!("실행할 폴더가 아닙니다: {cwd}"));
    }
    let inside = core::within(root, &dir);
    let workspace = core::within(&dir, root) && dir.join("Cargo.toml").is_file();
    if inside || workspace {
        Ok(dir)
    } else {
        Err(format!("프로젝트 밖의 폴더에서는 실행하지 않습니다: {cwd}"))
    }
}

/// cargo를 가상 터미널로 띄운다. `args`는 `cargo` 뒤에 붙을 인자들(`["test", "--", "이름", "--exact"]`)이고 셸을 거치지 않는다.
/// `env`는 분석 서버가 실행 가능한 것에 붙여 보낸 것(`RUST_BACKTRACE` 등) 가운데 `RUST_`·`CARGO_TERM_`으로 시작하는 것만 받는다.
#[tauri::command]
pub async fn rust_run_start(
    app: tauri::AppHandle,
    root: String,
    cwd: Option<String>,
    args: Vec<String>,
    env: Option<HashMap<String, String>>,
    cols: u16,
    rows: u16,
    on_output: Channel<InvokeResponseBody>,
) -> Result<RunStarted, String> {
    if let Some(problem) = core::run_args_problem(&args) {
        return Err(problem);
    }
    let generation = RUN_GENERATION.load(Ordering::SeqCst);
    blocking(move || {
        let root = canonical_root(&root)?;
        let dir = run_dir(&root, cwd.as_deref())?;
        let dir = PathBuf::from(core::plain_path(&dir.to_string_lossy()));
        let mut vars: Vec<(String, String)> = vec![
            ("TERM_PROGRAM".into(), "cypher".into()),
            ("COLORTERM".into(), "truecolor".into()),
            ("CARGO_TERM_COLOR".into(), "always".into()),
            ("RUSTUP_AUTO_INSTALL".into(), "0".into()),
        ];
        let mut given_env: Vec<(String, String)> = env
            .unwrap_or_default()
            .into_iter()
            .filter(|(name, value)| core::run_env_allowed(name) && value.chars().count() <= MAX_RUN_ENV_VALUE && !value.contains('\0'))
            .collect();
        given_env.sort();
        given_env.truncate(MAX_RUN_ENV);
        for (name, value) in given_env {
            vars.retain(|(n, _)| n != &name);
            vars.push((name, value));
        }
        let program = cargo_exe()?;
        let path_first = cargo_home().map(|h| h.join("bin")).filter(|bin| bin.is_dir());
        let options = SpawnOptions {
            program: program.to_string_lossy().into_owned(),
            args,
            cwd: dir.clone(),
            env: vars,
            env_remove: RUN_ENV_REMOVE.iter().map(|name| name.to_string()).collect(),
            path_first,
            shell_fallback: false,
            cols: cols.clamp(20, 1000),
            rows: rows.clamp(5, 1000),
        };
        let (id, pid) = spawn_run(&app, options, generation, "cargo", on_output)?;
        Ok(RunStarted { id, pid, program: program.to_string_lossy().into_owned(), cwd: dir.to_string_lossy().into_owned() })
    })
    .await
}

/// 실행에 넘기지 않는 환경 변수(이 앱을 띄운 Claude Code의 것).
pub(crate) const RUN_ENV_REMOVE: &[&str] = &["CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT", "CLAUDE_CODE_CHILD_SESSION"];

/// 지금의 실행 세대(띄우기 전에 읽어 `spawn_run`에 넘긴다).
pub(crate) fn run_generation() -> u64 {
    RUN_GENERATION.load(Ordering::SeqCst)
}

impl RunStarted {
    pub(crate) fn new(id: u32, pid: Option<u32>, program: String, cwd: String) -> Self {
        RunStarted { id, pid, program, cwd }
    }
}

/// [출력] 창의 실행 하나를 가상 터미널로 띄우고 작업 개체에 넣어 세션 목록과 RUNS에 올린다(cargo·Maven이 함께 쓴다).
/// 끝나면 세션 목록·RUNS에서 빼고 `session-exit`를 알린다. `what`은 오류·기록에 쓸 이름. (세션 번호, PID).
pub(crate) fn spawn_run(
    app: &tauri::AppHandle,
    options: SpawnOptions,
    generation: u64,
    what: &str,
    on_output: Channel<InvokeResponseBody>,
) -> Result<(u32, Option<u32>), String> {
    use tauri::{Emitter, Manager};
    let shown = options.program.clone();
    let state = app.state::<crate::AppState>();
    let id = state.next_id.fetch_add(1, Ordering::Relaxed);
    // 등록이 끝나기 전에 종료 알림이 먼저 지우려 들지 않도록 세션 목록을 잠근 채로 띄운다(run_start와 같다).
    let mut sessions = state.sessions.lock().unwrap_or_else(|e| e.into_inner());
    let exit_app = app.clone();
    let session = PtySession::spawn(
        options,
        move |bytes| {
            let _ = on_output.send(InvokeResponseBody::Raw(bytes.to_vec()));
        },
        move |code| {
            exit_app.state::<crate::AppState>().sessions.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            // 묶음을 닫는다: 실행한 것이 끝난 뒤에도 남은 것(실행한 프로그램이 띄운 것)이 있으면 함께 끝난다.
            let run = lock(&RUNS).remove(&id);
            drop(run);
            let _ = exit_app.emit("session-exit", crate::commands::ExitPayload { id, code });
        },
    )
    .map_err(|e| format!("{what}를 시작하지 못했습니다({shown}): {e:#}"))?;
    let pid = session.pid();
    // 작업 개체는 띄운 뒤에야 넣을 수 있다(가상 터미널 쪽이 프로세스를 만든다). 그 틈에 먼저 띄운 자식(rustup 프록시가 띄운
    // 진짜 cargo, 명령 해석기가 띄운 java 등)은 묶음 밖이라, 끝낼 때 프로세스 나무를 먼저 따라간다(Run::kill).
    let job = pid.and_then(job::Job::holding_pid);
    if job.is_none() {
        crate::log(&format!("{what}를 작업 개체에 넣지 못했습니다(멈출 때 프로세스 나무를 따라 끝낸다)"));
    }
    let run = Run { pid, job };
    {
        let mut runs = lock(&RUNS);
        // 띄우는 사이 화면이 새로 떴다(옛 화면이 부탁한 것): 넣지 않고 바로 끝낸다.
        if RUN_GENERATION.load(Ordering::SeqCst) != generation {
            drop(runs);
            run.kill();
            session.kill();
            return Err("화면이 새로 고쳐져 실행하지 않았습니다.".into());
        }
        runs.insert(id, run);
    }
    sessions.insert(id, Arc::new(crate::terms::Term::pty(session, crate::terms::Log::default())));
    Ok((id, pid))
}

/// 실행이 아직 돌고 있는지.
pub(crate) fn run_alive(id: u32) -> bool {
    lock(&RUNS).contains_key(&id)
}

/// 실행 하나를 끝낸다: cargo와 그것이 띄운 것을 묶음째 끝낸다. 이미 끝났으면 아무것도 하지 않는다.
#[tauri::command]
pub async fn rust_run_stop(app: tauri::AppHandle, id: u32) -> Result<bool, String> {
    use tauri::Manager;
    blocking(move || {
        // RUNS를 잠근 채로 끝낸다: 그사이 cargo가 끝나 자리에서 빠지는(그래서 PID가 다시 쓰일 수 있게 되는) 일이 없다.
        {
            let runs = lock(&RUNS);
            let Some(run) = runs.get(&id) else {
                return Ok(false);
            };
            run.kill();
        }
        let term = app.state::<crate::AppState>().sessions.lock().unwrap_or_else(|e| e.into_inner()).get(&id).cloned();
        if let Some(term) = term {
            term.kill();
        }
        Ok(true)
    })
    .await
}

/// 화면이 새로 떴다: 화면이 모르는 실행(다시 읽기 전에 띄운 것)을 모두 끝낸다. 끝낸 수.
#[tauri::command]
pub async fn rust_run_reset(app: tauri::AppHandle) -> Result<usize, String> {
    let ids: Vec<u32> = {
        let runs = lock(&RUNS);
        RUN_GENERATION.fetch_add(1, Ordering::SeqCst);
        runs.keys().copied().collect()
    };
    let count = ids.len();
    for id in ids {
        rust_run_stop(app.clone(), id).await?;
    }
    Ok(count)
}

// ───────────────────────── 경로 검사 ─────────────────────────

/// 뿌리 폴더를 정규화한다(심볼릭 링크·`..`를 풀어 실제 경로로).
pub(crate) fn canonical_root(root: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(root);
    if !path.is_absolute() {
        return Err(format!("프로젝트 폴더 경로가 전체 경로가 아닙니다: {root}"));
    }
    let canonical = fs::canonicalize(&path).map_err(|e| format!("프로젝트 폴더가 없습니다({root}): {e}"))?;
    if !canonical.is_dir() {
        return Err(format!("프로젝트 폴더가 아닙니다: {root}"));
    }
    Ok(canonical)
}

/// 화면이 준 경로: 전체 경로여야 하고 `.`·`..` 조각이 없어야 한다. 공유 폴더(네트워크) 경로는 프로젝트가 그 공유에 있을 때만 받는다:
/// 정규화하거나 열기만 해도 Windows가 그 서버에 접속하므로(서버가 준 주소·출력의 위치가 남의 서버를 가리킬 수 있다), 그 전에 거른다.
fn given(root: &Path, path: &str) -> Result<PathBuf, String> {
    let share = core::share_of(path);
    if share.is_some() && share != core::share_of(&root.to_string_lossy()) {
        return Err(format!("공유 폴더(네트워크)의 파일은 열지 않습니다: {path}"));
    }
    let path = PathBuf::from(path);
    if !path.is_absolute() {
        return Err(format!("전체 경로가 아닙니다: {}", path.display()));
    }
    if path.components().any(|c| matches!(c, Component::CurDir | Component::ParentDir)) {
        return Err(format!("`.`·`..`가 든 경로는 쓸 수 없습니다: {}", path.display()));
    }
    Ok(path)
}

fn outside(path: &Path) -> String {
    format!("프로젝트 폴더 밖의 파일은 수정할 수 없습니다: {}", path.display())
}

/// 이미 있는 파일·폴더를 고치거나 지울 때: 정규화한 경로가 뿌리 안(뿌리 자체는 아님)이고 `.git` 안이 아니어야 한다.
/// 링크(심볼릭 링크·정션)는 가리키는 곳을 돌려준다(쓰기는 가리키는 파일에 한다). 링크 자체를 지우거나 옮길 때는 `guard_entry`.
fn guard_existing(root: &Path, path: &str) -> Result<PathBuf, String> {
    let path = given(root, path)?;
    let canonical = fs::canonicalize(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !core::within(root, &canonical) || core::within(&canonical, root) {
        return Err(outside(&path));
    }
    if core::in_git(root, &canonical) {
        return Err(".git 폴더 안은 수정할 수 없습니다.".into());
    }
    Ok(canonical)
}

/// 지우거나 이름을 바꿀 것(폴더 안의 항목 하나). 링크(심볼릭 링크·정션)면 가리키는 곳이 아니라 **링크 자체**의 경로를 돌려준다:
/// 링크의 위쪽 폴더만 정규화해 뿌리 안인지 본다(가리키는 곳이 뿌리 안의 다른 폴더여도 그 폴더를 건드리지 않게).
/// 돌려주는 것: (경로, 링크인지).
fn guard_entry(root: &Path, path: &str) -> Result<(PathBuf, bool), String> {
    let given_path = given(root, path)?;
    let meta = fs::symlink_metadata(&given_path).map_err(|e| format!("{}: {e}", given_path.display()))?;
    if !meta.file_type().is_symlink() {
        return guard_existing(root, path).map(|canonical| (canonical, false));
    }
    let (Some(parent), Some(name)) = (given_path.parent(), given_path.file_name()) else {
        return Err(outside(&given_path));
    };
    let parent = fs::canonicalize(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    let link = parent.join(name);
    if !core::within(root, &parent) || core::within(&link, root) {
        return Err(outside(&given_path));
    }
    if core::in_git(root, &link) {
        return Err(".git 폴더 안은 수정할 수 없습니다.".into());
    }
    Ok((link, true))
}

/// 두 경로가 디스크의 같은 항목인지(링크는 따라가지 않고 링크 자체로 견준다). 대소문자만 다른 이름 바꾸기에서, 새 이름이
/// 지금 항목을 가리키는지(대소문자를 가리지 않는 폴더) 다른 파일을 가리키는지(대소문자를 가리는 폴더, 유니코드 소문자화 차이) 가린다.
fn same_entry(a: &Path, b: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION};
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000; // 폴더도 연다
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000; // 링크를 따라가지 않는다
    let id = |path: &Path| -> Option<(u32, u32, u32)> {
        // 읽기·쓰기 권한 없이(속성만) 연다: 잠긴 파일도 열린다.
        let file = fs::OpenOptions::new().access_mode(0).custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).open(path).ok()?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: 살아 있는 파일 손잡이와 채울 구조체를 넘긴다.
        unsafe { GetFileInformationByHandle(windows::Win32::Foundation::HANDLE(file.as_raw_handle()), &mut info) }.ok()?;
        Some((info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow))
    };
    matches!((id(a), id(b)), (Some(x), Some(y)) if x == y)
}

/// 아직 없는 파일·폴더를 만들 때: 있는 가장 가까운 위쪽 폴더를 정규화해 뿌리 안인지 보고, 그 아래의 조각은 보통 이름이어야 한다.
/// 이미 있으면 오류. 돌려주는 경로는 정규화한 위쪽 폴더에 조각을 이은 것이다.
fn guard_new(root: &Path, path: &str) -> Result<PathBuf, String> {
    let path = given(root, path)?;
    if path.symlink_metadata().is_ok() {
        return Err(format!("이미 있습니다: {}", path.display()));
    }
    let mut tail: Vec<String> = Vec::new();
    let mut base = path.as_path();
    while base.symlink_metadata().is_err() {
        let name = base.file_name().ok_or_else(|| outside(&path))?.to_string_lossy().into_owned();
        if !core::plain_name(&name) {
            return Err(format!("쓸 수 없는 이름입니다: {name}"));
        }
        tail.push(name);
        base = base.parent().ok_or_else(|| outside(&path))?;
    }
    let mut target = fs::canonicalize(base).map_err(|e| format!("{}: {e}", base.display()))?;
    if !target.is_dir() {
        return Err(format!("폴더가 아닌 곳 아래에는 만들 수 없습니다: {}", base.display()));
    }
    if !core::within(root, &target) {
        return Err(outside(&path));
    }
    for name in tail.iter().rev() {
        target.push(name);
    }
    if core::in_git(root, &target) {
        return Err(".git 폴더 안은 수정할 수 없습니다.".into());
    }
    Ok(target)
}

/// 읽어도 되는 라이브러리 소스 폴더: Cargo의 registry·git(내려받은 크레이트), rustup의 toolchains(표준 라이브러리 소스).
fn library_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(cargo) = cargo_home() {
        roots.push(cargo.join("registry"));
        roots.push(cargo.join("git"));
    }
    if let Some(rustup) = rustup_home() {
        roots.push(rustup.join("toolchains"));
    }
    roots.into_iter().filter_map(|p| fs::canonicalize(p).ok()).collect()
}

/// 읽을 때: 뿌리 안이거나 라이브러리 소스여야 한다. 정규화한 경로와 "읽기 전용"(라이브러리 소스)인지를 돌려준다.
fn guard_read(root: &Path, path: &str) -> Result<(PathBuf, bool), String> {
    let path = given(root, path)?;
    let canonical = fs::canonicalize(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if core::within(root, &canonical) {
        return Ok((canonical, false));
    }
    if library_roots().iter().any(|lib| core::within(lib, &canonical)) {
        return Ok((canonical, true));
    }
    Err(format!("프로젝트와 라이브러리 소스 밖의 파일은 열 수 없습니다: {}", path.display()))
}

// ───────────────────────── 파일 ─────────────────────────

/// 파일의 고친 시각(1970년부터의 마이크로초). 파일이 없거나 파일이 아니면 None.
/// 밖에서 바뀌었는지 견주는 표(stamp)로 쓴다. 메모의 밀리초보다 잘게 재어, 저장한 직후의 다른 쓰기도 놓치지 않는다.
fn stamp_of(path: &Path) -> Option<f64> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let modified = meta.modified().ok()?;
    Some(modified.duration_since(UNIX_EPOCH).map(|d| d.as_micros() as f64).unwrap_or(0.0))
}

#[derive(Serialize)]
pub struct RustFile {
    text: String,
    encoding: &'static str,
    eol: &'static str,
    /// 읽지 못해 `�`로 바뀐 글자가 있다.
    lossy: bool,
    stamp: Option<f64>,
    /// 라이브러리 소스(읽기 전용 탭으로 연다).
    readonly: bool,
    size: u64,
}

/// 파일을 읽는다(인코딩·줄 끝을 알아내고, 글은 `\n`으로 맞춘다). 프로젝트 안이나 라이브러리 소스만 읽는다.
#[tauri::command]
pub async fn rust_file_read(root: String, path: String) -> Result<RustFile, String> {
    blocking(move || {
        let root = canonical_root(&root)?;
        let (target, readonly) = guard_read(&root, &path)?;
        let meta = fs::metadata(&target).map_err(|e| format!("{path}: {e}"))?;
        if !meta.is_file() {
            return Err(format!("파일이 아닙니다: {path}"));
        }
        if meta.len() > MAX_FILE {
            return Err(format!("파일이 너무 큽니다({}MB). {}MB까지 열 수 있습니다.", meta.len() >> 20, MAX_FILE >> 20));
        }
        // 시각을 먼저 적는다. 읽는 사이에 파일이 또 바뀌면 시각이 달라져, 저장할 때 바뀐 것으로 알아본다.
        let stamp = stamp_of(&target);
        let decoded = textfile::decode(&fs::read(&target).map_err(err)?)?;
        Ok(RustFile { text: decoded.text, encoding: decoded.encoding, eol: decoded.eol, lossy: decoded.lossy, stamp, readonly, size: meta.len() })
    })
    .await
}

/// 글을 그 인코딩·줄 끝으로 파일에 쓰고 새 표(stamp)를 돌려준다. `expected`(화면이 마지막으로 본 표)를 주었는데 그 뒤로 파일이
/// 바뀌어 있으면 쓰지 않고 `changed-on-disk`로, 그사이 파일이 지워졌으면 `deleted-on-disk`로 시작하는 오류를 돌려준다
/// (밖에서 지운 파일을 자동 저장이 말없이 되살리지 않게). `expected` 없이 부르면(사용자가 "다시 만들기"를 고름) 없는 파일은 새로 만든다.
#[tauri::command]
pub async fn rust_file_write(root: String, path: String, text: String, encoding: String, eol: String, expected: Option<f64>) -> Result<Option<f64>, String> {
    blocking(move || {
        let root = canonical_root(&root)?;
        let exists = given(&root, &path)?.symlink_metadata().is_ok();
        if !exists && expected.is_some() {
            return Err(format!("{DELETED_ON_DISK}: {path}"));
        }
        let target = if exists { guard_existing(&root, &path)? } else { guard_new(&root, &path)? };
        if exists && !target.is_file() {
            return Err(format!("파일이 아닙니다: {path}"));
        }
        if let (Some(seen), Some(now)) = (expected, stamp_of(&target)) {
            if seen != now {
                return Err(format!("{CHANGED_ON_DISK}: {path}"));
            }
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(err)?;
        }
        crate::memo::write_safely(&target, &textfile::encode(&text, &encoding, &eol)?)?;
        Ok(stamp_of(&target))
    })
    .await
}

/// 빈 파일을 만든다(사이의 폴더도 만든다). 이미 있으면 오류. 만든 파일의 표를 돌려준다.
#[tauri::command]
pub async fn rust_file_create(root: String, path: String) -> Result<Option<f64>, String> {
    blocking(move || {
        let root = canonical_root(&root)?;
        let target = guard_new(&root, &path)?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(err)?;
        }
        fs::OpenOptions::new().write(true).create_new(true).open(&target).map_err(|e| format!("{path}: {e}"))?;
        Ok(stamp_of(&target))
    })
    .await
}

/// 폴더를 만든다(사이의 폴더도 만든다). 이미 있으면 오류.
#[tauri::command]
pub async fn rust_dir_create(root: String, path: String) -> Result<(), String> {
    blocking(move || {
        let root = canonical_root(&root)?;
        let target = guard_new(&root, &path)?;
        fs::create_dir_all(&target).map_err(|e| format!("{path}: {e}"))
    })
    .await
}

/// 파일·폴더의 이름을 바꾸거나 옮긴다(둘 다 프로젝트 안). 대소문자만 바꾸는 것도 된다. 옮길 곳에 이미 있으면 오류.
/// 링크(심볼릭 링크·정션)는 가리키는 곳이 아니라 링크 자체의 이름을 바꾼다.
#[tauri::command]
pub async fn rust_rename(root: String, from: String, to: String) -> Result<(), String> {
    blocking(move || {
        let root = canonical_root(&root)?;
        let (source, _link) = guard_entry(&root, &from)?;
        // 대소문자만 다르고, 새 이름이 디스크에서 지금 항목 그대로를 가리킬 때(대소문자를 가리지 않는 폴더)만 "이미 있다"로 막지 않는다.
        // 새 이름이 다른 파일을 가리키면(대소문자를 가리는 폴더 등) 보통 길(guard_new)로 가서 덮어쓰지 않는다.
        let to_path = given(&root, &to)?;
        let same = from.to_lowercase() == to.to_lowercase() && to_path.symlink_metadata().is_ok() && same_entry(&to_path, &source);
        let target = if same {
            // 같은 항목이다: 이름 조각만 검사한다.
            let name = Path::new(&to).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if !core::plain_name(&name) {
                return Err(format!("쓸 수 없는 이름입니다: {name}"));
            }
            source.with_file_name(name)
        } else {
            guard_new(&root, &to)?
        };
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(err)?;
        }
        fs::rename(&source, &target).map_err(|e| format!("이름을 바꾸지 못했습니다: {e}"))
    })
    .await
}

#[derive(Serialize)]
pub struct Removed {
    /// 휴지통으로 보냈다(거짓이면 아주 지웠거나 링크만 지웠다).
    trashed: bool,
    /// 링크(심볼릭 링크·정션)라 링크만 지웠다(가리키던 파일·폴더는 그대로다).
    link: bool,
}

/// 휴지통이 있는 드라이브인지(고정 디스크만. 네트워크·이동식 드라이브는 휴지통 없이 바로 지워진다).
fn has_trash(path: &str) -> bool {
    let plain = core::plain_path(path);
    let bytes = plain.as_bytes();
    if bytes.len() < 3 || bytes[1] != b':' {
        return false;
    }
    let drive: Vec<u16> = format!("{}\\", &plain[..2]).encode_utf16().chain(Some(0)).collect();
    const DRIVE_FIXED: u32 = 3;
    // SAFETY: 널로 끝나는 드라이브 이름(`C:\`)을 넘긴다.
    unsafe { windows::Win32::Storage::FileSystem::GetDriveTypeW(windows::core::PCWSTR(drive.as_ptr())) == DRIVE_FIXED }
}

/// 휴지통으로 보내기의 결과.
enum Trash {
    Done,
    /// 그만두었다: 휴지통에 넣을 수 없는 것(휴지통 한도보다 큰 폴더, 휴지통을 끈 드라이브)이라 Windows가 아주 지울지 물었고 사용자가 거절했다.
    Aborted,
    /// 보내지 못했다(잠긴 파일, 너무 긴 경로, 일부만 감 등). 까닭.
    Failed(String),
}

/// 휴지통으로 보낸다. 아주 지우는 일이 말없이 일어나지 않게 `FOF_WANTNUKEWARNING`을 준다: 휴지통에 넣을 수 없는 것이면
/// Windows가 "영구히 삭제할까요?"를 묻는다(이 옵션은 `FOF_NOCONFIRMATION`의 확인 생략을 그 경우에만 무른다). 그 창은 `owner`(본창)에 딸린다.
/// 그 밖의 오류 창·진행 창은 띄우지 않는다(`FOF_NOERRORUI`·`FOF_SILENT`).
fn to_trash(path: &str, owner: Option<isize>) -> Trash {
    use windows::Win32::UI::Shell::{SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, FO_DELETE, SHFILEOPSTRUCTW};
    // 셸 함수는 긴 경로 표기(`\\?\`)를 받지 않는다. 목록은 널 두 개로 끝난다.
    let from: Vec<u16> = core::plain_path(path).encode_utf16().chain([0, 0]).collect();
    let mut operation = SHFILEOPSTRUCTW {
        hwnd: windows::Win32::Foundation::HWND(owner.unwrap_or(0) as *mut std::ffi::c_void),
        wFunc: FO_DELETE,
        pFrom: windows::core::PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO.0 | FOF_NOCONFIRMATION.0 | FOF_NOERRORUI.0 | FOF_SILENT.0 | FOF_WANTNUKEWARNING.0) as u16,
        ..Default::default()
    };
    // SAFETY: 구조체와 널 두 개로 끝나는 경로 목록은 이 함수가 끝날 때까지 살아 있다.
    let result = unsafe { SHFileOperationW(&mut operation) };
    if operation.fAnyOperationsAborted.as_bool() {
        return Trash::Aborted;
    }
    if result != 0 {
        // 흔한 것은 까닭을 말로 적는다(0x20: 다른 프로그램이 열고 있음, 0x5: 권한 없음).
        let why = match result {
            0x20 | 0x21 => "다른 프로그램에서 사용 중입니다, ",
            0x5 => "권한이 없습니다, ",
            _ => "",
        };
        return Trash::Failed(format!("{why}Windows 오류 코드 0x{result:X}"));
    }
    if Path::new(path).symlink_metadata().is_ok() {
        return Trash::Failed("일부만 휴지통으로 옮겼습니다(남은 파일은 다른 프로그램에서 사용 중일 수 있습니다)".into());
    }
    Trash::Done
}

/// 링크(심볼릭 링크·정션) 자체를 지운다. 가리키는 파일·폴더는 건드리지 않는다(휴지통에도 보내지 않는다).
fn remove_link(link: &Path) -> Result<(), String> {
    use std::os::windows::fs::FileTypeExt;
    let kind = fs::symlink_metadata(link).map_err(err)?.file_type();
    // 폴더를 가리키는 링크·정션은 폴더 지우기(RemoveDirectory)로 링크만 지운다. remove_dir_all은 쓰지 않는다(안을 따라갈 수 있다).
    if kind.is_symlink_dir() { fs::remove_dir(link) } else { fs::remove_file(link) }.map_err(|e| format!("링크를 삭제하지 못했습니다: {e}"))
}

/// 파일·폴더를 지운다(`rust_remove`의 본체, `owner`는 Windows가 확인 창을 띄울 때의 본창).
/// - 링크면 링크만 지운다.
/// - 휴지통이 있는 드라이브면 휴지통으로 보낸다. 보내지 못하면 그 까닭을 오류로 돌려준다(아주 지우기를 권하지 않는다).
/// - 휴지통이 없는 드라이브면 `permanent`일 때만 아주 지우고, 아니면 `trash-unavailable`로 시작하는 오류를 돌려준다
///   (화면이 한 번 더 강하게 확인한 뒤 `permanent`로 다시 부른다).
fn remove_entry(root: &str, path: &str, permanent: bool, owner: Option<isize>) -> Result<Removed, String> {
    let root = canonical_root(root)?;
    let (target, link) = guard_entry(&root, path)?;
    if link {
        remove_link(&target)?;
        return Ok(Removed { trashed: false, link: true });
    }
    let text = target.to_string_lossy().into_owned();
    if has_trash(&text) {
        return match to_trash(&text, owner) {
            Trash::Done => Ok(Removed { trashed: true, link: false }),
            Trash::Aborted => Err(format!("취소했습니다. 휴지통에 넣을 수 없는 항목이라(휴지통 크기보다 큼 등) 삭제하지 않았습니다: {path}")),
            Trash::Failed(why) => Err(format!("휴지통으로 보내지 못했습니다({why}): {path}")),
        };
    }
    if !permanent {
        return Err(format!("{NO_TRASH}: 휴지통이 없는 드라이브입니다: {path}"));
    }
    let meta = fs::symlink_metadata(&target).map_err(err)?;
    if meta.is_dir() { fs::remove_dir_all(&target) } else { fs::remove_file(&target) }.map_err(|e| format!("삭제하지 못했습니다: {e}"))?;
    Ok(Removed { trashed: false, link: false })
}

/// 파일·폴더를 지운다. 링크면 링크만, 휴지통이 있는 드라이브면 휴지통으로, 없으면 화면이 다시 확인한 뒤(`permanent`) 아주 지운다.
#[tauri::command]
pub async fn rust_remove(app: tauri::AppHandle, root: String, path: String, permanent: bool) -> Result<Removed, String> {
    use tauri::Manager;
    let owner = app.get_window("main").and_then(|window| window.hwnd().ok()).map(|hwnd| hwnd.0 as isize);
    blocking(move || remove_entry(&root, &path, permanent, owner)).await
}

/// 여러 파일의 지금 표를 한 번에 돌려준다(연 파일들이 밖에서 바뀌었는지 볼 때). 없는 파일과 읽을 수 없는 경로는 None.
#[tauri::command]
pub async fn rust_stamps(root: String, paths: Vec<String>) -> Result<Vec<Option<f64>>, String> {
    blocking(move || {
        let root = canonical_root(&root)?;
        let libraries = library_roots();
        Ok(paths
            .iter()
            .take(500)
            .map(|path| {
                // 공유 폴더(남의 서버)를 가리키는 경로는 정규화하기 전에 거른다(given).
                let path = given(&root, path).ok()?;
                // 없는 파일은 정규화할 수 없다: 위쪽 폴더로 뿌리 안인지 본다(지워진 파일의 표는 None).
                let canonical = fs::canonicalize(&path).ok()?;
                let allowed = core::within(&root, &canonical) || libraries.iter().any(|lib| core::within(lib, &canonical));
                allowed.then(|| stamp_of(&canonical)).flatten()
            })
            .collect())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cypher-rust-ide-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::create_dir_all(dir.join(".git")).unwrap();
        fs::write(dir.join("src").join("main.rs"), "fn main() {}\n").unwrap();
        fs::canonicalize(dir).unwrap()
    }

    #[test]
    fn 뿌리_밖과_git_안은_고치지_못한다() {
        let root = scratch("guard");
        let s = |p: &Path| p.to_string_lossy().into_owned();
        // 안의 파일
        assert!(guard_existing(&root, &s(&root.join("src").join("main.rs"))).is_ok());
        // 뿌리 자체, 뿌리 밖, .git 안, `..` 우회
        assert!(guard_existing(&root, &s(&root)).is_err());
        assert!(guard_existing(&root, &s(root.parent().unwrap())).is_err());
        assert!(guard_new(&root, &s(&root.join(".git").join("x"))).is_err());
        assert!(guard_new(&root, &format!("{}\\src\\..\\..\\밖.rs", s(&root))).is_err());
        // 새 파일: 사이 폴더가 없어도 되고, 이름은 보통 이름이어야 한다.
        assert!(guard_new(&root, &s(&root.join("src").join("새").join("lib.rs"))).is_ok());
        assert!(guard_new(&root, &s(&root.join("src").join("con.rs"))).is_err());
        assert!(guard_new(&root, &s(&root.join("src").join("main.rs"))).is_err()); // 이미 있음
        // 상대 경로
        assert!(guard_new(&root, "src\\a.rs").is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn 읽기는_뿌리_안만_받는다() {
        let root = scratch("read");
        let s = |p: &Path| p.to_string_lossy().into_owned();
        assert_eq!(guard_read(&root, &s(&root.join("src").join("main.rs"))).unwrap().1, false);
        let outside = root.parent().unwrap().join(format!("cypher-rust-ide-outside-{}.rs", std::process::id()));
        fs::write(&outside, "x").unwrap();
        assert!(guard_read(&root, &s(&outside)).is_err());
        let _ = fs::remove_file(&outside);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn 바뀐_파일은_덮어쓰지_않는다() {
        let root = scratch("write");
        let file = root.join("src").join("main.rs");
        let path = file.to_string_lossy().into_owned();
        let seen = stamp_of(&file).unwrap();
        let rt = tauri::async_runtime::block_on(rust_file_write(root.to_string_lossy().into_owned(), path.clone(), "fn main() { 1; }\n".into(), "UTF-8".into(), "CRLF".into(), Some(seen)));
        let after = rt.unwrap().unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "fn main() { 1; }\r\n");
        // 옛 표로 다시 쓰면 거절한다.
        let again = tauri::async_runtime::block_on(rust_file_write(root.to_string_lossy().into_owned(), path, "x".into(), "UTF-8".into(), "LF".into(), Some(seen - 1.0)));
        assert!(again.unwrap_err().starts_with(CHANGED_ON_DISK));
        assert!(after > 0.0);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn 실행_폴더는_프로젝트_안이나_그_작업_공간만_받는다() {
        let root = scratch("rundir");
        let s = |p: &Path| p.to_string_lossy().into_owned();
        // 비우면 프로젝트 폴더
        assert_eq!(run_dir(&root, None).unwrap(), root);
        assert_eq!(run_dir(&root, Some("  ")).unwrap(), root);
        // 프로젝트 안의 폴더
        assert!(run_dir(&root, Some(&s(&root.join("src")))).is_ok());
        // 위쪽 폴더는 Cargo.toml이 있을 때(작업 공간)만
        let parent = root.parent().unwrap();
        assert!(run_dir(&root, Some(&s(parent))).is_err());
        let workspace = scratch("runws");
        let member = workspace.join("member");
        fs::create_dir_all(member.join("src")).unwrap();
        fs::write(workspace.join("Cargo.toml"), "[workspace]\nmembers = [\"member\"]\n").unwrap();
        let member = fs::canonicalize(member).unwrap();
        assert!(run_dir(&member, Some(&s(&workspace))).is_ok());
        // 옆 폴더, 없는 폴더, `..`가 든 경로는 받지 않는다
        assert!(run_dir(&member, Some(&s(&workspace.join("src")))).is_err());
        assert!(run_dir(&root, Some(&s(&root.join("없음")))).is_err());
        assert!(run_dir(&root, Some(&format!("{}\\src\\..\\..", s(&root)))).is_err());
        assert!(run_dir(&root, Some("src")).is_err());
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn pid로_작업_개체에_넣고_묶음째_끝낸다() {
        // 그냥 기다리기만 하는 프로세스(Windows의 PowerShell).
        let mut child = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", "Start-Sleep -Seconds 60"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        let job = job::Job::holding_pid(child.id()).expect("작업 개체에 넣는다");
        let started = Instant::now();
        job.kill();
        let status = child.wait().unwrap();
        assert!(!status.success());
        assert!(started.elapsed() < Duration::from_secs(10));
        // 없는 PID는 넣지 못한다
        assert!(job::Job::holding_pid(u32::MAX - 1).is_none());
    }

    fn run<T>(work: impl std::future::Future<Output = T>) -> T {
        tauri::async_runtime::block_on(work)
    }

    fn system_exe(name: &str) -> PathBuf {
        PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot")).join("System32").join(name)
    }

    /// 그 PID의 프로세스가 아직 있는지(이름까지 같아야 한다).
    fn alive(sys: &mut sysinfo::System, pid: u32, name: &str) -> bool {
        sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
        sys.process(sysinfo::Pid::from_u32(pid)).is_some_and(|p| p.name().to_string_lossy().eq_ignore_ascii_case(name))
    }

    #[test]
    fn 작업_개체를_닫기만_해도_손자까지_끝난다() {
        // cmd가 1초 쉰 뒤 ping을 오래 띄운다(그 ping은 cmd를 묶음에 넣은 뒤에 뜨므로 묶음에 든다). 끝내기를 부르지 않고 손잡이만 버린다.
        let mut child = Command::new(system_exe("cmd.exe"))
            .args(["/d", "/c", "ping -n 2 127.0.0.1 >nul & ping -n 60 127.0.0.1 >nul"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        let job = job::Job::holding(&child).expect("작업 개체에 넣는다");
        let cmd = sysinfo::Pid::from_u32(child.id());
        let mut sys = sysinfo::System::new();
        // 오래 쉬는 ping(두 번째)이 뜰 때까지 기다린다.
        std::thread::sleep(Duration::from_millis(1500));
        let deadline = Instant::now() + Duration::from_secs(10);
        let ping = loop {
            sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
            let found = sys.processes().iter().find(|(_, p)| p.parent() == Some(cmd) && p.name().to_string_lossy().eq_ignore_ascii_case("PING.EXE")).map(|(pid, _)| pid.as_u32());
            if let Some(pid) = found {
                break pid;
            }
            assert!(Instant::now() < deadline, "ping이 뜨지 않았습니다");
            std::thread::sleep(Duration::from_millis(100));
        };
        let dropped = Instant::now();
        drop(job);
        // 묶음이 닫히며 끝난 프로세스의 종료 코드는 0일 수 있어 보지 않는다. 60초를 다 기다리지 않고 바로 끝나야 한다.
        child.wait().unwrap();
        assert!(dropped.elapsed() < Duration::from_secs(5));
        let deadline = Instant::now() + Duration::from_secs(5);
        while alive(&mut sys, ping, "PING.EXE") {
            assert!(Instant::now() < deadline, "손자(ping, pid {ping})가 남았습니다");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// `link`에 `target`을 가리키는 정션을 만든다(Windows의 cmd로. 정션은 관리자 권한 없이 만들 수 있다). 만들지 못하면 거짓.
    fn junction(link: &Path, target: &Path) -> bool {
        Command::new(system_exe("cmd.exe"))
            .args(["/d", "/c", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .is_ok_and(|status| status.success())
            && link.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink())
    }

    #[test]
    fn 링크는_가리키는_곳이_아니라_링크_자체를_지우고_옮긴다() {
        let root = scratch("link");
        let s = |p: &Path| p.to_string_lossy().into_owned();
        let r = s(&root);
        let inner = root.join("inner");
        if !junction(&inner, &root.join("src")) {
            eprintln!("정션을 만들지 못해 건너뜁니다");
            let _ = fs::remove_dir_all(&root);
            return;
        }
        // 뿌리 안의 다른 폴더(src)를 가리키는 링크: 링크 자체의 경로를 돌려준다.
        assert_eq!(guard_entry(&root, &s(&inner)).unwrap(), (inner.clone(), true));
        // 이름 바꾸기는 링크의 이름만 바꾼다(src는 그대로).
        let renamed = root.join("inner2");
        tauri::async_runtime::block_on(rust_rename(r.clone(), s(&inner), s(&renamed))).unwrap();
        assert!(root.join("src").join("main.rs").is_file());
        assert!(renamed.symlink_metadata().unwrap().file_type().is_symlink());
        assert!(inner.symlink_metadata().is_err());
        // 지우기는 링크만 지운다(휴지통에도 보내지 않는다).
        let removed = remove_entry(&r, &s(&renamed), false, None).unwrap();
        assert!(removed.link && !removed.trashed);
        assert!(renamed.symlink_metadata().is_err());
        assert!(root.join("src").join("main.rs").is_file());

        // 뿌리 밖을 가리키는 링크: 링크는 뿌리 안이므로 지울 수 있고, 밖의 폴더는 그대로다.
        let outside = root.parent().unwrap().join(format!("cypher-rust-ide-linked-{}", std::process::id()));
        let _ = fs::remove_dir_all(&outside);
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("keep.txt"), "x").unwrap();
        let out_link = root.join("out");
        assert!(junction(&out_link, &outside));
        // 가리키는 곳을 따라가는 검사(쓰기)는 밖이라 거절한다.
        assert!(guard_existing(&root, &s(&out_link.join("keep.txt"))).is_err());
        assert!(remove_entry(&r, &s(&out_link), false, None).unwrap().link);
        assert!(outside.join("keep.txt").is_file());
        let _ = fs::remove_dir_all(&outside);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn git_안과_뿌리는_지우지_않는다() {
        let root = scratch("remove");
        let s = |p: &Path| p.to_string_lossy().into_owned();
        let r = s(&root);
        let config = root.join(".git").join("config");
        fs::write(&config, "[core]\n").unwrap();
        assert!(guard_existing(&root, &s(&config)).is_err());
        assert!(guard_entry(&root, &s(&config)).is_err());
        assert!(remove_entry(&r, &s(&config), true, None).is_err());
        assert!(remove_entry(&r, &s(&root.join(".git")), true, None).is_err());
        assert!(remove_entry(&r, &r, true, None).is_err());
        assert!(remove_entry(&r, &s(root.parent().unwrap()), true, None).is_err());
        // 없는 것
        assert!(remove_entry(&r, &s(&root.join("없음.rs")), true, None).is_err());
        assert!(config.is_file());
        assert!(root.join("src").join("main.rs").is_file());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn 파일과_폴더를_만들고_표를_돌려준다() {
        let root = scratch("create");
        let s = |p: &Path| p.to_string_lossy().into_owned();
        let r = s(&root);
        // 사이 폴더도 만든다. 이미 있으면 거절.
        let file = root.join("src").join("새").join("lib.rs");
        assert!(run(rust_file_create(r.clone(), s(&file))).unwrap().is_some());
        assert_eq!(fs::read(&file).unwrap(), b"");
        assert!(run(rust_file_create(r.clone(), s(&file))).is_err());
        let dir = root.join("tests").join("a");
        run(rust_dir_create(r.clone(), s(&dir))).unwrap();
        assert!(dir.is_dir());
        assert!(run(rust_dir_create(r.clone(), s(&dir))).is_err());
        // .git 안·뿌리 밖·예약된 이름은 만들지 않는다.
        assert!(run(rust_file_create(r.clone(), s(&root.join(".git").join("hooks").join("x")))).is_err());
        assert!(run(rust_dir_create(r.clone(), s(&root.parent().unwrap().join(format!("cypher-rust-ide-밖-{}", std::process::id()))))).is_err());
        assert!(run(rust_file_create(r.clone(), s(&root.join("aux.rs")))).is_err());

        // 표: 있는 파일은 값, 없는 파일·뿌리 밖·공유 폴더는 None.
        let outside = root.parent().unwrap().join(format!("cypher-rust-ide-stamp-{}.rs", std::process::id()));
        fs::write(&outside, "x").unwrap();
        let stamps = run(rust_stamps(
            r.clone(),
            vec![s(&root.join("src").join("main.rs")), s(&root.join("없음.rs")), s(&outside), r"\\127.0.0.1\c$\x.rs".into(), "src\\main.rs".into()],
        ))
        .unwrap();
        assert!(stamps[0].is_some());
        assert_eq!(&stamps[1..], &[None, None, None, None]);
        let _ = fs::remove_file(&outside);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn 공유_폴더_경로는_정규화하기_전에_거른다() {
        let root = scratch("share");
        // 프로젝트가 이 컴퓨터에 있으면 공유 폴더 경로는 읽기·쓰기 모두 거절(접속하지 않는다).
        assert!(given(&root, r"\\127.0.0.1\c$\x.rs").unwrap_err().contains("공유 폴더"));
        assert!(given(&root, "//host/share/x.rs").is_err());
        assert!(given(&root, r"\\?\UNC\host\share\x.rs").is_err());
        assert!(guard_read(&root, r"\\host\share\x.rs").is_err());
        // 긴 경로 표기의 드라이브 경로는 된다.
        assert!(given(&root, &root.join("src").join("main.rs").to_string_lossy()).is_ok());
        // 프로젝트가 공유 폴더에 있으면 같은 공유 안은 된다.
        assert!(given(Path::new(r"\\?\UNC\host\share\proj"), r"\\host\share\proj\src\main.rs").is_ok());
        assert!(given(Path::new(r"\\?\UNC\host\share\proj"), r"\\other\share\x.rs").is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn 지워진_파일은_자동_저장이_다시_만들지_않는다() {
        let root = scratch("deleted");
        let file = root.join("src").join("main.rs");
        let (r, path) = (root.to_string_lossy().into_owned(), file.to_string_lossy().into_owned());
        let seen = stamp_of(&file).unwrap();
        fs::remove_file(&file).unwrap();
        let write = |expected| tauri::async_runtime::block_on(rust_file_write(r.clone(), path.clone(), "fn main() {}\n".into(), "UTF-8".into(), "LF".into(), expected));
        assert!(write(Some(seen)).unwrap_err().starts_with(DELETED_ON_DISK));
        assert!(!file.exists());
        // 사용자가 "다시 만들기"를 고르면(표 없이) 만든다.
        assert!(write(None).unwrap().is_some());
        assert_eq!(fs::read_to_string(&file).unwrap(), "fn main() {}\n");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn 대소문자만_바꾸는_이름_바꾸기() {
        let root = scratch("case");
        let s = |p: &Path| p.to_string_lossy().into_owned();
        let r = s(&root);
        let from = root.join("src").join("main.rs");
        fs::write(root.join("src").join("other.rs"), "// other\n").unwrap();
        // 같은 파일의 대소문자만 바꾼다.
        run(rust_rename(r.clone(), s(&from), s(&root.join("src").join("Main.rs")))).unwrap();
        let names: Vec<String> = fs::read_dir(root.join("src")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert!(names.contains(&"Main.rs".to_string()), "{names:?}");
        assert!(!names.contains(&"main.rs".to_string()));
        assert!(same_entry(&root.join("src").join("main.rs"), &root.join("src").join("MAIN.RS")));
        assert!(!same_entry(&root.join("src").join("main.rs"), &root.join("src").join("other.rs")));
        // 다른 파일로 바꾸는 것은 이미 있으면 거절(덮어쓰지 않는다).
        assert!(run(rust_rename(r.clone(), s(&root.join("src").join("Main.rs")), s(&root.join("src").join("other.rs")))).is_err());
        assert_eq!(fs::read_to_string(root.join("src").join("other.rs")).unwrap(), "// other\n");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn 위쪽_폴더의_cargo_설정을_찾는다() {
        let top = scratch("upper");
        let project = top.join("a").join("b").join("proj");
        fs::create_dir_all(&project).unwrap();
        // 위쪽에 아무것도 없으면(scratch의 위쪽인 임시 폴더에 우연히 있는 것은 빼고 본다) 이 시험 폴더에서는 찾지 않는다.
        let within_top = |found: Vec<PathBuf>| found.into_iter().filter(|dir| core::within(&top, dir)).collect::<Vec<_>>();
        assert!(within_top(upper_settings(&project, None)).is_empty());
        // 작업 공간의 Cargo.toml, .cargo\config.toml, rust-toolchain.toml
        fs::write(top.join("Cargo.toml"), "[workspace]\n").unwrap();
        fs::create_dir_all(top.join("a").join(".cargo")).unwrap();
        fs::write(top.join("a").join(".cargo").join("config.toml"), "[build]\n").unwrap();
        fs::write(top.join("a").join("b").join("rust-toolchain"), "stable\n").unwrap();
        let found = within_top(upper_settings(&project, None));
        assert_eq!(found, vec![top.join("a").join("b"), top.join("a"), top.clone()]);
        // 사용자의 Cargo 폴더(CARGO_HOME)의 config는 세지 않는다.
        let found = within_top(upper_settings(&project, Some(&top.join("a").join(".cargo"))));
        assert_eq!(found, vec![top.join("a").join("b"), top.clone()]);
        // 자기 폴더의 것은 위쪽이 아니다.
        fs::write(project.join("rust-toolchain.toml"), "").unwrap();
        assert_eq!(within_top(upper_settings(&project, None)).len(), 3);
        let _ = fs::remove_dir_all(&top);
    }
}
