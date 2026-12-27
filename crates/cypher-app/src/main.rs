#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod browser;
mod chrome;
mod claude;
mod clipboard;
mod closed;
mod code;
mod commands;
mod conn_io;
mod created;
mod db;
mod db_vault;
mod drops;
mod engine;
mod update;
mod extras;
mod health;
mod java_ide;
mod llm;
mod llm_agent;
mod llm_hub;
mod java_plain;
mod java_tomcat;
mod hex;
mod history;
mod http;
mod image;
mod magnet;
mod mcp;
mod memo;
mod memory;
mod erd;
mod mindmap;
mod site;
mod sshc;
mod ssh_vault;
mod terms;
mod monitor;
mod opensearch;
mod opensearch_vault;
mod paths;
mod peer;
mod reader;
mod rust_ide;
mod s3;
mod s3_vault;
mod shutdown;
mod status;
mod template;
mod todo;

use std::collections::HashMap;
use std::ffi::OsString;
use std::hash::{BuildHasher, Hasher};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{Emitter, Manager};
use cypher_core::config::Config;

pub struct AppState {
    /// 터미널 세션들(이 컴퓨터의 프로그램이거나 내장 SSH의 채널).
    pub sessions: Mutex<HashMap<u32, Arc<terms::Term>>>,
    pub next_id: AtomicU32,
    /// 상태줄 전달 프로그램이 접속하는 로컬 포트와 확인용 값.
    pub status_port: u16,
    pub token: String,
    /// Claude 세션의 상태줄·훅에 넣을 전달 프로그램 호출문. 전달 프로그램이 없으면 None.
    pub bridge: Option<String>,
    /// 셸 세션의 PATH 맨 앞에 넣을 폴더: 전달 프로그램의 사본이 `claude.exe`라는 이름으로 들어 있다(끼움 프로그램).
    /// 그 셸에서 사용자가 직접 띄우는 Claude Code에 Cypher의 설정·도구를 붙이는 데 쓴다. 만들지 못했으면 None.
    pub shim: Option<PathBuf>,
    /// Claude 세션에 Cypher 도구(MCP)를 연결할지. 세션마다 `--mcp-config` 파일을 따로 만든다.
    pub mcp: bool,
    pub config: Config,
    pub config_error: Option<String>,
    pub config_path: PathBuf,
}

/// `%LOCALAPPDATA%\cypher` — 임시 파일과 내부 상태.
pub fn data_dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("cypher"))
}

/// `%APPDATA%\cypher` — 사용자의 것(설정, 메모). 버전이 바뀌어도 그대로 둔다.
pub fn user_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("cypher")
}

/// `%APPDATA%\cypher\config.toml` — 사용자가 고치는 설정.
fn config_path() -> PathBuf {
    user_dir().join("config.toml")
}

/// 문제 확인용 기록을 `%LOCALAPPDATA%\cypher\cypher.log`에 한 줄 덧붙인다.
pub fn log(text: &str) {
    use std::io::Write;
    let Some(dir) = data_dir() else { return };
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("cypher.log")) {
        let _ = writeln!(file, "{} {text}", http::now_text());
    }
}

/// 연결 설정 파일의 이름(`claude-settings-<프로세스 번호>-<세션>.json`, `mcp-<프로세스 번호>-<세션>.json`)에서
/// 그 파일을 만든 Cypher의 프로세스 번호를 읽는다. 그런 이름이 아니면 None.
fn settings_owner(name: &str) -> Option<u32> {
    let rest = name.strip_prefix("claude-settings-").or_else(|| name.strip_prefix("mcp-"))?.strip_suffix(".json")?;
    rest.split('-').next()?.parse().ok()
}

