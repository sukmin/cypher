//! 설정 파일(`%APPDATA%\cypher\config.toml`). 없는 항목은 기본값을 쓴다.

use crate::profile::{self, Profile};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub font: Font,
    pub link: Link,
    pub notify: Notify,
    pub session: Session,
    pub browser: Browser,
    pub window: Window,
    pub ssh: Ssh,
    /// 파일에서는 `[[profile]]`로 쓴다. 읽은 뒤에는 기본 프로필과 합쳐진 전체 목록이다.
    #[serde(rename(deserialize = "profile"))]
    pub profiles: Vec<Profile>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Font {
    pub family: String,
    pub size: u16,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Link {
    /// 참이면 Ctrl을 누른 채 클릭해야 링크가 열린다.
    pub require_ctrl: bool,
    /// 파일을 "열기"할 때 쓸 편집기 명령. 비어 있으면 연결 프로그램으로 연다.
    /// 예: `code -g {file}:{line}:{col}`
    pub editor: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Notify {
    /// 앱 창 안 알림.
    pub in_app: bool,
    /// Windows 알림(창이 뒤에 있을 때).
    pub system: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    /// 다시 시작할 때 이전 세션과 창 배치를 되살린다.
    pub restore: bool,
    /// 세션마다 기억할 지난 출력 줄 수.
    pub scrollback: u32,
    /// PowerShell·cmd 세션이 다른 프로그램과 글자를 주고받을 때 UTF-8을 쓰게 한다(Claude 세션은 해당 없음).
    pub utf8: bool,
    /// Claude 세션이 새로 만든 파일을 그 세션의 워크스페이스에 항목으로 놓을지.
    /// "known": 문서(.md, .txt)·이미지·HTTP 요청·표·HTML만, "all": 그 밖의 글자 파일도 문서로, "off": 놓지 않음.
    pub show_created: String,
    /// Claude 세션이 지금 쓰는 도구(`Edit · main.js`, `Bash · cargo build`)를 사이드바의 그 줄에 보여 줄지.
    /// 켜면 도구를 쓸 때마다 전달 프로그램이 한 번씩 뜬다(도구마다 수십 ms).
    pub activity: bool,
    /// 셸 세션(PowerShell 등)에서 사용자가 직접 띄운 `claude`에도 상태줄·훅·Cypher 도구를 붙일지.
    pub claude_in_shell: bool,
    /// 다시 시작했을 때 세션을 사이드바에만 되살려 두고(쉬는 세션), 사용자가 누른 것만 재개할지.
    /// 끄면 예전처럼 모든 세션을 바로 띄운다.
    pub restore_on_click: bool,
    /// 사이드바의 루트(워크스페이스에 넣지 않은 세션·항목)가 시작하는 폴더. 비어 있으면 사용자 폴더의 `Cypher`.
    pub root_folder: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            font: Font::default(),
            link: Link::default(),
            notify: Notify::default(),
            session: Session::default(),
            browser: Browser::default(),
            window: Window::default(),
            ssh: Ssh::default(),
            profiles: profile::builtin(),
        }
    }
}

impl Default for Font {
    fn default() -> Self {
        Self {
            family: r#""Cascadia Mono", "D2Coding", Consolas, "Malgun Gothic", monospace"#.into(),
            size: 14,
        }
    }
}

impl Default for Notify {
    fn default() -> Self {
        Self { in_app: true, system: true }
    }
}

