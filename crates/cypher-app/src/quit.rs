//! 본창 닫기: 바로 닫지 않고 화면에 알려, 화면이 실행 중인 작업을 닫아도 되는지 묻고 쓰던 것을 저장한 뒤에 닫게 한다.
//!
//! - 화면은 닫기 요청(`app-closing`)을 받으면 `app_close_hold`로 "받았다"고 알린다. 그때부터는 답을 기다린다
//!   (답은 `app_close`나 `app_close_cancel`로 온다).
//! - 묻는 중에 또 닫으려 하면(제목 줄의 ×를 두 번 누름 등) 닫지 않고 화면에 다시 알린다. 화면은 물음 창을 다시 보여 준다.
//! - 화면이 받았다는 말을 하지 않으면(화면이 멎음) 실행 중인 세션이나 커밋하지 않은 DB 변경이 있을 때는 앱이 직접 묻고,
//!   없으면 그냥 닫는다. 화면이 멎었어도 창을 닫을 길은 있고, 묻지 않고 작업이 끊기는 일은 없다.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, SetForegroundWindow, IDYES, MB_DEFBUTTON2, MB_ICONWARNING, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO,
};

/// 화면이 닫기 요청을 받았다고 알려 오기를 기다리는 시간.
const WAIT: Duration = Duration::from_secs(3);

/// 닫기 요청의 처리 상태.
struct Closing {
    /// 닫는 중인지(화면이 묻거나 저장하는 중).
    on: AtomicBool,
    /// 화면이 이번 요청을 받았다고 알려 왔는지.
    held: AtomicBool,
    /// 화면에 알릴 때마다 오르는 번호. 앞선 요청의 기다림이 뒤의 요청을 닫지 않게 견준다.
    round: AtomicU64,
}

static CLOSING: Closing = Closing::new();

impl Closing {
    const fn new() -> Self {
        Self { on: AtomicBool::new(false), held: AtomicBool::new(false), round: AtomicU64::new(0) }
    }

    /// 닫기 요청이 왔다. 화면에 알려야 하면 그 번호를, 앞선 요청의 답을 기다리면 되면 None을 돌려준다.
    fn request(&self) -> Option<u64> {
        let again = self.on.swap(true, Ordering::SeqCst);
        let held = self.held.swap(false, Ordering::SeqCst);
        (!again || held).then(|| self.round.fetch_add(1, Ordering::SeqCst) + 1)
    }

    /// 화면이 요청을 받았다. 이미 그만둔 요청이면(멎었던 화면이 뒤늦게 받음) 거짓.
    fn hold(&self) -> bool {
        let on = self.on.load(Ordering::SeqCst);
        if on {
            self.held.store(true, Ordering::SeqCst);
        }
        on
    }

    /// 닫기를 그만두었다: 다음 요청은 처음부터 다시 묻는다.
    fn cancel(&self) {
        self.held.store(false, Ordering::SeqCst);
        self.on.store(false, Ordering::SeqCst);
    }

    /// 그 번호의 요청에 화면이 아직 답하지 않았는지.
    fn unheard(&self, round: u64) -> bool {
        self.on.load(Ordering::SeqCst) && !self.held.load(Ordering::SeqCst) && self.round.load(Ordering::SeqCst) == round
    }
}

/// 본창을 닫으려 한다(제목 줄의 ×, Alt+F4, 작업 표시줄의 "창 닫기").
pub fn requested(window: &tauri::Window, api: &tauri::CloseRequestApi) {
    api.prevent_close();
    let Some(round) = CLOSING.request() else { return };
    let _ = window.emit_to("main", "app-closing", ());
    let window = window.clone();
    std::thread::spawn(move || {
        std::thread::sleep(WAIT);
        if !CLOSING.unheard(round) {
            return;
        }
        let running = window.state::<crate::AppState>().sessions.lock().unwrap().len();
        let unsaved = crate::db::unsaved();
        if (running == 0 && unsaved == 0) || ask_unheard(running, unsaved) {
            let _ = window.destroy();
        } else if CLOSING.unheard(round) {
            CLOSING.cancel();
        }
    });
}

