//! 세션이 띄운 프로세스 살피기: CPU·메모리 사용량(그 프로세스 전부의 합계)과 셸에서 실행 중인 프로그램.

use crate::AppState;
use serde::Serialize;
use std::collections::HashMap;
use std::thread;
use std::time::Duration;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
use tauri::{AppHandle, Emitter, Manager, State};

const INTERVAL: Duration = Duration::from_secs(3);

#[derive(Clone, Serialize)]
struct SessionUsage {
    id: u32,
    /// 컴퓨터 전체 CPU 대비 사용률(%).
    cpu: f32,
    /// 메모리 사용량(바이트).
    memory: u64,
}

#[derive(Clone, Serialize)]
struct UsagePayload {
    sessions: Vec<SessionUsage>,
}

/// 프로세스 하나: (부모 번호, 만든 시각(초, 모르면 0), CPU, 메모리)
type Proc = (Option<u32>, u64, f32, u64);

/// 프로세스 번호 → 그 자식들의 번호. `links`: 프로세스 번호 → (부모 번호, 만든 시각(초, 모르면 0))
fn children_of(links: &HashMap<u32, (Option<u32>, u64)>) -> HashMap<u32, Vec<u32>> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for (&pid, &(parent, born)) in links {
        let Some(parent) = parent else { continue };
        // 부모보다 먼저 만들어진 프로세스는 그 부모의 자식이 아니다: 진짜 부모는 이미 끝났고, 그 번호를 나중에 생긴
        // 다른 프로세스가 다시 쓰고 있는 것이다. 가리지 않으면 무관한 프로세스들이 세션의 것으로 섞인다.
        let parent_born = links.get(&parent).map_or(0, |p| p.1);
        if born != 0 && parent_born != 0 && born < parent_born {
            continue;
        }
        children.entry(parent).or_default().push(pid);
    }
    children
}

/// 셸과, 셸에 딸려 뜨는 콘솔 프로그램. 이것만 떠 있으면 명령을 기다리는 중이다.
const SHELLS: [&str; 13] = [
    "powershell", "pwsh", "cmd", "bash", "sh", "zsh", "fish", "nu", "wsl", "wslhost", "wslrelay", "conhost", "openconsole",
];

/// 세션의 프로그램 `root`에서 실행 중인 프로그램의 이름(확장자 없이, 이름 순서). 셸 안에 셸을 또 띄운 것은 그 안을 본다.
/// 프로그램이 다시 띄운 것(개발 도구의 보조 프로세스 등)은 세지 않는다. 세션의 프로그램이 셸이 아니면 그것이 실행 중인 프로그램이다.
/// `names`: 프로세스 번호 → 실행 파일 이름
fn programs(root: u32, names: &HashMap<u32, String>, children: &HashMap<u32, Vec<u32>>) -> Vec<String> {
    let mut found = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut stack = vec![root];
    while let Some(pid) = stack.pop() {
        if !seen.insert(pid) {
            continue;
        }
        let Some(file) = names.get(&pid) else { continue };
        let name = if file.to_ascii_lowercase().ends_with(".exe") { &file[..file.len() - 4] } else { file };
        if SHELLS.iter().any(|shell| shell.eq_ignore_ascii_case(name)) {
            stack.extend(children.get(&pid).into_iter().flatten().copied());
        } else {
            found.push(name.to_string());
        }
    }
    found.sort();
    found.dedup();
    found
}

/// 그 세션들에서 지금 실행 중인 프로그램: (세션 번호, 이름들). 실행 중인 것이 없는 세션은 빠진다.
/// 세션이나 앱을 닫기 전에 물을지 정할 때 쓴다(그때 한 번만 살핀다).
#[tauri::command(async)]
pub fn session_programs(state: State<'_, AppState>, ids: Vec<u32>) -> Vec<(u32, Vec<String>)> {
    let roots: Vec<(u32, u32)> = {
        let sessions = state.sessions.lock().unwrap();
        ids.into_iter().filter_map(|id| Some((id, sessions.get(&id)?.pid()?))).collect()
    };
    if roots.is_empty() {
        return Vec::new();
    }
    let mut sys = System::new();
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    let (mut names, mut links) = (HashMap::new(), HashMap::new());
    for (pid, p) in sys.processes() {
        names.insert(pid.as_u32(), p.name().to_string_lossy().into_owned());
        links.insert(pid.as_u32(), (p.parent().map(Pid::as_u32), p.start_time()));
    }
    let children = children_of(&links);
    roots.into_iter().map(|(id, root)| (id, programs(root, &names, &children))).filter(|(_, found)| !found.is_empty()).collect()
}

