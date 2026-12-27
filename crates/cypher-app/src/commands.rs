//! 화면에서 부르는 명령: 설정, 세션 관리, 링크 처리.

use crate::AppState;
use serde::Serialize;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Emitter, Manager, State};
use cypher_core::config::Config;
use cypher_core::links::{self, LinkSpan, Target};
use cypher_pty::{PtySession, SpawnOptions};
use crate::terms::{Log, Term};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// PowerShell이 프롬프트를 그릴 때마다 현재 폴더를 알려 주게 한다(OSC 9;9).
/// 상대경로 링크의 기준 폴더가 `cd`를 따라가는 데 쓴다. 큰따옴표를 쓰지 않는다.
const POWERSHELL_CWD_HOOK: &str = "$global:__cypherPrompt = $function:prompt; \
function global:prompt { \
$l = $executionContext.SessionState.Path.CurrentLocation; \
if ($l.Provider.Name -eq 'FileSystem') { \
[Console]::Write(([string][char]27) + ']9;9;' + $l.ProviderPath + ([string][char]7)) }; \
& $global:__cypherPrompt }";

#[derive(Clone, Serialize)]
pub(crate) struct ExitPayload {
    pub(crate) id: u32,
    pub(crate) code: Option<u32>,
}

/// SSH 세션의 셸이 열렸다(`session-ready`). 화면은 창 위쪽의 탭에 사용자 이름을 보이고, 복제가 같은 연결을 쓰는지 안다.
#[derive(Clone, Serialize)]
struct ReadyPayload {
    id: u32,
    /// 로그인한 사용자 이름. ssh.exe가 묻는 사용자 이름은 앱이 모른다(그때는 None).
    user: Option<String>,
    /// 내장 SSH로 접속했는지(참이면 연결 복제가 다시 인증하지 않는다).
    builtin: bool,
}

/// 출력 기록을 적지 못해 멈췄다(`session-log-failed`).
#[derive(Clone, Serialize)]
struct LogFailedPayload {
    id: u32,
    path: String,
    error: String,
}

#[derive(Serialize)]
pub struct ConfigPayload {
    config: Config,
    /// 설정 파일을 읽지 못했을 때의 설명(이때는 기본값으로 동작한다).
    error: Option<String>,
    path: String,
    /// 세션이 붙는 가상 터미널(ConPTY)이 어떤 것인지. 화면의 터미널이 글자 칸 수와 크기 변경을 거기에 맞춘다.
    pty: PtyInfo,
}

#[derive(Serialize)]
pub struct PtyInfo {
    /// Windows 빌드 번호(예: 26200). 알 수 없으면 0.
    build: u32,
    /// 실행 파일 옆에 둔 ConPTY(`conpty.dll`)를 쓰는지. 없으면 Windows에 내장된 것을 쓴다.
    bundled: bool,
}

fn pty_info() -> PtyInfo {
    let build = sysinfo::System::kernel_version().and_then(|text| text.trim().parse().ok()).unwrap_or(0);
    let bundled = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join("conpty.dll").is_file())).unwrap_or(false);
    PtyInfo { build, bundled }
}

#[tauri::command]
pub fn app_config(state: State<'_, AppState>) -> ConfigPayload {
    ConfigPayload {
        config: state.config.clone(),
        error: state.config_error.clone(),
        path: state.config_path.to_string_lossy().into_owned(),
        pty: pty_info(),
    }
}

/// 설정 파일을 메모장으로 연다.
#[tauri::command]
pub fn open_config(state: State<'_, AppState>) -> Result<(), String> {
    Command::new("notepad.exe").arg(&state.config_path).spawn().map(drop).map_err(|e| e.to_string())
}

/// Claude Code의 사용자 공통 파일(`~/.claude` 아래)을 메모장으로 연다.
/// `which`: "settings"(settings.json) 또는 "memory"(CLAUDE.md). 정해진 두 파일만 연다.
#[tauri::command]
pub fn open_claude_file(which: String) -> Result<String, String> {
    let name = match which.as_str() {
        "settings" => "settings.json",
        "memory" => "CLAUDE.md",
        _ => return Err("열 수 없는 파일입니다".into()),
    };
    let path = crate::extras::claude_home().ok_or("Claude 설정 폴더를 찾지 못했습니다")?.join(name);
    Command::new("notepad.exe").arg(&path).spawn().map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().into_owned())
}

/// 사용자의 것을 두는 폴더들(메모·마인드맵·ERD·할 일·이미지). 같은 워크스페이스의 Claude 세션에 파일 경로를 알려 줄 때 쓴다.
#[tauri::command]
pub fn store_dirs() -> serde_json::Value {
    let dir = |name: &str| crate::user_dir().join(name).to_string_lossy().into_owned();
    serde_json::json!({ "memos": dir("memos"), "mindmaps": dir("mindmaps"), "erds": dir("erds"), "todos": dir("todos"), "images": dir("images") })
}