/// 예전 실행이 남긴 연결 설정 파일(`claude-settings-<번호>-<세션>.json`, `mcp-<번호>-<세션>.json`)을 치운다.
/// 실행마다 파일을 따로 쓰는 것은 여러 창을 동시에 띄워도 서로의 접속 정보를 덮어쓰지 않게 하려는 것이다.
/// 다른 창이 아직 쓰고 있을 수 있으므로 이틀 넘은 것만 지우고, 만든 프로세스가 아직 돌고 있는 것은 두지 않는다:
/// 파일은 세션을 열 때 한 번만 쓰이므로, 며칠째 떠 있는 창의 세션 파일도 고친 시각은 오래된 것이다.
fn clean_old_settings() {
    let Some(entries) = data_dir().and_then(|dir| std::fs::read_dir(dir).ok()) else { return };
    let limit = std::time::Duration::from_secs(2 * 24 * 60 * 60);
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let ours = (name.starts_with("claude-settings") || name.starts_with("mcp")) && name.ends_with(".json");
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| std::time::SystemTime::now().duration_since(t).ok())
            .is_some_and(|age| age > limit);
        let in_use = settings_owner(&name).is_some_and(peer::is_running);
        if ours && old && !in_use {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// 전달 프로그램이 접속할 때 내는 확인값(128비트). 운영체제의 난수로 만든다.
fn random_token() -> String {
    #[link(name = "advapi32")]
    extern "system" {
        #[link_name = "SystemFunction036"]
        fn rtl_gen_random(buffer: *mut u8, len: u32) -> u8;
    }
    let mut bytes = [0u8; 16];
    // SAFETY: 길이가 맞는 유효한 버퍼를 넘긴다.
    if unsafe { rtl_gen_random(bytes.as_mut_ptr(), bytes.len() as u32) } != 0 {
        return bytes.iter().map(|b| format!("{b:02x}")).collect();
    }
    // 난수를 얻지 못하면(거의 없다) 실행마다 달라지는 해시 씨앗으로 대신한다.
    let a = std::collections::hash_map::RandomState::new().build_hasher().finish();
    let b = std::collections::hash_map::RandomState::new().build_hasher().finish();
    format!("{a:016x}{b:016x}")
}

/// 공백 없는 짧은 경로(8.3 이름)를 얻는다. 드라이브에서 꺼져 있으면 원래 경로가 그대로 온다.
fn short_path(path: &Path) -> Option<PathBuf> {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetShortPathNameW(long: *const u16, short: *mut u16, len: u32) -> u32;
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut buf = vec![0u16; 1024];
    // SAFETY: 두 버퍼 모두 유효하고, 길이를 함께 넘긴다.
    let len = unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
    (len > 0 && len < buf.len()).then(|| PathBuf::from(OsString::from_wide(&buf[..len])))
}

/// 상태줄·훅 명령으로 쓸 전달 프로그램 호출문.
/// Claude Code가 어떤 셸로 실행하든 통하도록 슬래시 경로를 쓰고, 셸이 달리 읽는 글자(공백, 괄호, `&`, `;`, `'` 등)가
/// 있으면 짧은 경로로 바꾼다. 그래도 남으면 따옴표로 감싼다(bash·cmd에서 동작).
fn bridge_command(bridge: &Path) -> String {
    let slash = |p: &Path| p.to_string_lossy().replace('\\', "/");
    let mut command = slash(bridge);
    if !is_plain_for_shell(&command) {
        if let Some(short) = short_path(bridge) {
            command = slash(&short);
        }
    }
    if !is_plain_for_shell(&command) {
        command = format!("\"{command}\"");
    }
    command
}

/// 따옴표 없이 적어도 셸이 한 낱말로 읽는 경로인지: 글자·숫자(한글 포함)와 `/ : . _ - ~`뿐일 때.
fn is_plain_for_shell(command: &str) -> bool {
    command.chars().all(|c| c.is_alphanumeric() || "/:._-~".contains(c))
}

/// 상태줄·훅 명령으로 쓸 전달 프로그램 호출문. 전달 프로그램이 실행 파일 옆에 없으면 None.
fn bridge_for_claude() -> Option<String> {
    let bridge = std::env::current_exe().ok()?.with_file_name("cypher-bridge.exe");
    bridge.exists().then(|| bridge_command(&bridge))
}

/// 끼움 프로그램을 둔 폴더(`%LOCALAPPDATA%\cypher\shim`). 그 안의 `claude.exe`는 전달 프로그램의 사본이다
/// (`claude`라는 이름으로 불리면 진짜 Claude Code를 Cypher의 설정·도구와 함께 띄운다).
/// 전달 프로그램이 바뀌었으면(새 버전) 사본도 바꾼다. 쓰는 중이라 바꾸지 못하면 있던 것을 그대로 쓴다.
fn claude_shim() -> Option<PathBuf> {
    let bridge = std::env::current_exe().ok()?.with_file_name("cypher-bridge.exe");
    let stamp = |path: &Path| std::fs::metadata(path).ok().map(|meta| (meta.len(), meta.modified().ok()));
    let source = stamp(&bridge)?;
    let dir = data_dir()?.join("shim");
    let copy = dir.join("claude.exe");
    let fresh = stamp(&copy).is_some_and(|(len, modified)| len == source.0 && modified >= source.1);
    if !fresh {
        std::fs::create_dir_all(&dir).ok()?;
        if let Err(error) = std::fs::copy(&bridge, &copy) {
            log(&format!("끼움 프로그램을 만들지 못했습니다({}): {error}", copy.display()));
        }
    }
    copy.exists().then_some(dir)
}

/// Claude 세션에 Cypher 도구를 연결하는 MCP 설정 파일을 만든다(`--mcp-config`로 넘긴다).
/// 전달 프로그램이 MCP 서버 노릇을 하며 이 앱으로 요청을 나른다. 어느 세션이 부른 도구인지 알 수 있게
/// (같은 워크스페이스의 브라우저·항목을 찾는다) 세션 번호를 넣어 세션마다 파일을 따로 만든다.
pub fn write_mcp_config(port: u16, token: &str, session: u32) -> Option<PathBuf> {
    let bridge = std::env::current_exe().ok()?.with_file_name("cypher-bridge.exe");
    if !bridge.exists() {
        return None;
    }
    let json = serde_json::json!({
        "mcpServers": {
            "cypher": {
                "command": bridge.to_string_lossy(),
                "args": ["mcp"],
                "env": { "CYPHER_PORT": port.to_string(), "CYPHER_TOKEN": token, "CYPHER_SESSION": session.to_string() }
            }
        }
    });
    let dir = data_dir()?;
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("mcp-{}-{session}.json", std::process::id()));
    std::fs::write(&path, json.to_string()).ok()?;
    Some(path)
}

