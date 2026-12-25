//! Windows가 끝날 때(종료·다시 시작·로그오프)를 화면에 알린다.
//!
//! 이때는 창 닫기 요청(`CloseRequested`)이 오지 않고 앱이 바로 끝난다. 그 전에 세션의 프로그램이 먼저 끝나면
//! 화면이 그 세션을 목록에서 빼고 적으므로, 끝나기 전에 물어 오는 신호(WM_QUERYENDSESSION)를 받아
//! 화면이 배치를 적고 멈추게 한다. 종료가 취소되면(WM_ENDSESSION의 wParam이 0) 풀라고 알린다.
//!
//! 창 스레드에는 Tauri(tao)가 일을 주고받는 보이지 않는 창이 하나 더 있다. 밖에서 앱의 창마다 닫기를 보내면(`taskkill` 등)
//! 그 창이 없어져, 앱은 떠 있는데 명령을 받지 못하고 닫히지도 않는다. 그래서 그 창은 닫기를 듣지 않게 한다.

use std::sync::OnceLock;
use tauri::{AppHandle, Emitter};

type Hwnd = isize;
type SubclassProc = unsafe extern "system" fn(Hwnd, u32, usize, isize, usize, usize) -> isize;

const WM_CLOSE: u32 = 0x0010;
const WM_QUERYENDSESSION: u32 = 0x0011;
const WM_ENDSESSION: u32 = 0x0016;
const WM_NCDESTROY: u32 = 0x0082;
const SUBCLASS_ID: usize = 0xC20;

#[link(name = "comctl32")]
extern "system" {
    fn SetWindowSubclass(hwnd: Hwnd, proc: SubclassProc, id: usize, data: usize) -> i32;
    fn RemoveWindowSubclass(hwnd: Hwnd, proc: SubclassProc, id: usize) -> i32;
    fn DefSubclassProc(hwnd: Hwnd, message: u32, wparam: usize, lparam: isize) -> isize;
}

#[link(name = "user32")]
extern "system" {
    fn EnumThreadWindows(thread: u32, visit: unsafe extern "system" fn(Hwnd, isize) -> i32, data: isize) -> i32;
    fn GetClassNameW(hwnd: Hwnd, name: *mut u16, room: i32) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentThreadId() -> u32;
}

/// tao가 일을 주고받는 창의 클래스 이름.
const EVENT_WINDOW: &str = "Tao Thread Event Target";

static APP: OnceLock<AppHandle> = OnceLock::new();

fn tell(ending: bool) {
    if let Some(app) = APP.get() {
        let _ = app.emit_to("main", "session-ending", ending);
    }
}

unsafe extern "system" fn subclass(hwnd: Hwnd, message: u32, wparam: usize, lparam: isize, _id: usize, _data: usize) -> isize {
    match message {
        WM_QUERYENDSESSION => tell(true),
        WM_ENDSESSION if wparam == 0 => tell(false),
        WM_NCDESTROY => {
            RemoveWindowSubclass(hwnd, subclass, SUBCLASS_ID);
        }
        _ => {}
    }
    DefSubclassProc(hwnd, message, wparam, lparam)
}

unsafe extern "system" fn keep_open(hwnd: Hwnd, message: u32, wparam: usize, lparam: isize, _id: usize, _data: usize) -> isize {
    match message {
        WM_CLOSE => return 0,
        WM_NCDESTROY => {
            RemoveWindowSubclass(hwnd, keep_open, SUBCLASS_ID);
        }
        _ => {}
    }
    DefSubclassProc(hwnd, message, wparam, lparam)
}

unsafe extern "system" fn guard(hwnd: Hwnd, _data: isize) -> i32 {
    let mut name = [0u16; 64];
    let length = GetClassNameW(hwnd, name.as_mut_ptr(), name.len() as i32).max(0) as usize;
    if String::from_utf16_lossy(&name[..length]) == EVENT_WINDOW {
        SetWindowSubclass(hwnd, keep_open, SUBCLASS_ID, 0);
    }
    1 // 계속 찾는다
}

/// 본창에 단다. 그 창을 만든 스레드(창 스레드)에서 불러야 한다.
pub fn watch(app: &AppHandle, hwnd: Hwnd) {
    let _ = APP.set(app.clone());
    // SAFETY: 살아 있는 우리 창에, 창 스레드에서, 프로그램이 끝날 때까지 유효한 함수를 단다.
    unsafe {
        SetWindowSubclass(hwnd, subclass, SUBCLASS_ID, 0);
        EnumThreadWindows(GetCurrentThreadId(), guard, 0);
    }
}