/// 본창 화면 전체의 배율(화면 글자 크기 설정). 사이트 항목의 웹 페이지에는 영향이 없다.
#[tauri::command]
pub fn ui_zoom(app: AppHandle, factor: f64) -> Result<(), String> {
    let webview = app.get_webview("main").ok_or("메인 창을 찾지 못했습니다")?;
    webview.set_zoom(factor.clamp(0.5, 3.0)).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn home_dir() -> String {
    std::env::var("USERPROFILE").unwrap_or_else(|_| "C:\\".into())
}

/// 사이드바의 루트(워크스페이스에 넣지 않은 세션·항목)가 시작하는 폴더. 설정의 `[session] root_folder`, 비어 있으면 사용자 폴더의 `Cypher`.
/// AppData에 두지 않는 까닭: Claude 세션이 만든 파일이 여기에 쌓이므로 사용자가 탐색기에서 찾을 수 있어야 한다.
/// 사용자 폴더를 그대로 쓰지 않는 까닭: Claude 세션이 다루는 범위가 너무 넓어진다. `create`면 없을 때 만든다.
#[tauri::command(async)]
pub fn root_folder(state: State<'_, AppState>, create: bool) -> Result<String, String> {
    let dir = root_folder_of(&state.config.session.root_folder, &home_dir())?;
    if create {
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    Ok(dir.to_string_lossy().into_owned())
}

fn root_folder_of(given: &str, home: &str) -> Result<PathBuf, String> {
    let given = given.trim().replace('/', "\\");
    if given.is_empty() {
        return Ok(PathBuf::from(home).join("Cypher"));
    }
    let dir = PathBuf::from(&given);
    if dir.is_absolute() { Ok(dir) } else { Err(format!("설정의 root_folder는 전체 경로여야 합니다: {given}")) }
}

/// 시작하자마자 열 세션. 환경 변수 `CYPHER_AUTOSTART=<프로필>`이 있으면
/// 실행 위치 폴더에서 그 프로필을 연다(바로가기·시험용).
#[tauri::command]
pub fn autostart(state: State<'_, AppState>) -> Option<(String, String)> {
    let profile = std::env::var("CYPHER_AUTOSTART").ok().filter(|p| state.config.profile(p).is_some())?;
    let cwd = std::env::current_dir().ok()?;
    Some((profile, cwd.to_string_lossy().into_owned()))
}

/// Windows 알림을 띄우고 작업 표시줄 아이콘을 깜빡인다.
/// 화면 쪽에서 창이 뒤에 있을 때만 부른다.
#[tauri::command]
pub fn notify(app: AppHandle, title: String, body: String) {
    use tauri_plugin_notification::NotificationExt;
    let _ = app.notification().builder().title(title).body(body).show();
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.request_user_attention(Some(tauri::UserAttentionType::Informational));
    }
}

#[tauri::command]
pub async fn pick_folder(start: Option<String>, title: Option<String>) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || {
        let title = title.unwrap_or_else(|| "세션을 시작할 폴더".into());
        let mut dialog = rfd::FileDialog::new().set_title(title);
        if let Some(dir) = start.filter(|d| Path::new(d).is_dir()) {
            dialog = dialog.set_directory(dir);
        }
        dialog.pick_folder().map(|p| p.to_string_lossy().into_owned())
    })
    .await
    .ok()
    .flatten()
}

/// 명령 항목에서 실행할 파일(스크립트·실행 파일)을 고른다. 취소하면 None. 고른 파일은 화면이 명령 칸에 채울 뿐 여기서 실행하지 않는다.
#[tauri::command]
pub async fn run_pick(start: Option<String>) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut dialog = rfd::FileDialog::new()
            .set_title("실행할 파일")
            .add_filter("스크립트·실행 파일", &["ps1", "bat", "cmd", "exe", "py", "js", "ts", "sh"])
            .add_filter("모든 파일", &["*"]);
        if let Some(dir) = start.filter(|d| Path::new(d).is_dir()) {
            dialog = dialog.set_directory(dir);
        }
        dialog.pick_file().map(|p| p.to_string_lossy().into_owned())
    })
    .await
    .ok()
    .flatten()
}

/// 주어진 시간(밀리초, 길어야 60초)이 지나면 돌아온다. 화면이 타이머·알람을 제때 울리는 데 쓴다: 창이 가려지거나 내려가 있으면
/// 브라우저가 화면의 타이머를 늦추는데(오래 가려져 있으면 1분에 한 번), 앱이 대신 기다렸다가 알려 주면 늦지 않는다.
#[tauri::command]
pub async fn wake_after(ms: u64) {
    let wait = std::time::Duration::from_millis(ms.min(60_000));
    let _ = tauri::async_runtime::spawn_blocking(move || std::thread::sleep(wait)).await;
}

/// 사용자의 SSH 폴더(`~\.ssh`).
fn ssh_dir() -> PathBuf {
    PathBuf::from(home_dir()).join(".ssh")
}

/// 사용자의 `~/.ssh/config`에 적어 둔 호스트들. SSH 접속 창이 고를 수 있게 보여 준다. 파일이 없으면 빈 목록.
#[tauri::command]
pub async fn ssh_hosts() -> Vec<cypher_core::ssh::ConfigHost> {
    std::fs::read(ssh_dir().join("config"))
        .map(|bytes| cypher_core::ssh::config_hosts(&String::from_utf8_lossy(&bytes)))
        .unwrap_or_default()
}