/// 본창 상단 메뉴. 사이드바에 두지 않는 기능을 모은다.
/// 단축키는 화면 쪽에서 처리하므로 여기서는 안내 글자로만 붙인다(등록하면 두 번 실행된다).
fn build_menu(app: &tauri::AppHandle) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    use tauri::menu::{MenuBuilder, MenuItemBuilder, SubmenuBuilder};
    let item = |id: &str, text: &str| MenuItemBuilder::with_id(id, text).build(app);
    let tools = SubmenuBuilder::new(app, "도구")
        .item(&item("palette", "빠른 이동·명령 검색\tCtrl+Shift+K")?)
        .item(&item("reopen", "닫은 항목 다시 열기…\tCtrl+Shift+R")?)
        .item(&item("history", "삭제한 워크스페이스 기록…")?)
        .item(&item("notices", "알림 기록\tCtrl+Shift+A")?)
        .item(&item("timers", "타이머·알람…")?)
        .item(&item("health", "헬스체크…")?)
        .item(&item("templates", "워크스페이스 템플릿…")?)
        .separator()
        .item(&item("snippets", "자주 쓰는 프롬프트\tCtrl+Shift+P")?)
        .item(&item("broadcast", "동시 입력 켜기/끄기\tCtrl+Shift+B")?)
        .build()?;
    let settings = SubmenuBuilder::new(app, "설정")
        .item(&item("look", "모양: 테마·글꼴·글자 크기…")?)
        .item(&item("home", "브라우저 시작 페이지…")?)
        .item(&item("claude-command", "Claude 실행 명령…")?)
        .item(&item("copy-select", "드래그로 선택한 텍스트 바로 복사 켜기/끄기")?)
        .item(&item("connections", "접속 정보: S3·SSH·DB·OpenSearch…")?)
        .item(&item("settings", "Cypher 설정 파일 열기")?)
        .separator()
        .item(&item("claude-settings", "Claude 공통 설정 열기 (settings.json)")?)
        .item(&item("claude-memory", "Claude 공통 지침 열기 (CLAUDE.md)")?)
        .build()?;
    let help = SubmenuBuilder::new(app, "도움말")
        .item(&item("help", "단축키\tF1")?)
        .item(&item("engine", "브라우저 엔진 정보·업데이트 확인")?)
        .item(&item("update", "Cypher 업데이트…")?)
        .separator()
        .item(&item("about", "Cypher 정보")?)
        .build()?;
    MenuBuilder::new(app).items(&[&tools, &settings, &help]).build()
}