/// `root`와 그 자손 프로세스 전체의 (CPU 합, 메모리 합).
/// `procs`: 프로세스 번호 → 그 프로세스
fn tree_usage(root: u32, procs: &HashMap<u32, Proc>, children: &HashMap<u32, Vec<u32>>) -> (f32, u64) {
    let (mut cpu, mut memory) = (0.0, 0);
    let mut seen = std::collections::HashSet::new();
    let mut stack = vec![root];
    while let Some(pid) = stack.pop() {
        if !seen.insert(pid) {
            continue; // 번호 재사용으로 고리가 생겨도 멈추지 않게 한다.
        }
        if let Some(&(_, _, c, m)) = procs.get(&pid) {
            cpu += c;
            memory += m;
        }
        stack.extend(children.get(&pid).into_iter().flatten().copied());
    }
    (cpu, memory)
}

/// 주기적으로 사용량을 재서 화면에 알린다.
pub fn start(app: AppHandle) {
    thread::spawn(move || {
        let mut sys = System::new();
        let cores = thread::available_parallelism().map_or(1.0, |n| n.get() as f32);
        let kind = ProcessRefreshKind::nothing().with_cpu().with_memory();
        loop {
            sys.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);

            let procs: HashMap<u32, Proc> = sys
                .processes()
                .iter()
                .map(|(pid, p)| (pid.as_u32(), (p.parent().map(Pid::as_u32), p.start_time(), p.cpu_usage(), p.memory())))
                .collect();
            let children = children_of(&procs.iter().map(|(&pid, p)| (pid, (p.0, p.1))).collect());
            let roots: Vec<(u32, u32)> = app
                .state::<AppState>()
                .sessions
                .lock()
                .unwrap()
                .iter()
                .filter_map(|(&id, session)| Some((id, session.pid()?)))
                .collect();
            let sessions = roots
                .into_iter()
                .map(|(id, pid)| {
                    let (cpu, memory) = tree_usage(pid, &procs, &children);
                    // 프로세스별 값은 코어 하나 기준이라 전체 기준으로 바꾼다.
                    SessionUsage { id, cpu: cpu / cores, memory }
                })
                .collect();

            let _ = app.emit(
                "system-usage",
                UsagePayload { sessions },
            );
            thread::sleep(INTERVAL);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 자손_프로세스까지_합친다() {
        let procs = HashMap::from([
            (1, (None, 100, 1.0, 10)),
            (2, (Some(1), 200, 2.0, 20)),    // 세션 프로그램
            (3, (Some(2), 200, 4.0, 40)),    // 그 자식(같은 초에 만들어짐)
            (4, (Some(3), 0, 8.0, 80)),      // 손자(만든 시각을 모름)
            (5, (Some(1), 300, 16.0, 160)),  // 무관한 프로세스
            (6, (Some(2), 150, 32.0, 320)),  // 번호 2를 쓰던 옛 프로세스의 자식: 세션 프로그램보다 먼저 만들어졌다
            (7, (Some(6), 160, 64.0, 640)),  // 그 자식
        ]);
        let children = children_of(&procs.iter().map(|(&pid, p)| (pid, (p.0, p.1))).collect());
        assert_eq!(tree_usage(2, &procs, &children), (14.0, 140));
        assert_eq!(tree_usage(99, &procs, &children), (0.0, 0));
    }

    #[test]
    fn 셸에서_실행_중인_프로그램을_찾는다() {
        let rows: [(u32, u32, u64, &str); 13] = [
            (10, 1, 100, "powershell.exe"),  // 명령을 기다리는 셸
            (11, 10, 101, "conhost.exe"),
            (20, 1, 100, "PowerShell.EXE"),  // 개발 서버를 띄운 셸
            (21, 20, 110, "node.exe"),
            (22, 21, 111, "esbuild.exe"),    // 프로그램이 다시 띄운 것은 세지 않는다
            (30, 1, 100, "bash.exe"),        // 셸 안의 셸에서 둘을 돌린다
            (31, 30, 101, "bash.exe"),
            (32, 31, 102, "cargo.exe"),
            (33, 31, 102, "Tail.exe"),
            (40, 1, 100, "python.exe"),      // 세션의 프로그램이 셸이 아니다
            (50, 1, 200, "cmd.exe"),
            (51, 50, 150, "notepad.exe"),    // 번호 50을 쓰던 옛 프로세스의 자식
            (60, 60, 100, "cmd.exe"),        // 번호 재사용으로 생긴 고리
        ];
        let names = rows.iter().map(|&(pid, _, _, name)| (pid, name.to_string())).collect();
        let children = children_of(&rows.iter().map(|&(pid, parent, born, _)| (pid, (Some(parent), born))).collect());
        let of = |root| programs(root, &names, &children);
        assert_eq!(of(10), Vec::<String>::new());
        assert_eq!(of(20), ["node"]);
        assert_eq!(of(30), ["Tail", "cargo"]);
        assert_eq!(of(40), ["python"]);
        assert_eq!(of(50), Vec::<String>::new());
        assert_eq!(of(60), Vec::<String>::new());
        assert_eq!(of(99), Vec::<String>::new());
    }
}