/// Claude 세션 ID(UUID) 모양인지. 명령 인자로 넘기기 전에 확인한다.
fn is_session_id(s: &str) -> bool {
    s.len() == 36 && s.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// 워크트리 이름으로 쓸 수 있는지(영문·숫자·`.`·`_`·`-`, 옵션처럼 보이지 않을 것).
fn is_worktree_name(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && !s.starts_with(['-', '.'])
        && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// PowerShell이 다른 프로그램과 글자를 주고받을 때 UTF-8을 쓰게 한다(받는 쪽·보내는 쪽 모두).
/// Windows PowerShell의 기본값은 시스템 코드 페이지(한국어 Windows는 CP949)라, UTF-8로 출력하는 프로그램의
/// 한글이 깨지고 `|`로 넘기는 글이 깨진다. 큰따옴표를 쓰지 않는다.
const POWERSHELL_UTF8: &str = "[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false; $OutputEncoding = [Console]::OutputEncoding; ";

/// 인자 없이 띄우는 cmd인지(코드 페이지를 UTF-8로 바꿔도 되는지).
fn is_plain_cmd(program: &str, args: &[String]) -> bool {
    let name = Path::new(program).file_stem().map(|s| s.to_string_lossy().to_ascii_lowercase());
    name.as_deref() == Some("cmd") && args.is_empty()
}

/// 인자 없이 띄우는 PowerShell인지(현재 폴더 알림을 심어도 되는지).
fn wants_powershell_hook(program: &str, args: &[String]) -> bool {
    let name = Path::new(program).file_stem().map(|s| s.to_string_lossy().to_ascii_lowercase());
    matches!(name.as_deref(), Some("powershell" | "pwsh"))
        && !args.iter().any(|a| {
            let a = a.to_ascii_lowercase();
            ["-c", "-command", "-file", "-f", "-encodedcommand", "-noexit"].contains(&a.as_str())
        })
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn session_create(
    app: AppHandle,
    state: State<'_, AppState>,
    profile: String,
    cwd: String,
    cols: u16,
    rows: u16,
    resume: Option<String>,
    worktree: Option<String>,
    command: Option<String>,
    ssh: Option<cypher_core::ssh::SshTarget>,
    clone_of: Option<u32>,
    group: Option<String>,
    password: Option<String>,
    on_output: Channel<InvokeResponseBody>,
) -> Result<u32, String> {
    // SSH 접속 창에 저장하지 않고 적은 비밀번호(이번 접속에 한 번만 쓴다). 받은 글은 바로 지울 수 있게 감싼다.
    let password = password.filter(|p| !p.is_empty()).map(zeroize::Zeroizing::new);
    let profile = state.config.profile(&profile).ok_or("알 수 없는 프로필입니다")?;
    // SSH 세션: 앱의 기본 `ssh` 프로필. 사용자가 설정 파일에서 같은 번호로 인자까지 적어 둔 프로필(예전부터 쓰던 것)은
    // 그 인자대로 띄우는 보통 프로필로 둔다(접속할 곳을 덧붙이면 그것이 원격 명령으로 실행된다).
    let is_ssh = profile.id == cypher_core::profile::SSH_PROFILE && profile.args.is_empty();
    let mut cwd = PathBuf::from(cwd);
    if !cwd.is_dir() {
        // 내장 SSH는 이 컴퓨터의 폴더를 쓰지 않는다: 워크스페이스 폴더가 없어졌거나 아직 연결되지 않은 네트워크 드라이브여도
        // 접속은 되게 사용자 폴더에서 띄운다(ssh.exe로 띄울 때도 그것으로 충분하다).
        if !is_ssh {
            return Err(format!("폴더가 없습니다: {}", cwd.display()));
        }
        cwd = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\"));
    }
    // 출력 기록: 출력이 화면으로 가는 길에서 함께 받는다(기록을 켜기 전에는 아무것도 하지 않는다).
    let log = Log::default();

    // 내장 SSH: 이 앱이 직접 접속한다. 다루지 못하는 접속(~/.ssh/config의 ProxyJump 등)이면 아래에서 OpenSSH(ssh.exe)로 띄운다.
    // 화면은 주소·포트와 저장한 사용자 이름을 넘긴다. 저장한 비밀번호는 화면을 거치지 않고 여기서 금고 파일에서 꺼낸다
    // (주소·포트·사용자 이름이 저장한 것과 같을 때만). 모르는 것은 어느 쪽이든 세션 화면에서 묻는다.
    let ssh_env = is_ssh.then(|| crate::sshc::SshEnv::system(state.config.ssh.keepalive));
    if let Some(env) = ssh_env.clone() {
        let target = ssh.as_ref().ok_or("접속할 주소가 없습니다. 워크스페이스 이름 줄의 + → \"+ SSH 세션\"으로 접속하세요.")?;
        cypher_core::ssh::ssh_args(target)?; // 접속할 곳이 올바른지(빈칸·옵션이 끼어들지 않았는지)
        let why = crate::sshc::unsupported(target, &env);
        if state.config.ssh.builtin() && why.is_none() {
            // 이 세션이 든 워크스페이스: 연결은 같은 워크스페이스의 세션끼리만 같이 쓴다(다른 워크스페이스면 새로 접속한다).
            let scope = group.unwrap_or_default();
            // 연결 복제: 그 세션의 연결이 살아 있으면 채널만 하나 더 연다(다시 인증하지 않는다).
            let share = clone_of.and_then(|other| session(&state, other).ok()).and_then(|term| term.connection());
            // 저장한 계정의 비밀번호: 사용자 이름을 넘겨받았을 때만 찾는다. 연결 복제는 다시 인증하지 않지만,
            // 나눠 쓰려던 연결이 끊겨 있으면 새로 접속하므로 함께 넘긴다.
            let saved = match target.given_user() {
                Some(user) => password.or_else(|| crate::ssh_vault::password_for(&crate::ssh_vault::vault_path(), &target.target, target.port.unwrap_or(0), user)),
                _ => None,
            };
            let id = state.next_id.fetch_add(1, Ordering::Relaxed);
            let (tee, exit_log, exit_app, ready_app) = (log.clone(), log.clone(), app.clone(), app.clone());
            // 등록이 끝나기 전에 종료 알림이 먼저 지우려 들지 않도록 잠근 채로 띄운다.
            let mut sessions = state.sessions.lock().unwrap();
            let term = crate::sshc::SshTerm::start(
                target.clone(),
                env,
                share,
                scope,
                saved,
                (cols, rows),
                move |bytes| {
                    tee.feed(bytes);
                    let _ = on_output.send(InvokeResponseBody::Raw(bytes.to_vec()));
                },
                move |user: &str| {
                    // 로그인을 마치고 셸이 열렸다: 화면은 이제 이 세션을 동시 입력에 넣고, 탭에 사용자 이름을 보인다.
                    let _ = ready_app.emit("session-ready", ReadyPayload { id, user: Some(user.to_string()), builtin: true });
                },
                move |code| {
                    // 표에서 먼저 빼야 그사이 기록을 새로 시작하지 못한다.
                    exit_app.state::<AppState>().sessions.lock().unwrap().remove(&id);
                    exit_log.close();
                    let _ = exit_app.emit("session-exit", ExitPayload { id, code });
                },
            );
            sessions.insert(id, Arc::new(Term::ssh(term, log)));
            return Ok(id);
        }
        if let (true, Some(why)) = (state.config.ssh.builtin(), why) {
            let note = format!("\x1b[90m[내장 SSH가 지원하지 않는 설정({why})이 있어 OpenSSH(ssh.exe)로 접속합니다]\x1b[0m\r\n");
            let _ = on_output.send(InvokeResponseBody::Raw(note.into_bytes()));
        }
    }

    // Claude 프로필은 사용자가 설정 → "Claude 실행 명령…"에 적어 둔 명령으로 띄운다(없으면 프로필의 것).
    let custom = command.as_deref().map(str::trim).filter(|text| profile.claude && !text.is_empty());
    let (mut program, mut args) = match custom {
        Some(text) => {
            let (program, args) = cypher_core::profile::split_command(text)
                .ok_or("Claude 실행 명령을 읽지 못했습니다(따옴표가 닫히지 않았거나 비어 있습니다). 설정 → Claude 실행 명령에서 수정하세요.")?;
            // 프로그램 자리의 `%USERPROFILE%`·`~`를 풀고, 빈칸이 든 경로를 따옴표 없이 적었으면 실제로 있는 파일까지 이어 붙인다.
            // (확장자를 빼고 적은 경로는 실행할 때 확장자를 붙여 찾으므로, 여기서도 그렇게 있는지 본다.)
            let exists = |path: &str| {
                let path = Path::new(path);
                let path = if path.is_absolute() { path.to_path_buf() } else { cwd.join(path) };
                path.is_file() || ["exe", "cmd", "bat", "com", "ps1"].iter().any(|ext| PathBuf::from(format!("{}.{ext}", path.display())).is_file())
            };
            cypher_core::profile::locate_program(program, args, |name| std::env::var(name).ok(), exists)
        }
        None => (profile.program.clone(), profile.args.clone()),
    };
    // 사용자가 적어 준 실행 명령의 프로그램을 파일로 찾지 못하면 PowerShell의 명령(프로필에 만들어 둔 별칭·함수)으로 실행해 본다.
    // 기본 명령(claude)은 지금까지처럼 찾지 못하면 "실행하지 못했습니다"로 알린다.
    let shell_fallback = custom.is_some();
    // SSH 세션(ssh.exe로 접속): 접속할 곳을 ssh의 인자로 붙인다(프로필에 적어 둔 인자 뒤에).
    // 사용자 이름을 모르면(~/.ssh/config에 User가 없으면) ssh를 띄우기 전에 세션 화면에서 묻는다(PowerShell의 Read-Host).
    if let Some(env) = &ssh_env {
        let target = ssh.as_ref().ok_or("접속할 주소가 없습니다. 워크스페이스 이름 줄의 + → \"+ SSH 세션\"으로 접속하세요.")?;
        args.extend(cypher_core::ssh::ssh_args(target)?);
        if crate::sshc::login_user(target, env).is_none() {
            let script = cypher_core::ssh::login_script(&program, &args);
            program = "powershell.exe".into();
            args = vec!["-NoLogo".into(), "-NoProfile".into(), "-EncodedCommand".into(), cypher_core::ssh::encoded_command(&script)];
        }
    }

    let id = state.next_id.fetch_add(1, Ordering::Relaxed);
    let mut path_first: Option<PathBuf> = None;
    let mut env: Vec<(String, String)> = vec![
        ("TERM_PROGRAM".into(), "cypher".into()),
        ("COLORTERM".into(), "truecolor".into()),
    ];
    // Claude Code에 붙일 것: Cypher 도구(MCP) 설정 파일과, 상태줄·훅을 전달 프로그램으로 돌리는 설정 파일.
    // 전달 프로그램이 앱을 찾는 데 쓰는 값은 환경 변수로 넘긴다. 설정 파일을 만들지 못했으면 None.
    let attach = |env: &mut Vec<(String, String)>| -> Option<(PathBuf, Option<PathBuf>)> {
        let bridge = state.bridge.as_ref()?;
        // 이 폴더에서 원래 쓰였을 상태줄(HUD)이 있으면 전달 프로그램이 이어서 실행하게 알려 준다.
        let original = crate::claude::original_status_line(&cwd);
        let watch_files = state.config.session.show_created != "off";
        let activity = state.config.session.activity;
        let settings = crate::claude::write_settings(bridge, id, original.as_ref(), watch_files, activity)?;
        env.push(("CYPHER_PORT".into(), state.status_port.to_string()));
        env.push(("CYPHER_TOKEN".into(), state.token.clone()));
        env.push(("CYPHER_SESSION".into(), id.to_string()));
        if let Some(original) = original {
            env.push(("CYPHER_STATUSLINE".into(), original.command));
        }
        // Cypher 도구(같은 워크스페이스의 브라우저 조작, 항목 보기 등)를 이 세션에 연결한다.
        let mcp = state.mcp.then(|| crate::write_mcp_config(state.status_port, &state.token, id)).flatten();
        Some((settings, mcp))
    };
    // 이 세션에 붙인 설정 파일들(claude-settings-…·mcp-…). 세션이 끝나면 지운다: 앱을 켤 때만 치우면
    // 며칠씩 띄워 둔 창에서 세션을 열고 닫을 때마다 쌓인다.
    let mut made: Vec<PathBuf> = Vec::new();
    if profile.claude {
        if let Some(session) = resume {
            if !is_session_id(&session) {
                return Err("이어 갈 세션 번호가 올바르지 않습니다".into());
            }
            // 이전 대화를 그대로 잇는다. `--continue`와 겹치지 않게 한다.
            args.retain(|a| a != "--continue" && a != "-c");
            args.push("--resume".into());
            args.push(session);
        } else if let Some(name) = worktree {
            if !is_worktree_name(&name) {
                return Err("워크트리 이름은 영문·숫자·`.`·`_`·`-`만 쓸 수 있습니다".into());
            }
            args.push("--worktree".into());
            args.push(name);
        }
        env.push(("FORCE_HYPERLINK".into(), "1".into()));
        match attach(&mut env) {
            Some((settings, mcp)) => {
                if let Some(mcp) = mcp {
                    args.push("--mcp-config".into());
                    args.push(mcp.to_string_lossy().into_owned());
                    made.push(mcp);
                }
                args.push("--settings".into());
                args.push(settings.to_string_lossy().into_owned());
                made.push(settings);
            }
            // 전달 프로그램이 없어도 Cypher 도구는 붙일 수 있으면 붙인다(전달 프로그램이 없으면 설정 파일도 만들어지지 않는다).
            None => {
                if let Some(mcp) = state.mcp.then(|| crate::write_mcp_config(state.status_port, &state.token, id)).flatten() {
                    args.push("--mcp-config".into());
                    args.push(mcp.to_string_lossy().into_owned());
                    made.push(mcp);
                }
            }
        }
    } else if !is_ssh {
        if wants_powershell_hook(&program, &args) {
            // Claude 세션이 아닌 셸에서만 UTF-8을 기본으로 맞춘다(Claude Code는 스스로 UTF-8로 주고받는다).
            let utf8 = if state.config.session.utf8 { POWERSHELL_UTF8 } else { "" };
            args.extend(["-NoExit".into(), "-Command".into(), format!("{utf8}{POWERSHELL_CWD_HOOK}")]);
        } else if state.config.session.utf8 && is_plain_cmd(&program, &args) {
            args.extend(["/K".into(), "chcp 65001 >nul".into()]);
        }
        // 이 셸에서 사용자가 직접 띄우는 Claude Code에도 상태줄·훅·Cypher 도구를 붙인다(`[session] claude_in_shell`).
        // PATH 맨 앞에 끼움 프로그램(`claude.exe`)의 폴더를 넣고, 그 프로그램이 붙일 파일의 경로를 환경 변수로 넘긴다.
        if state.config.session.claude_in_shell {
            if let Some(shim) = &state.shim {
                if let Some((settings, mcp)) = attach(&mut env) {
                    env.push(("CYPHER_CLAUDE_SETTINGS".into(), settings.to_string_lossy().into_owned()));
                    made.push(settings);
                    if let Some(mcp) = mcp {
                        env.push(("CYPHER_CLAUDE_MCP".into(), mcp.to_string_lossy().into_owned()));
                        made.push(mcp);
                    }
                    path_first = Some(shim.clone());
                }
            }
        }
    }

    let options = SpawnOptions {
        path_first,
        shell_fallback,
        program,
        args,
        cwd,
        env,
        // Cypher 자체가 Claude Code 안에서 실행됐을 때 그 흔적이 새 세션에 넘어가지 않게 한다.
        env_remove: vec![
            "CLAUDECODE".into(),
            "CLAUDE_CODE_ENTRYPOINT".into(),
            "CLAUDE_CODE_CHILD_SESSION".into(), // 남아 있으면 새 세션의 대화 기록 저장이 꺼진다.
        ],
        cols,
        rows,
    };

    // 등록이 끝나기 전에 종료 알림이 먼저 지우려 들지 않도록 잠근 채로 띄운다.
    let mut sessions = state.sessions.lock().unwrap();
    let (tee, exit_log, exit_app) = (log.clone(), log.clone(), app.clone());
    let session = PtySession::spawn(
        options,
        move |bytes| {
            tee.feed(bytes);
            let _ = on_output.send(InvokeResponseBody::Raw(bytes.to_vec()));
        },
        move |code| {
            // 표에서 먼저 빼야 그사이 기록을 새로 시작하지 못한다.
            exit_app.state::<AppState>().sessions.lock().unwrap().remove(&id);
            exit_log.close();
            // 끝난 세션의 설정 파일은 다시 읽히지 않는다.
            for path in &made {
                let _ = std::fs::remove_file(path);
            }
            let _ = exit_app.emit("session-exit", ExitPayload { id, code });
        },
    )
    .map_err(|e| format!("{e:#}"))?;
    sessions.insert(id, Arc::new(Term::pty(session, log)));
    // ssh.exe로 띄운 SSH 세션은 로그인을 마쳤는지 알 수 없다: 예전처럼 바로 동시 입력에 넣는다.
    // 사용자 이름은 ~/.ssh/config에 적혀 있을 때만 안다(아니면 ssh를 띄우기 전에 PowerShell이 묻는데, 그 답은 앱이 모른다).
    if is_ssh {
        let user = ssh.as_ref().zip(ssh_env.as_ref()).and_then(|(target, env)| crate::sshc::login_user(target, env));
        let _ = app.emit("session-ready", ReadyPayload { id, user, builtin: false });
    }
    Ok(id)
}

/// 명령 항목이 받는 명령 한 줄의 길이(글자 수).
const MAX_RUN_COMMAND: usize = 8000;

/// 명령 항목의 명령 한 줄을 PowerShell에 넘길 글로 만든다. 명령이 실패했으면 그 종료 코드로 끝나게 한다
/// (그냥 두면 PowerShell은 실패를 모두 1로 뭉갠다). 명령 끝의 주석이 뒷부분을 삼키지 않게 줄을 바꿔 붙인다.
pub(crate) fn run_script(command: &str, utf8: bool) -> String {
    let utf8 = if utf8 { POWERSHELL_UTF8 } else { "" };
    format!("{utf8}{command}\n; if (-not $?) {{ if ($LASTEXITCODE) {{ exit $LASTEXITCODE }}; exit 1 }}")
}

/// 로컬 LLM의 명령을 돌릴 PowerShell: Windows에 든 것을 전체 경로로 부른다(작업 폴더에 놓인 같은 이름의 프로그램이 끼어들지 못하게).
pub(crate) fn plain_shell() -> PathBuf {
    let system = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    system.join(r"System32\WindowsPowerShell\v1.0\powershell.exe")
}

/// 명령 항목을 돌릴 PowerShell: 설정의 `powershell` 프로필이 PowerShell(powershell·pwsh)이면 그 프로그램, 아니면 Windows PowerShell.
fn run_shell(config: &Config) -> String {
    config
        .profile("powershell")
        .map(|profile| profile.program.clone())
        .filter(|program| {
            let name = Path::new(program).file_stem().map(|s| s.to_string_lossy().to_ascii_lowercase());
            matches!(name.as_deref(), Some("powershell" | "pwsh"))
        })
        .unwrap_or_else(|| "powershell.exe".into())
}

/// 명령 항목: 명령 한 줄을 그 폴더에서 PowerShell로 실행한다. 끝나면 세션과 같이 `session-exit`로 종료 코드를 알린다.
/// 입력·크기 조절·멈춤은 세션의 명령(`session_write`, `session_resize`, `session_close`)을 그대로 쓴다.
/// 세션이 아니므로 Claude Code에 붙이는 것(상태줄·훅·Cypher 도구, 끼움 프로그램)은 넣지 않는다.
#[tauri::command]
pub fn run_start(
    app: AppHandle,
    state: State<'_, AppState>,
    cwd: String,
    command: String,
    cols: u16,
    rows: u16,
    on_output: Channel<InvokeResponseBody>,
) -> Result<u32, String> {
    let command = command.trim();
    if command.is_empty() {
        return Err("실행할 명령이 비어 있습니다".into());
    }
    if command.chars().count() > MAX_RUN_COMMAND || command.contains('\0') {
        return Err(format!("명령이 너무 깁니다({MAX_RUN_COMMAND}자까지). 스크립트 파일로 만들어 그 파일을 실행하세요."));
    }
    let cwd = PathBuf::from(cwd);
    if !cwd.is_dir() {
        return Err(format!("폴더가 없습니다: {}", cwd.display()));
    }
    let id = state.next_id.fetch_add(1, Ordering::Relaxed);
    let options = SpawnOptions {
        path_first: None,
        shell_fallback: false,
        program: run_shell(&state.config),
        args: vec!["-NoLogo".into(), "-Command".into(), run_script(command, state.config.session.utf8)],
        cwd,
        env: vec![("TERM_PROGRAM".into(), "cypher".into()), ("COLORTERM".into(), "truecolor".into())],
        env_remove: vec!["CLAUDECODE".into(), "CLAUDE_CODE_ENTRYPOINT".into(), "CLAUDE_CODE_CHILD_SESSION".into()],
        cols,
        rows,
    };
    // 등록이 끝나기 전에 종료 알림이 먼저 지우려 들지 않도록 잠근 채로 띄운다.
    let mut sessions = state.sessions.lock().unwrap();
    let exit_app = app.clone();
    let session = PtySession::spawn(
        options,
        move |bytes| {
            let _ = on_output.send(InvokeResponseBody::Raw(bytes.to_vec()));
        },
        move |code| {
            exit_app.state::<AppState>().sessions.lock().unwrap().remove(&id);
            let _ = exit_app.emit("session-exit", ExitPayload { id, code });
        },
    )
    .map_err(|e| format!("{e:#}"))?;
    sessions.insert(id, Arc::new(Term::pty(session, Log::default())));
    Ok(id)
}

fn session(state: &State<'_, AppState>, id: u32) -> Result<Arc<Term>, String> {
    state.sessions.lock().unwrap().get(&id).cloned().ok_or_else(|| "종료된 세션입니다".to_string())
}

/// 창 스레드에서 하지 않는다: 세션이 입력을 받지 못하는 동안(출력이 밀려 읽기를 멈춰 둔 사이의 큰 붙여넣기)에는
/// 쓰기가 막히는데, 창 스레드가 막히면 읽기를 다시 시작하라는 명령(`session_pause`)도 처리하지 못해 서로 기다리게 된다.
/// 화면은 한 번에 하나씩 보내고 끝나기를 기다리므로 입력 순서는 그대로다.
/// 막히는 쓰기는 tokio 작업 스레드가 아니라 막혀도 되는 스레드에서 한다: 작업 스레드가 모두 막히면 `session_pause` 같은
/// 다른 비동기 명령을 돌릴 스레드가 없다(동시 입력으로 여러 세션에 큰 글을 붙인 경우).
#[tauri::command]
pub async fn session_write(state: State<'_, AppState>, id: u32, data: String) -> Result<(), String> {
    let term = session(&state, id)?;
    tauri::async_runtime::spawn_blocking(move || term.write(data.as_bytes())).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn session_resize(state: State<'_, AppState>, id: u32, cols: u16, rows: u16) -> Result<(), String> {
    session(&state, id)?.resize(cols, rows)
}

/// 화면이 출력을 못 따라갈 때 읽기를 잠시 멈춘다.
#[tauri::command(async)]
pub fn session_pause(state: State<'_, AppState>, id: u32, paused: bool) {
    if let Ok(s) = session(&state, id) {
        s.set_paused(paused);
    }
}

/// 화면이 세션·실행의 출력을 이만큼 받았다(ui/flow.js가 모아서 알린다). 받지 않은 것이 많이 쌓이면 더 읽지 않는다.
#[tauri::command(async)]
pub fn session_ack(state: State<'_, AppState>, id: u32, amount: u32) {
    if let Ok(s) = session(&state, id) {
        s.ack(amount as usize);
    }
}

/// SSH 세션이 든 워크스페이스가 바뀌었다(세션을 다른 워크스페이스로 옮김, 워크스페이스 이름 바꿈).
/// 연결은 같은 워크스페이스의 세션끼리만 같이 쓰므로, 그 세션이 쓰는 연결에 새 워크스페이스를 알린다.
#[tauri::command]
pub fn session_scope(state: State<'_, AppState>, id: u32, group: String) {
    if let Ok(s) = session(&state, id) {
        s.set_scope(&group);
    }
}

#[tauri::command]
pub fn session_close(state: State<'_, AppState>, id: u32) {
    if let Ok(s) = session(&state, id) {
        s.kill();
    }
}

/// 화면이 새로 떴다: 새 화면이 모르는 세션과 명령(화면이 죽기 전에 띄운 것)을 모두 끝낸다. 남겨 두면 보이지 않는 채 계속 돌고,
/// 다시 이어 간 Claude 세션은 같은 대화를 두 프로세스가 쓰게 된다. 앱을 처음 켤 때는 끝낼 것이 없다.
#[tauri::command(async)]
pub fn session_reset(state: State<'_, AppState>) -> usize {
    let orphans: Vec<Arc<Term>> = state.sessions.lock().unwrap().values().cloned().collect();
    for term in &orphans {
        term.kill();
    }
    orphans.len()
}

/// 세션 출력을 기록할 파일을 고른다(저장 창). 취소하면 None.
#[tauri::command]
pub async fn session_log_pick(name: String, start: Option<String>) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut dialog = rfd::FileDialog::new()
            .set_title("세션 출력을 기록할 파일")
            .set_file_name(name)
            .add_filter("기록 파일", &["log", "txt"])
            .add_filter("모든 파일", &["*"]);
        if let Some(dir) = start.filter(|d| Path::new(d).is_dir()) {
            dialog = dialog.set_directory(dir);
        }
        dialog.save_file().map(|p| p.to_string_lossy().into_owned())
    })
    .await
    .ok()
    .flatten()
}

/// 세션 출력을 그 파일에 기록하기 시작한다(그 뒤에 나오는 출력을 글자로 적는다). 기록하는 파일의 경로를 돌려준다.
/// 파일 열기는 작업 스레드에서 한다(느린 드라이브에서 창이 멈추지 않게). 적다가 실패하면 `session-log-failed`로 알린다.
#[tauri::command]
pub async fn session_log_start(app: AppHandle, state: State<'_, AppState>, id: u32, path: String, label: String) -> Result<String, String> {
    let term = session(&state, id)?;
    let path = PathBuf::from(path);
    if !path.is_absolute() {
        return Err("기록할 파일의 경로가 올바르지 않습니다".into());
    }
    let failed: crate::terms::LogFailed = Arc::new(move |file: &Path, why: &str| {
        let _ = app.emit("session-log-failed", LogFailedPayload { id, path: file.to_string_lossy().into_owned(), error: why.to_string() });
    });
    tauri::async_runtime::spawn_blocking(move || {
        term.log.start(&path, &label, failed).map_err(|e| format!("기록 파일을 열지 못했습니다({}): {e}", path.display()))?;
        Ok(path.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 세션 출력 기록을 멈춘다. 기록하던 파일의 경로(기록 중이 아니었거나 적다가 실패했으면 None).
#[tauri::command]
pub async fn session_log_stop(state: State<'_, AppState>, id: u32) -> Result<Option<String>, String> {
    let Ok(term) = session(&state, id) else { return Ok(None) };
    tauri::async_runtime::spawn_blocking(move || term.log.stop().map(|path| path.to_string_lossy().into_owned())).await.map_err(|e| e.to_string())
}

/// 한 줄에서 링크를 찾는다. 후보마다 파일이 있는지 보는데(막히는 호출), 느린 드라이브에서 창 스레드나 tokio 작업 스레드를
/// 붙잡지 않도록(붙잡으면 터미널 입력 `session_write`까지 멈춘다) 막혀도 되는 스레드에서 한다.
#[tauri::command]
pub async fn link_detect(text: String, cwd: String) -> Vec<LinkSpan> {
    tauri::async_runtime::spawn_blocking(move || links::detect(&text, Path::new(&cwd))).await.unwrap_or_default()
}

/// PATH에서 프로그램을 찾는다. 확장자가 없으면 PATHEXT 순서로 붙여 본다(`code` → `code.cmd`).
fn find_program(name: &str) -> Option<PathBuf> {
    let given = Path::new(name);
    if given.is_absolute() {
        return given.is_file().then(|| given.to_path_buf());
    }
    let exts: Vec<String> = if given.extension().is_some() {
        vec![String::new()]
    } else {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into())
            .split(';')
            .map(str::to_string)
            .collect()
    };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .flat_map(|dir| exts.iter().map(move |ext| dir.join(format!("{name}{ext}"))))
        .find(|candidate| candidate.is_file())
}

fn reveal(file: &Path) -> std::io::Result<()> {
    Command::new("explorer.exe").raw_arg(format!("/select,\"{}\"", file.display())).spawn().map(drop)
}

/// 파일을 "열기": 편집기 설정이 있으면 그 편집기로(줄·칸 포함), 없으면 연결 프로그램으로.
fn open_file(config: &Config, file: &Path, line: Option<u32>, col: Option<u32>) -> std::io::Result<()> {
    if let Some((program, args)) = links::editor_command(&config.link.editor, file, line, col) {
        let program = find_program(&program).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, format!("편집기를 찾지 못했습니다: {program}"))
        })?;
        return Command::new(program).args(args).creation_flags(CREATE_NO_WINDOW).spawn().map(drop);
    }
    open::that_detached(file)
}

/// 링크를 연다. 웹 주소는 브라우저, 폴더는 탐색기, 파일은 탐색기에서 선택해 보여 준다.
/// `open_file`이 참이면 파일을 열되, 실행될 수 있는 파일은 보여 주기만 한다.
#[tauri::command]
pub async fn link_open(
    app: AppHandle,
    target: String,
    cwd: String,
    open_file: bool,
    line: Option<u32>,
    col: Option<u32>,
) -> Result<(), String> {
    let state = app.state::<AppState>();
    let result = match links::classify(&target, Path::new(&cwd)) {
        None => return Err(format!("열 수 없는 대상입니다: {target}")),
        Some(Target::Url(url)) => open::that_detached(url),
        Some(Target::Dir(dir)) => Command::new("explorer.exe").arg(dir).spawn().map(drop),
        Some(Target::File(file)) if open_file && !links::is_launch_blocked(&file) => {
            self::open_file(&state.config, &file, line, col)
        }
        Some(Target::File(file)) => reveal(&file),
    };
    result.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 루트의_폴더를_정한다() {
        let home = "C:\\Users\\me";
        assert_eq!(root_folder_of("", home).unwrap(), PathBuf::from("C:\\Users\\me\\Cypher"));
        assert_eq!(root_folder_of("  D:/work/cypher ", home).unwrap(), PathBuf::from("D:\\work\\cypher"));
        // 상대 경로는 앱이 뜬 자리에 따라 달라지므로 받지 않는다
        assert!(root_folder_of("work", home).is_err() && root_folder_of("\\work", home).is_err());
    }

    #[test]
    fn 세션_번호와_워크트리_이름_검사() {
        assert!(is_session_id("550e8400-e29b-41d4-a716-446655440000"));
        assert!(!is_session_id("--dangerously-skip-permissions"));
        assert!(is_worktree_name("feature-login_2"));
        assert!(!is_worktree_name("-rf"));
        assert!(!is_worktree_name("a b"));
        assert!(!is_worktree_name("../밖"));
        assert!(!is_worktree_name(""));
    }

    #[test]
    fn 파워셸_현재_폴더_알림은_인자_없는_셸에만() {
        let none: Vec<String> = vec!["-NoLogo".into()];
        assert!(wants_powershell_hook("powershell.exe", &none));
        assert!(wants_powershell_hook(r"C:\Program Files\PowerShell\7\pwsh.exe", &none));
        assert!(!wants_powershell_hook("powershell.exe", &["-File".into(), "a.ps1".into()]));
        assert!(!wants_powershell_hook("cmd.exe", &none));
        assert!(!POWERSHELL_CWD_HOOK.contains('"') && !POWERSHELL_UTF8.contains('"'));
        assert!(is_plain_cmd("cmd.exe", &[]) && !is_plain_cmd("cmd.exe", &none));
    }

    #[test]
    fn 명령_항목의_명령은_실패한_종료_코드를_그대로_낸다() {
        let script = run_script("cargo test # 주석", true);
        // 명령은 그대로 들어가고, 주석이 뒷부분을 삼키지 않게 줄이 바뀐다.
        assert!(script.starts_with(POWERSHELL_UTF8) && script.contains("cargo test # 주석\n; if (-not $?)"));
        assert!(script.ends_with("{ if ($LASTEXITCODE) { exit $LASTEXITCODE }; exit 1 }"));
        assert!(run_script("dir", false).starts_with("dir\n"));
    }

    #[test]
    fn 명령_항목은_설정의_파워셸로_돈다() {
        let mut config = Config::default();
        assert_eq!(run_shell(&config), "powershell.exe");
        config.profiles.iter_mut().find(|p| p.id == "powershell").unwrap().program = r"C:\Program Files\PowerShell\7\pwsh.exe".into();
        assert_eq!(run_shell(&config), r"C:\Program Files\PowerShell\7\pwsh.exe");
        // `powershell` 프로필을 다른 셸로 바꿔 둔 경우에는 Windows PowerShell을 쓴다.
        config.profiles.iter_mut().find(|p| p.id == "powershell").unwrap().program = "cmd.exe".into();
        assert_eq!(run_shell(&config), "powershell.exe");
    }

    #[test]
    fn 확장자_없는_프로그램을_찾는다() {
        // cmd는 어느 Windows에나 있다.
        assert!(find_program("cmd").is_some_and(|p| p.is_file()));
        assert!(find_program("cypher-없는-프로그램").is_none());
    }
}