/// 본창을 닫아 달라는 요청을 받아 화면에 저장할 틈을 주고 있는지.
static CLOSING: AtomicBool = AtomicBool::new(false);
/// 화면이 저장을 마쳤다고 알려 오기를 기다리는 시간. 넘으면 그냥 닫는다.
const CLOSE_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// 화면이 쓰던 것을 모두 저장했다: 본창을 닫는다(닫히면 앱이 끝난다).
#[tauri::command]
fn app_close(app: tauri::AppHandle) {
    if let Some(window) = app.get_window("main") {
        let _ = window.destroy();
    }
}

/// 화면이 사용자에게 닫을지 묻는 중이다: 기다리는 시간이 지나도 닫지 않는다(답은 `app_close`·`app_close_cancel`로 온다).
static CLOSE_HOLD: AtomicBool = AtomicBool::new(false);
/// 닫기 요청마다 오르는 번호. 앞선 요청의 "시간이 지나면 닫기"가 뒤의 요청을 닫지 않게 견준다.
static CLOSE_ROUND: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 화면이 닫기를 그만두었다(커밋하지 않은 DB 변경·저장하지 못한 Rust 프로젝트 파일이 있어 사용자가 취소했다): 다음에 닫으려 할 때 다시 묻는다.
#[tauri::command]
fn app_close_cancel() {
    CLOSE_HOLD.store(false, Ordering::SeqCst);
    CLOSING.store(false, Ordering::SeqCst);
}

/// 화면이 닫기 전에 사용자에게 물어야 한다(Rust 프로젝트에 초안으로 담지 못하는 저장 안 한 파일이 있다): 시간이 지나도 닫지 않고 답을 기다린다.
/// 닫는 중이 아니면(이미 그만두었으면) 아무것도 하지 않는다.
#[tauri::command]
fn app_close_hold() {
    if CLOSING.load(Ordering::SeqCst) {
        CLOSE_HOLD.store(true, Ordering::SeqCst);
    }
}