impl Default for Session {
    fn default() -> Self {
        Self { restore: true, scrollback: 10_000, utf8: true, show_created: "known".into(), activity: true, claude_in_shell: true, restore_on_click: true, root_folder: String::new() }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Browser {
    /// Claude 세션에 Cypher 도구(같은 워크스페이스의 브라우저 조작, 항목 보기 등)를 연결할지.
    pub enabled: bool,
    /// "chrome" 엔진의 브라우저를 처음 띄울 때 여는 주소. 기본은 빈 페이지(Cypher가 스스로 어떤 사이트에도 접속하지 않게).
    pub home: String,
    /// 브라우저 엔진. "webview": 앱에 내장된 웹뷰 창(주소 줄·즐겨찾기 포함, 기본값).
    /// "chrome": 설치된 Chrome·Edge·Chromium을 Cypher 전용 프로필로 띄워 조작한다(다른 OS에서도 쓸 수 있는 방식).
    pub engine: String,
    /// "chrome" 엔진이 쓸 브라우저 실행 파일. 비워 두면 Chrome → Edge → Chromium → Brave 순으로 찾는다.
    pub chrome_path: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Window {
    /// 창을 끌 때 화면 가장자리와 다른 Cypher 창에 달라붙게 할지.
    pub magnet: bool,
    /// 달라붙는 거리(화면 배율 100% 기준 픽셀).
    pub magnet_distance: u32,
}

/// SSH 세션.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Ssh {
    /// "builtin": Cypher에 든 SSH로 접속한다(연결 복제가 다시 인증하지 않는다, 기본값).
    /// "openssh": Windows의 OpenSSH(`ssh.exe`)를 터미널에 띄워 접속한다(예전 방식).
    /// 내장 SSH로도 `~/.ssh/config`에 ProxyJump·ProxyCommand 같은 따르지 못하는 설정이 있으면 그 세션은 OpenSSH로 접속한다.
    pub engine: String,
    /// 서버에서 이만큼(초) 아무것도 오지 않으면 연결이 살아 있는지 물어본다. 0이면 묻지 않는다(내장 SSH만).
    pub keepalive: u64,
}

impl Default for Ssh {
    fn default() -> Self {
        Self { engine: "builtin".into(), keepalive: 30 }
    }
}

impl Ssh {
    /// 내장 SSH를 쓸지(모르는 값은 기본값인 내장으로 본다).
    pub fn builtin(&self) -> bool {
        !self.engine.trim().eq_ignore_ascii_case("openssh")
    }
}

impl Default for Window {
    fn default() -> Self {
        Self { magnet: true, magnet_distance: 14 }
    }
}

impl Default for Browser {
    fn default() -> Self {
        Self { enabled: true, home: "about:blank".into(), engine: "webview".into(), chrome_path: String::new() }
    }
}

/// 처음 실행할 때 만들어 두는 설정 파일. 모든 항목이 주석이라 기본값 그대로 동작한다.
pub const DEFAULT_TEXT: &str = r#"# Cypher 설정. 수정한 뒤 Cypher를 다시 시작하면 적용됩니다.
# 줄 앞의 '#'을 지우면 그 항목이 켜집니다.

# 테마·글꼴·글자 크기는 창 상단 메뉴 "설정 → 모양"에서 바꿉니다. 아래 [font]는 터미널 글꼴의 기본값입니다.
[font]
# family = '"Cascadia Mono", "D2Coding", Consolas, "Malgun Gothic", monospace'
# size = 14

[link]
# 참이면 Ctrl을 누른 채 클릭해야 링크가 열립니다(Ctrl+Shift+클릭: 파일 열기).
# require_ctrl = false
# 파일을 열 때 쓸 편집기. 비워 두면 연결 프로그램으로 엽니다.
# editor = "code -g {file}:{line}:{col}"

[notify]
# in_app = true    # 앱 창 안 알림
# system = true    # Windows 알림(창이 뒤에 있을 때)

[session]
# restore = true       # 다시 시작할 때 이전 세션과 배치를 복원
# restore_on_click = true   # 복원한 세션은 누를 때 재개. false면 모두 바로 시작(SSH는 항상 눌러야 접속)
# scrollback = 10000   # 세션마다 기억할 지난 출력 줄 수
# utf8 = true          # PowerShell·cmd 세션의 문자 인코딩을 UTF-8로 (Claude 세션은 해당 없음)
# Claude 세션이 새로 만든 파일을 그 세션의 워크스페이스에 항목으로 추가.
#   "known": 문서(.md, .txt)·이미지·HTTP 요청(.http)·표(.csv, .tsv)·HTML(.html)만 / "all": 그 밖의 텍스트 파일도 문서로 / "off": 추가하지 않음
#   git이 무시하는 파일과 Cargo·Maven·Gradle의 소스 폴더(src, tests 등)에 든 파일은 추가하지 않음("all"이면 소스 폴더의 파일도 추가).
# show_created = "known"
# Claude 세션이 지금 쓰는 도구(Edit · main.js, Bash · cargo build)를 사이드바의 그 줄에 표시.
#   도구마다 수십 ms가 더 걸립니다. 새로 여는 세션부터 적용됩니다.
# activity = true
# 셸 세션(PowerShell 등)에서 직접 실행한 claude에도 Cypher 기능(완료 알림·Cypher 도구 등)을 연결.
#   새로 여는 셸 세션부터 적용됩니다.
# claude_in_shell = true
# 워크스페이스 없이 루트의 +로 여는 세션·항목이 시작하는 폴더. 비워 두면 사용자 폴더의 Cypher(처음 쓸 때 만듦).
# root_folder = "D:/work/cypher"

[window]
# magnet = true            # 창을 끌 때 화면 가장자리와 다른 Cypher 창에 달라붙기 (Ctrl을 누른 채 끌면 붙지 않음)
# magnet_distance = 14     # 달라붙는 거리(픽셀). 작을수록 잘 떨어집니다

[ssh]
# engine = "builtin"   # "builtin": 내장 SSH / "openssh": Windows의 ssh.exe
# keepalive = 30       # 연결 확인 간격(초). 0이면 끔(내장 SSH만)

[browser]
# enabled = true                      # Claude 세션에 Cypher 도구(브라우저 조작 등)를 연결
# home = "about:blank"                # "chrome" 엔진의 브라우저를 처음 실행할 때 여는 주소(기본은 빈 페이지)
# engine = "webview"                  # "webview": 사이드바의 사이트 항목 / "chrome": 설치된 Chrome·Edge(전용 프로필)
# chrome_path = ""                    # "chrome" 엔진이 쓸 실행 파일. 비우면 Chrome, Edge, Chromium, Brave 순으로 찾음

# 프로필 추가 예시. 기본 프로필(claude, powershell)과 id가 같으면 기본 프로필을 대신합니다.
# [[profile]]
# id = "gitbash"
# label = "Git Bash"
# program = "C:\\Program Files\\Git\\bin\\bash.exe"
# args = ["--login", "-i"]
# claude = false
"#;

impl Config {
    pub fn parse(text: &str) -> Result<Config, String> {
        let mut config: Config = toml::from_str(text).map_err(|e| e.to_string())?;
        // 파일에 [[profile]]이 없으면 기본 목록이 그대로 들어와 있다. 합쳐도 결과는 같다.
        config.profiles = profile::merge(std::mem::take(&mut config.profiles));
        config.font.size = config.font.size.clamp(6, 72);
        // 대/소문자와 앞뒤 공백은 가리지 않고, 모르는 값은 기본값으로 본다.
        config.session.show_created = match config.session.show_created.trim().to_ascii_lowercase().as_str() {
            "off" => "off",
            "all" => "all",
            _ => "known",
        }
        .to_string();
        config.ssh.keepalive = config.ssh.keepalive.min(3600);
        Ok(config)
    }

    /// 설정 파일을 읽는다.
    ///
    /// 사용자의 설정 파일은 버전이 바뀌어도 그대로 쓴다. 이 함수는 파일이 **없을 때만** 기본 파일을
    /// 만들고, 이미 있는 파일은 읽지 못하거나 내용이 잘못됐더라도 절대 고치거나 덮어쓰지 않는다
    /// (그때는 기본값으로 동작하고 오류 설명을 돌려준다). 모르는 항목은 무시하고 빠진 항목은
    /// 기본값을 쓰므로, 예전 버전이나 새 버전에서 만든 파일도 그대로 읽힌다.
    ///
    /// 새 버전에서 늘어난 항목을 참고할 수 있도록, 같은 폴더의 `config.example.toml`은
    /// 실행할 때마다 이 버전의 예시로 맞춰 둔다.
    pub fn load(path: &Path) -> (Config, Option<String>) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
            let example = dir.join("config.example.toml");
            if std::fs::read_to_string(&example).ok().as_deref() != Some(DEFAULT_TEXT) {
                let _ = std::fs::write(example, DEFAULT_TEXT);
            }
        }
        if !path.exists() {
            let _ = std::fs::write(path, DEFAULT_TEXT);
            return (Config::default(), None);
        }
        match std::fs::read(path) {
            Ok(bytes) => {
                // 메모장이 붙인 BOM이나 다른 인코딩의 주석이 있어도 읽을 수 있는 만큼 읽는다.
                let text = String::from_utf8_lossy(&bytes);
                match Config::parse(text.strip_prefix('\u{feff}').unwrap_or(&text)) {
                    Ok(config) => (config, None),
                    Err(err) => (Config::default(), Some(err)),
                }
            }
            Err(err) => (Config::default(), Some(format!("설정 파일을 읽지 못했습니다: {err}"))),
        }
    }