/// 화면이 멎어 물을 수 없을 때 앱이 직접 묻는다. 닫으라고 하면 참.
fn ask_unheard(running: usize, unsaved: usize) -> bool {
    let mut lost = Vec::new();
    if running > 0 {
        lost.push(format!("실행 중인 세션 {running}개"));
    }
    if unsaved > 0 {
        lost.push(format!("커밋하지 않은 DB 접속 {unsaved}개"));
    }
    let text = HSTRING::from(format!("화면이 응답하지 않습니다.\n\n{}가 있습니다. Cypher를 닫을까요?", lost.join(", ")));
    let title = HSTRING::from("Cypher");
    // SAFETY: 두 글은 널로 끝나고 부르는 동안 살아 있다. 주인 창은 두지 않는다(창 스레드를 기다리지 않게).
    let answer = unsafe {
        MessageBoxW(None, PCWSTR(text.as_ptr()), PCWSTR(title.as_ptr()), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_SETFOREGROUND | MB_TOPMOST)
    };
    answer == IDYES
}

/// 닫아도 되고 쓰던 것도 모두 저장했다: 본창을 닫는다(닫히면 앱이 끝난다).
#[tauri::command]
pub fn app_close(app: AppHandle) {
    if let Some(window) = app.get_window("main") {
        let _ = window.destroy();
    }
}

/// 사용자가 닫기를 취소했다: 다음에 닫으려 할 때 다시 묻는다.
#[tauri::command]
pub fn app_close_cancel() {
    CLOSING.cancel();
}

/// 화면이 닫기 요청을 받았다: 답이 올 때까지 닫지 않는다. `show`면 사용자가 물음을 볼 수 있게 창을 앞으로 가져온다
/// (작업 표시줄에서 최소화한 창이나 뒤에 있는 창을 닫으려 했을 때). 거짓을 돌려주면 이미 그만둔 요청이니 화면은 아무것도 하지 않는다.
#[tauri::command]
pub fn app_close_hold(app: AppHandle, show: bool) -> bool {
    let on = CLOSING.hold();
    if !on || !show {
        return on;
    }
    let Some(window) = app.get_window("main") else { return on };
    if window.is_minimized().unwrap_or(false) {
        let _ = window.unminimize();
    }
    if let Ok(hwnd) = window.hwnd() {
        // SAFETY: 살아 있는 본창의 손잡이다. 앞으로 가져올 수 없으면 Windows가 작업 표시줄에서 깜빡인다.
        let _ = unsafe { SetForegroundWindow(hwnd) };
    }
    on
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 화면이_받을_때까지는_한_번만_알리고_받은_뒤에는_다시_알린다() {
        let closing = Closing::new();
        assert_eq!(closing.request(), Some(1));
        assert!(closing.unheard(1));
        // ×를 두 번 눌렀다: 앞선 요청의 기다림을 그대로 쓴다.
        assert_eq!(closing.request(), None);
        assert!(closing.unheard(1));
        // 화면이 묻는 중이다: 시간이 지나도 닫지 않는다.
        assert!(closing.hold());
        assert!(!closing.unheard(1));
        // 묻는 중에 또 눌렀다: 다시 알리고, 화면이 살아 있는지 다시 본다.
        assert_eq!(closing.request(), Some(2));
        assert!(!closing.unheard(1));
        assert!(closing.unheard(2));
        closing.hold();
        assert!(!closing.unheard(2));
    }

    #[test]
    fn 취소하면_처음부터_다시_묻는다() {
        let closing = Closing::new();
        closing.request();
        closing.hold();
        closing.cancel();
        // 그만둔 뒤에 늦게 온 "받았다"는 다음 요청의 답이 아니다.
        assert!(!closing.hold());
        assert_eq!(closing.request(), Some(2));
        assert!(closing.unheard(2));
        closing.cancel();
        assert!(!closing.unheard(2));
    }
}