fn main() {
    use tauri_plugin_window_state::StateFlags;
    // "다시 시작"(업데이트 뒤)으로 떴으면 본창을 숨긴 채 만들고, 화면이 준비됐다고 알려 올 때 보여 준다.
    // 창이 먼저 뜨면 화면이 그려질 때까지 하얀 창이 보인다. 앞선 창은 이 창이 보일 때까지 안내를 띄운 채 기다린다.
    let hidden = update::take_restart_mark();
    let mut context = tauri::generate_context!();
    if hidden {
        for window in context.config_mut().app.windows.iter_mut().filter(|window| window.label == "main") {
            window.visible = false;
        }
    }
    // 창 위치를 되살리는 쪽이 창을 바로 보여 주지 않게, 숨긴 채 띄울 때는 "보이는지"를 다루지 않게 한다.
    let state_flags = if hidden { StateFlags::all() - StateFlags::VISIBLE } else { StateFlags::all() };
    tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_window_state::Builder::default().with_state_flags(state_flags).build())
        // 본창을 닫으면 앱을 끝낸다.
        .on_window_event(|window, event| {
            if window.label() != "main" {
                return;
            }
            match event {
                // 닫으려 할 때 바로 닫지 않고 화면에 알린다. 화면은 방금 친 글(자동 저장을 기다리던 메모·요청 파일·마인드맵)과
                // 배치를 저장한 뒤 `app_close`로 닫는다. 그러지 않으면 닫기 직전에 친 글이 사라진다.
                // 화면이 답하지 않으면 잠시 뒤에 그냥 닫고, 그 전에 다시 닫으려 하면 바로 닫는다.
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    if !CLOSING.swap(true, Ordering::SeqCst) {
                        api.prevent_close();
                        CLOSE_HOLD.store(false, Ordering::SeqCst);
                        let round = CLOSE_ROUND.fetch_add(1, Ordering::SeqCst) + 1;
                        // 커밋하지 않은 DB 변경이 있으면 화면이 먼저 사용자에게 묻는다. 그 답을 기다려야 하므로 시간이 지났다고
                        // 닫지 않는다(화면이 멈췄으면 한 번 더 닫으려 할 때 바로 닫힌다). 화면이 스스로 묻기로 하면(Rust 프로젝트의
                        // 저장 안 한 파일) `app_close_hold`로 알려 와, 그때도 시간이 지났다고 닫지 않는다.
                        let ask = db::unsaved() > 0;
                        let _ = window.emit_to("main", "app-closing", ask);
                        if !ask {
                            let window = window.clone();
                            std::thread::spawn(move || {
                                std::thread::sleep(CLOSE_WAIT);
                                let current = CLOSE_ROUND.load(Ordering::SeqCst) == round && CLOSING.load(Ordering::SeqCst);
                                if current && !CLOSE_HOLD.load(Ordering::SeqCst) {
                                    let _ = window.destroy();
                                }
                            });
                        }
                    }
                }
                // 창이 다시 맨 앞이 되면 초점은 마지막으로 초점을 쥐었던 웹뷰로 돌아간다. 그것이 숨긴 사이트 웹뷰였거나
                // 이미 사라졌으면 친 글자가 어디에도 닿지 않으므로 본창의 화면으로 돌려준다.
                tauri::WindowEvent::Focused(true) => site::rescue_focus_soon(window.app_handle()),
                tauri::WindowEvent::Destroyed => {
                    chrome::shutdown(); // "chrome" 엔진으로 띄워 둔 브라우저도 함께 닫는다.
                    window.app_handle().exit(0);
                }
                _ => {}
            }
        })
        .setup(move |app| {
            let token = random_token();
            let status_port = status::start(app.handle().clone(), token.clone())?;
            clipboard::clean_old_pastes();
            clean_old_settings();
            update::clean_leftovers();
            memo::clean_closed();
            mindmap::clean_closed();
            erd::clean_closed();
            todo::clean_closed();
            image::clean_closed();
            history::clean_expired();
            let config_path = config_path();
            let (config, config_error) = Config::load(&config_path);
            // 어느 판을 쓰고 있는지 알 수 있게 창 제목에 버전을 붙인다.
            if let Some(main) = app.get_webview_window("main") {
                let _ = main.set_title(concat!("Cypher ", env!("CARGO_PKG_VERSION")));
                main.set_menu(build_menu(app.handle())?)?;
                // 메뉴 줄을 붙이면 창 안쪽이 그 높이만큼 줄어든다. 창 크기는 메뉴가 없을 때 되살려졌으므로 메뉴를 붙인 뒤에
                // 크기만 한 번 더 되살린다. 그러지 않으면 닫을 때 줄어든 안쪽 크기가 저장되어, 켤 때마다 창이 메뉴 높이만큼 작아진다.
                // 최대화된 창은 건드리지 않는다(크기를 맞추면 최대화가 한 번 풀렸다 다시 걸려 창이 깜빡인다).
                use tauri_plugin_window_state::WindowExt;
                if !main.is_maximized().unwrap_or(false) {
                    let _ = main.restore_state(StateFlags::SIZE);
                }
            }
            // 메뉴에서 고른 항목은 본창 화면이 실행한다.
            app.on_menu_event(|app, event| {
                let _ = app.emit_to("main", "menu", event.id().as_ref());
            });
            if let Some(Ok(hwnd)) = app.get_webview_window("main").map(|w| w.hwnd()) {
                shutdown::watch(app.handle(), hwnd.0 as isize);
                if config.window.magnet {
                    magnet::attach(hwnd.0 as isize, config.window.magnet_distance);
                }
            }
            app.manage(AppState {
                sessions: Mutex::new(HashMap::new()),
                next_id: AtomicU32::new(1),
                status_port,
                token,
                bridge: bridge_for_claude(),
                shim: claude_shim(),
                mcp: config.browser.enabled,
                config,
                config_error,
                config_path,
            });
            // 워크스페이스별 브라우저 프로필이 한 폴더로 합쳐지지 않게 한다(본창의 웹뷰가 만들어진 뒤여야 한다).
            site::adopt_data_folder_override(app.handle());
            update::reveal_later(app.handle());
            monitor::start(app.handle().clone());
            drops::watch(app.handle());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app_close,
            app_close_cancel,
            app_close_hold,
            commands::app_config,
            commands::open_config,
            commands::open_claude_file,
            commands::home_dir,
            commands::root_folder,
            commands::autostart,
            commands::notify,
            commands::pick_folder,
            commands::session_create,
            commands::session_write,
            commands::session_resize,
            commands::session_pause,
            commands::session_ack,
            commands::session_scope,
            commands::session_close,
            commands::session_reset,
            commands::session_log_pick,
            commands::session_log_start,
            commands::session_log_stop,
            hex::hex_pick,
            hex::hex_save_pick,
            hex::hex_stat,
            hex::hex_read,
            hex::hex_analyze,
            hex::hex_find,
            hex::hex_save,
            s3::s3_conns,
            s3::s3_conn_save,
            s3::s3_conn_test,
            s3::s3_vault_text,
            s3::s3_vault_write,
            s3::s3_conn_remove,
            s3::s3_connect,
            s3::s3_disconnect,
            s3::s3_buckets,
            s3::s3_list,
            s3::s3_head,
            s3::s3_exists,
            s3::s3_preview,
            s3::s3_put_text,
            s3::s3_mkdir,
            s3::s3_bucket_create,
            s3::s3_bucket_remove,
            s3::s3_upload,
            s3::s3_download,
            s3::s3_delete,
            s3::s3_copy,
            s3::s3_job_cancel,
            s3::s3_job_answer,
            s3::s3_pick_files,
            s3::s3_history,
            s3::s3_history_clear,
            s3::s3_drag_out,
            db::db_runtime,
            update::db_runtime_install,
            db::db_connect,
            db::db_conn_test,
            db::db_disconnect,
            db::db_idle,
            db::db_state,
            db::db_joiner,
            db::db_reset,
            db::db_cancel,
            db::db_commit,
            db::db_rollback,
            db::db_schemas,
            db::db_objects,
            db::db_columns,
            db::db_ddl,
            db::db_run,
            db::db_requery,
            db::db_fetch,
            db::db_cursor_close,
            db::db_export,
            db::db_format,
            db::db_keywords,
            db::db_quote,
            opensearch_vault::os_conns,
            opensearch_vault::os_conn_save,
            opensearch_vault::os_conn_remove,
            llm::llm_state,
            llm::llm_folder,
            llm::llm_hub_refresh,
            llm::llm_hub_search,
            llm::llm_choose,
            llm::llm_fetch,
            llm::llm_fetch_stop,
            llm::llm_model_remove,
            llm::llm_unload,
            llm::llm_keep,
            llm::llm_memory,
            llm_agent::llm_open,
            llm_agent::llm_send,
            llm_agent::llm_shell,
            llm_agent::llm_stop,
            llm_agent::llm_answer,
            llm_agent::llm_set,
            llm_agent::llm_compact,
            llm_agent::llm_close,
            llm_agent::llm_reset,
            llm_agent::llm_chats,
            llm_agent::llm_chat_remove,
            opensearch::os_conn_test,
            opensearch::os_connect,
            opensearch::os_disconnect,
            opensearch::os_request,
            opensearch::os_cancel,
            opensearch::os_url,
            db_vault::db_conns,
            db_vault::db_conn_save,
            db_vault::db_conn_remove,
            db_vault::db_file_pick,
            commands::ssh_hosts,
            ssh_vault::ssh_saved,
            ssh_vault::ssh_saved_save,
            ssh_vault::ssh_saved_remove,
            ssh_vault::ssh_saved_migrate,
            conn_io::conns_export,
            conn_io::conns_import_pick,
            conn_io::conns_import_open,
            conn_io::conns_import_apply,
            commands::wake_after,
            health::health_validate,
            health::health_check,
            commands::link_detect,
            commands::link_open,
            extras::git_changes,
            extras::git_diff,
            extras::git_hunks,
            extras::save_text,
            extras::git_revert,
            extras::git_commit,
            reader::reader_pick,
            reader::reader_read,
            reader::reader_stamp,
            template::template_list,
            template::template_save,
            template::template_read,
            template::template_remove,
            template::template_folder,
            template::dirs_exist,
            created::created_final,
            created::created_gone,
            code::code_list,
            code::code_files,
            code::code_outline,
            code::code_defs,
            code::code_usages,
            code::code_search,
            code::code_symbols,
            code::code_index,
            code::code_index_touch,
            code::code_index_rebuild,
            code::code_subtypes,
            code::code_index_state,
            code::code_index_close,
            rust_ide::rust_tools,
            rust_ide::rust_tools_install,
            rust_ide::rust_new_project,
            rust_ide::rust_project_info,
            rust_ide::rust_lsp_start,
            rust_ide::rust_lsp_send,
            rust_ide::rust_lsp_stop,
            rust_ide::rust_lsp_reset,
            rust_ide::rust_file_read,
            rust_ide::rust_file_write,
            rust_ide::rust_file_create,
            rust_ide::rust_dir_create,
            rust_ide::rust_rename,
            rust_ide::rust_remove,
            rust_ide::rust_stamps,
            java_ide::java_tools,
            java_ide::java_install,
            java_ide::java_jdk_check,
            java_ide::java_jdk_cancel,
            java_ide::java_jdk_remove,
            java_ide::java_lombok_pick,
            java_ide::java_project_info,
            java_ide::java_lsp_start,
            java_ide::java_run_start,
            java_ide::java_new_project,
            java_plain::java_direct_start,
            java_plain::java_new_plain,
            java_tomcat::java_tomcats,
            java_tomcat::java_tomcat_check,
            java_tomcat::java_tomcat_remove,
            java_tomcat::java_tomcat_port,
            java_tomcat::java_tomcat_start,
            java_ide::java_initializr_meta,
            java_ide::java_initializr_create,
            rust_ide::rust_run_start,
            rust_ide::rust_run_stop,
            rust_ide::rust_run_reset,
            memory::memory_analyze,
            memory::memory_file,
            memory::memory_rule_applies,
            memory::memory_search,
            memory::memory_usage,
            memory::memory_report,
            memory::memory_export,
            memory::memory_import,
            memory::memory_open,
            memo::memo_read,
            memo::memo_write,
            memo::memo_remove,
            memo::text_open,
            memo::text_save,
            site::site_open,
            site::site_bounds,
            site::site_navigate,
            site::site_action,
            site::site_close,
            site::site_profile,
            site::site_capture,
            image::image_import,
            image::image_pick,
            image::image_paste,
            image::image_store,
            image::image_fetch,
            image::image_read,
            image::image_info,
            image::image_remove,
            image::image_export,
            image::image_copy,
            drops::drop_classify,
            browser::browser_capture,
            clipboard::clipboard_read,
            clipboard::paste_preview,
            clipboard::clipboard_write,
            clipboard::clipboard_write_secret,
            http::http_files,
            http::http_read,
            http::http_save,
            http::http_run_at,
            browser::browser_open,
            browser::browser_where,
            mcp::mcp_reply,
            mindmap::mindmap_read,
            mindmap::mindmap_write,
            mindmap::mindmap_remove,
            mindmap::mindmap_export,
            mindmap::mindmap_pdf,
            erd::erd_read,
            erd::erd_write,
            erd::erd_remove,
            todo::todo_read,
            todo::todo_write,
            todo::todo_remove,
            commands::run_start,
            commands::run_pick,
            reader::table_pick,
            commands::store_dirs,
            closed::closed_restore,
            history::history_save,
            history::history_list,
            history::history_read,
            history::history_remove,
            commands::ui_zoom,
            engine::browser_engine_info,
            engine::browser_latest_version,
            update::update_current,
            update::update_check,
            update::update_install,
            update::update_restart,
            update::app_ready,
        ])
        .run(context)
        .expect("Cypher를 실행하지 못했습니다");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 전달_프로그램_호출문에는_역슬래시가_없다() {
        let command = bridge_command(Path::new(r"C:\tools\cypher\cypher-bridge.exe"));
        assert_eq!(command, "C:/tools/cypher/cypher-bridge.exe");
    }

    #[test]
    fn 공백이_남으면_따옴표로_감싼다() {
        // 존재하지 않는 경로라 짧은 경로로 바꿀 수 없다.
        let command = bridge_command(Path::new(r"C:\없는 폴더\cypher-bridge.exe"));
        assert_eq!(command, "\"C:/없는 폴더/cypher-bridge.exe\"");
    }

    #[test]
    fn 셸이_달리_읽는_글자가_있으면_따옴표로_감싼다() {
        // 공백이 없어도 괄호·&·;·작은따옴표는 셸이 낱말을 끊거나 달리 읽는다(없는 경로라 짧은 경로로는 못 바꾼다).
        for path in [r"D:\없는(new)\cypher-bridge.exe", r"D:\없는&곳\cypher-bridge.exe", r"D:\없는;곳\cypher-bridge.exe", r"D:\it's\cypher-bridge.exe"] {
            let command = bridge_command(Path::new(path));
            assert!(command.starts_with('"') && command.ends_with('"'), "{command}");
        }
        // 한글·숫자·점·밑줄·붙임표뿐인 경로는 그대로 쓴다.
        assert_eq!(bridge_command(Path::new(r"D:\도구_v1.2-b\cypher-bridge.exe")), "D:/도구_v1.2-b/cypher-bridge.exe");
    }

    #[test]
    fn 연결_설정_파일의_주인을_이름에서_읽는다() {
        assert_eq!(settings_owner("claude-settings-18024-3.json"), Some(18024));
        assert_eq!(settings_owner("mcp-18024-12.json"), Some(18024));
        assert_eq!(settings_owner("claude-settings-4321.json"), Some(4321)); // 예전 이름
        for other in ["mcp.json", "claude-settings-x-1.json", "cypher.log", "mcp-18024-3.txt"] {
            assert_eq!(settings_owner(other), None, "{other}");
        }
        // 돌고 있는 창의 파일은 오래됐어도 치우지 않는다.
        assert!(peer::is_running(std::process::id()));
        assert!(!peer::is_running(0xffff_fff0));
    }
}