    pub fn profile(&self, id: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 기본_설정_파일은_기본값과_같다() {
        assert_eq!(Config::parse(DEFAULT_TEXT).unwrap(), Config::default());
        assert_eq!(Config::parse("").unwrap(), Config::default());
    }

    #[test]
    fn 일부만_적으면_나머지는_기본값() {
        let config = Config::parse(
            r#"
            [font]
            size = 200
            [link]
            editor = "code -g {file}:{line}:{col}"
            [[profile]]
            id = "powershell"
            label = "파워셸 7"
            program = "pwsh.exe"
            [[profile]]
            id = "gitbash"
            label = "Git Bash"
            program = "bash.exe"
            args = ["-i"]
            "#,
        )
        .unwrap();
        assert_eq!(config.font.size, 72); // 범위를 벗어나면 잘라 낸다.
        assert_eq!(config.font.family, Font::default().family);
        assert!(config.notify.system && config.session.restore);
        assert_eq!(config.profiles.len(), 4);
        assert_eq!(config.profile("powershell").unwrap().program, "pwsh.exe");
        assert_eq!(config.profile("gitbash").unwrap().args, vec!["-i"]);
        assert!(config.profile("claude").unwrap().claude);
        assert!(config.ssh.builtin() && config.ssh.keepalive == 30);
        let old = Config::parse("[ssh]
engine = \" OpenSSH \"
keepalive = 99999
").unwrap();
        assert!(!old.ssh.builtin());
        assert_eq!(old.ssh.keepalive, 3600);
        assert!(Config::parse("[ssh]
engine = \"무엇\"
").unwrap().ssh.builtin());
    }

    #[test]
    fn 있는_설정_파일은_버전이_바뀌어도_그대로_둔다() {
        let dir = std::env::temp_dir().join("cypher-config-keep");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");

        // 없을 때만 기본 파일을 만든다. 예시 파일도 함께 생긴다.
        let (config, error) = Config::load(&path);
        assert!(error.is_none() && config == Config::default());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), DEFAULT_TEXT);
        assert_eq!(std::fs::read_to_string(dir.join("config.example.toml")).unwrap(), DEFAULT_TEXT);

        // 다른 버전이 쓴 파일: 모르는 항목·구역이 있고, 메모장이 BOM을 붙였고, 빠진 항목도 있다.
        let mine = "\u{feff}# 내 설정\n[font]\nsize = 16\nligatures = true\n\n[removed_in_future]\nx = 1\n\n[link]\nrequire_ctrl = true\n";
        std::fs::write(&path, mine).unwrap();
        let (config, error) = Config::load(&path);
        assert!(error.is_none(), "{error:?}");
        assert_eq!((config.font.size, config.link.require_ctrl), (16, true));
        assert!(config.window.magnet); // 파일에 없는 새 항목은 기본값
        assert_eq!(std::fs::read_to_string(&path).unwrap(), mine); // 한 글자도 바뀌지 않는다

        // 내용이 잘못됐거나 글자로 읽을 수 없는 파일도 덮어쓰지 않는다.
        for broken in [&b"[font]\nsize = \"big\"\n"[..], &[0xff, 0xfe, 0x00, 0x41][..]] {
            std::fs::write(&path, broken).unwrap();
            let (config, error) = Config::load(&path);
            assert!(error.is_some() && config == Config::default());
            assert_eq!(std::fs::read(&path).unwrap(), broken);
        }
    }

    #[test]
    fn 만든_파일_놓기_설정은_대소문자를_가리지_않고_모르는_값은_기본값() {
        let value = |text: &str| Config::parse(&format!("[session]\nshow_created = \"{text}\"")).unwrap().session.show_created;
        assert_eq!(value("Off"), "off");
        assert_eq!(value(" ALL "), "all");
        assert_eq!(value("known"), "known");
        assert_eq!(value("끄기"), "known");
        assert_eq!(Config::default().session.show_created, "known");
    }

    #[test]
    fn 잘못된_파일은_오류를_돌려준다() {
        assert!(Config::parse("[font]\nsize = \"큰 글씨\"").is_err());
    }
}
