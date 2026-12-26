//! Rust 프로젝트 항목의 순수 로직: 프로세스·화면과 무관한 것만 둔다(앱 쪽은 `cypher-app`의 `rust_ide.rs`).
//!
//! - LSP 프레임(`Content-Length` 머리 + 본문) 읽기·쓰기
//! - Cargo 패키지 이름 검사(`cargo new`가 받아 주는 이름)
//! - Cargo.toml에서 패키지 이름과 `[workspace]` 여부 읽기
//! - 경로 검사: 이름 하나가 Windows에서 쓸 수 있는 이름인지, 한 경로가 다른 경로 안에 있는지(대소문자 무시), `.git` 안인지,
//!   공유 폴더(네트워크)를 가리키는지

use std::io::{self, BufRead, Read};
use std::path::{Component, Path};

// ───────────────────────── LSP 프레임 ─────────────────────────

/// 메시지 본문에 LSP 머리(`Content-Length`)를 씌운다.
pub fn encode_frame(body: &[u8]) -> Vec<u8> {
    let mut out = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    out.extend_from_slice(body);
    out
}

/// 머리 줄 하나의 가장 긴 길이. 이보다 긴 줄은 프레임이 깨진 것으로 본다.
const MAX_HEADER_LINE: usize = 1024;

/// 프레임 하나를 읽어 본문을 돌려준다. 흐름이 깨끗이 끝났으면(프레임 사이에서 끝남) None.
///
/// 머리는 `Content-Length`만 쓰고 나머지(`Content-Type` 등)는 건너뛴다. 본문이 `max`보다 크거나 머리가 깨졌으면
/// `InvalidData` 오류를 돌려준다(그 뒤로는 어디서 다음 프레임이 시작하는지 알 수 없으므로, 부르는 쪽은 읽기를 멈춘다).
pub fn read_frame<R: BufRead>(reader: &mut R, max: usize) -> io::Result<Option<Vec<u8>>> {
    let mut length: Option<usize> = None;
    let mut line = Vec::new();
    let mut first = true;
    loop {
        line.clear();
        let read = reader.by_ref().take(MAX_HEADER_LINE as u64 + 1).read_until(b'\n', &mut line)?;
        if read == 0 {
            if first {
                return Ok(None);
            }
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "LSP 헤더가 끝나기 전에 스트림이 끝났습니다"));
        }
        if line.last() != Some(&b'\n') {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "LSP 헤더 줄이 너무 깁니다"));
        }
        first = false;
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end_matches(['\r', '\n']);
        if text.is_empty() {
            break;
        }
        let Some((name, value)) = text.split_once(':') else {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("LSP 헤더를 읽지 못했습니다: {text}")));
        };
        if name.trim().eq_ignore_ascii_case("content-length") {
            let value: usize = value.trim().parse().map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Content-Length가 숫자가 아닙니다"))?;
            length = Some(value);
        }
    }
    let length = length.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Content-Length가 없습니다"))?;
    if length > max {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("LSP 메시지가 너무 큽니다({length}바이트)")));
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    Ok(Some(body))
}

// ───────────────────────── 패키지 이름 ─────────────────────────

/// Rust 예약어(2021판 기준, 앞으로 쓰려고 남겨 둔 것 포함). `cargo new`는 이런 이름을 받지 않는다.
const KEYWORDS: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "false", "fn", "for", "if", "impl",
    "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super", "trait",
    "true", "type", "unsafe", "use", "where", "while", "abstract", "become", "box", "do", "final", "gen", "macro", "override", "priv",
    "try", "typeof", "unsized", "virtual", "yield",
];

/// Windows가 파일 이름으로 쓰지 못하게 남겨 둔 장치 이름.
const DEVICE_NAMES: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8", "com9", "lpt1", "lpt2", "lpt3", "lpt4",
    "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// 패키지 이름의 문제(받아 줄 수 있으면 None). Cargo의 규칙을 따른다: 영문·숫자·`-`·`_`만, 숫자로 시작하지 않음,
/// 예약어·표준 라이브러리 이름·Cargo가 쓰는 폴더 이름·Windows 장치 이름이 아님.
pub fn crate_name_problem(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        return Some("이름을 입력하세요.");
    }
    if name.len() > 64 {
        return Some("이름이 너무 깁니다(64자까지).");
    }
    if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Some("이름에는 영문·숫자·-·_만 쓸 수 있습니다.");
    }
    if name.starts_with(|c: char| c.is_ascii_digit()) {
        return Some("이름은 숫자로 시작할 수 없습니다.");
    }
    if name.starts_with('-') {
        return Some("이름은 -로 시작할 수 없습니다.");
    }
    if KEYWORDS.contains(&name) {
        return Some("Rust 예약어는 이름으로 쓸 수 없습니다.");
    }
    let lower = name.to_ascii_lowercase();
    if matches!(lower.replace('-', "_").as_str(), "std" | "core" | "alloc" | "proc_macro" | "test") {
        return Some("표준 라이브러리 이름은 쓸 수 없습니다.");
    }
    if matches!(lower.as_str(), "deps" | "examples" | "build" | "incremental") {
        return Some("Cargo가 쓰는 폴더 이름은 쓸 수 없습니다.");
    }
    if DEVICE_NAMES.contains(&lower.as_str()) {
        return Some("Windows에서 예약한 이름(con, nul 등)은 쓸 수 없습니다.");
    }
    None
}

// ───────────────────────── Cargo.toml ─────────────────────────

/// Cargo.toml에서 읽은 것.
#[derive(Debug, Default, PartialEq)]
pub struct Manifest {
    /// `[package] name`. 가상 워크스페이스(패키지가 없는 뿌리)면 None.
    pub package: Option<String>,
    /// `[workspace]`가 있다(워크스페이스 뿌리).
    pub workspace: bool,
}

/// Cargo.toml 글을 읽는다. TOML로 읽지 못하면 오류.
pub fn read_manifest(text: &str) -> Result<Manifest, String> {
    let value: toml::Value = text.parse().map_err(|e: toml::de::Error| format!("Cargo.toml을 읽지 못했습니다: {}", e.message()))?;
    let package = value.get("package").and_then(|p| p.get("name")).and_then(|n| n.as_str()).map(str::to_string);
    let workspace = value.get("workspace").is_some_and(toml::Value::is_table);
    Ok(Manifest { package, workspace })
}

// ───────────────────────── 경로 ─────────────────────────

/// 파일·폴더 이름 하나로 쓸 수 있는지(Windows 기준): 비어 있지 않고, `.`·`..`가 아니고, 금지 글자(`<>:"/\|?*`, 제어 문자)가 없고,
/// 끝이 공백이나 점이 아니고, 장치 이름(`con`, `nul.txt` …)이 아니다.
pub fn plain_name(name: &str) -> bool {
    if name.is_empty() || name == "." || name == ".." || name.len() > 255 {
        return false;
    }
    if name.chars().any(|c| c < ' ' || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')) {
        return false;
    }
    if name.ends_with(' ') || name.ends_with('.') {
        return false;
    }
    let stem = name.split('.').next().unwrap_or("").trim_end().to_ascii_lowercase();
    !DEVICE_NAMES.contains(&stem.as_str())
}

/// 경로를 견줄 조각들(대소문자를 무시하도록 소문자로). 앞붙이(`C:`·`\\?\C:`·UNC)는 같은 꼴로 맞춘다.
fn parts(path: &Path) -> Vec<String> {
    path.components()
        .filter_map(|component| match component {
            Component::Prefix(prefix) => {
                use std::path::Prefix;
                Some(match prefix.kind() {
                    Prefix::VerbatimDisk(letter) | Prefix::Disk(letter) => format!("{}:", (letter as char).to_ascii_lowercase()),
                    Prefix::VerbatimUNC(server, share) | Prefix::UNC(server, share) => {
                        format!("\\\\{}\\{}", server.to_string_lossy().to_lowercase(), share.to_string_lossy().to_lowercase())
                    }
                    _ => prefix.as_os_str().to_string_lossy().to_lowercase(),
                })
            }
            Component::RootDir => None,
            Component::CurDir => Some(".".into()),
            Component::ParentDir => Some("..".into()),
            Component::Normal(name) => Some(name.to_string_lossy().to_lowercase()),
        })
        .collect()
}

/// `path`가 `root`이거나 그 안에 있는지(조각 단위, 대소문자 무시). 두 경로 모두 이미 정규화(canonicalize)된 것이어야 한다.
pub fn within(root: &Path, path: &Path) -> bool {
    let (root, path) = (parts(root), parts(path));
    path.len() >= root.len() && root.iter().zip(&path).all(|(a, b)| a == b)
}

/// `root` 안의 `path`가 `.git` 폴더이거나 그 안에 있는지(`root` 아래 조각만 본다).
pub fn in_git(root: &Path, path: &Path) -> bool {
    let (root, path) = (parts(root), parts(path));
    path.iter().skip(root.len()).any(|part| part == ".git")
}

/// 앞붙이 `\\?\`를 뗀 보통 경로(`\\?\C:\a` → `C:\a`, `\\?\UNC\서버\공유` → `\\서버\공유`). 휴지통처럼 긴 경로 표기를 받지 않는 API에 넘길 때 쓴다.
pub fn plain_path(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        path.to_string()
    }
}

/// 공유 폴더(네트워크)나 장치를 가리키는 경로면 그 `서버\공유`(소문자, 견주는 데 쓴다). 이 컴퓨터의 드라이브 경로면 None.
///
/// `\\서버\공유\…`, `//서버/공유/…`, `\\?\UNC\서버\공유\…`는 공유 폴더, `\\.\…`·`\\?\…`(드라이브 글자가 아닌 것)은 장치로 본다.
/// `\\?\C:\…`는 이 컴퓨터의 드라이브다. 공유 폴더의 경로를 정규화(canonicalize)하거나 열면 Windows가 그 서버에 접속하므로
/// (로그인 정보가 넘어갈 수 있다), 서버가 준 주소·출력의 위치처럼 믿을 수 없는 경로는 정규화하기 전에 이것으로 거른다.
pub fn share_of(path: &str) -> Option<String> {
    let plain = path.replace('/', "\\");
    let rest = plain.strip_prefix(r"\\")?;
    let rest = if let Some(verbatim) = rest.strip_prefix(r"?\") {
        let bytes = verbatim.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return None; // \\?\C:\…
        }
        match verbatim.get(..4) {
            Some(head) if head.eq_ignore_ascii_case(r"UNC\") => &verbatim[4..],
            _ => return Some(format!("?\\{}", verbatim.split('\\').next().unwrap_or("").to_lowercase())),
        }
    } else {
        rest
    };
    let mut parts = rest.split('\\').filter(|part| !part.is_empty());
    let server = parts.next().unwrap_or("");
    let share = parts.next().unwrap_or("");
    Some(format!("{}\\{}", server.to_lowercase(), share.to_lowercase()))
}

// ───────────────────────── cargo 실행 ─────────────────────────

/// cargo에 넘길 인자 수의 한도.
pub const MAX_RUN_ARGS: usize = 64;
/// cargo에 넘길 인자 전체(모든 인자를 이은 것)의 글자 수 한도. Windows 명령 줄은 32,767자까지라 넉넉히 아래로 둔다.
pub const MAX_RUN_CHARS: usize = 8000;

/// cargo 실행(Rust 프로젝트의 [출력] 창)에 넘길 인자들이 쓸 만한지. 문제가 있으면 그 까닭.
/// 인자는 셸을 거치지 않고 cargo에 그대로 넘어가므로 따옴표·`;`·`&` 같은 글자는 문제가 아니다.
/// 막는 것: 빈 목록, 너무 많거나 긴 것, NUL(명령 줄을 자른다), 첫 인자(하위 명령)가 비었거나 `-`로 시작하지 않는데 공백이 든 것.
pub fn run_args_problem(args: &[String]) -> Option<String> {
    let Some(first) = args.first() else {
        return Some("실행할 cargo 명령이 비어 있습니다".into());
    };
    if args.len() > MAX_RUN_ARGS {
        return Some(format!("cargo 인자가 너무 많습니다({MAX_RUN_ARGS}개까지)"));
    }
    if args.iter().map(|arg| arg.chars().count()).sum::<usize>() > MAX_RUN_CHARS {
        return Some(format!("cargo 인자가 너무 깁니다({MAX_RUN_CHARS}자까지)"));
    }
    if args.iter().any(|arg| arg.contains('\0')) {
        return Some("cargo 인자에 쓸 수 없는 글자(NUL)가 있습니다".into());
    }
    if first.trim().is_empty() || (!first.starts_with('-') && !first.starts_with('+') && first.chars().any(char::is_whitespace)) {
        return Some(format!("cargo 하위 명령이 올바르지 않습니다: {first:?}"));
    }
    None
}

/// cargo 실행에 넘겨도 되는 환경 변수 이름인지. 분석 서버가 실행 가능한 것(▶)에 붙여 보내는 환경(`RUST_BACKTRACE` 등)만 받는다:
/// `RUST_`·`CARGO_TERM_`으로 시작하는 이름. `PATH`·`RUSTC_WRAPPER`처럼 다른 프로그램을 끼워 넣을 수 있는 것은 받지 않는다.
pub fn run_env_allowed(name: &str) -> bool {
    let plain = !name.is_empty()
        && name.len() <= 64
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !name.starts_with(|c: char| c.is_ascii_digit());
    plain && (name.starts_with("RUST_") || name.starts_with("CARGO_TERM_"))
}

// ───────────────────────── 시험 ─────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::path::PathBuf;

    #[test]
    fn 프레임을_씌우고_다시_읽는다() {
        let body = r#"{"jsonrpc":"2.0","id":1,"result":"한글"}"#;
        let mut bytes = encode_frame(body.as_bytes());
        bytes.extend(encode_frame(b"{}"));
        let mut reader = Cursor::new(bytes);
        assert_eq!(read_frame(&mut reader, 1 << 20).unwrap().unwrap(), body.as_bytes());
        assert_eq!(read_frame(&mut reader, 1 << 20).unwrap().unwrap(), b"{}");
        assert_eq!(read_frame(&mut reader, 1 << 20).unwrap(), None);
    }

    #[test]
    fn 다른_머리는_건너뛰고_대소문자를_가리지_않는다() {
        let bytes = b"Content-Type: application/vscode-jsonrpc; charset=utf-8\r\ncontent-length: 2\r\n\r\n{}".to_vec();
        let mut reader = Cursor::new(bytes);
        assert_eq!(read_frame(&mut reader, 100).unwrap().unwrap(), b"{}");
    }

    #[test]
    fn 본문이_여러_번에_나눠_와도_읽는다() {
        // BufReader의 버퍼보다 작은 덩이로 나눠 와도(파이프) 본문을 끝까지 읽는다.
        struct Trickle(Vec<u8>, usize);
        impl Read for Trickle {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let n = buf.len().min(3).min(self.0.len() - self.1);
                buf[..n].copy_from_slice(&self.0[self.1..self.1 + n]);
                self.1 += n;
                Ok(n)
            }
        }
        let body = "x".repeat(5000);
        let mut reader = io::BufReader::with_capacity(16, Trickle(encode_frame(body.as_bytes()), 0));
        assert_eq!(read_frame(&mut reader, 1 << 20).unwrap().unwrap(), body.as_bytes());
    }

    #[test]
    fn 깨진_프레임은_오류다() {
        let cases: [&[u8]; 5] = [
            b"Content-Length: 5\r\n\r\n{}",            // 본문이 모자람
            b"Content-Length: x\r\n\r\n{}",            // 숫자가 아님
            b"Content-Type: a\r\n\r\n{}",              // 길이가 없음
            b"garbage\r\n\r\n",                        // 머리 꼴이 아님
            b"Content-Length: 2\r\n",                  // 머리가 끝나지 않음
        ];
        for case in cases {
            assert!(read_frame(&mut Cursor::new(case.to_vec()), 100).is_err(), "{}", String::from_utf8_lossy(case));
        }
        // 너무 큰 본문과 너무 긴 머리 줄
        assert!(read_frame(&mut Cursor::new(b"Content-Length: 101\r\n\r\n".to_vec()), 100).is_err());
        let long = format!("X-Long: {}\r\n\r\n", "a".repeat(5000));
        assert!(read_frame(&mut Cursor::new(long.into_bytes()), 100).is_err());
    }

    #[test]
    fn 패키지_이름을_검사한다() {
        for good in ["hello", "hello_world", "my-app", "a1", "Abc"] {
            assert_eq!(crate_name_problem(good), None, "{good}");
        }
        for bad in ["", "1abc", "-a", "한글", "a b", "a.b", "fn", "struct", "self", "std", "core", "proc-macro", "test", "build", "deps", "con", "NUL"] {
            assert!(crate_name_problem(bad).is_some(), "{bad}");
        }
        assert!(crate_name_problem(&"a".repeat(65)).is_some());
    }

    #[test]
    fn 매니페스트를_읽는다() {
        let m = read_manifest("[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[dependencies]\n").unwrap();
        assert_eq!(m, Manifest { package: Some("demo".into()), workspace: false });
        let m = read_manifest("[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"2\"\n").unwrap();
        assert_eq!(m, Manifest { package: None, workspace: true });
        let m = read_manifest("[package]\nname = 'both' # 주석\n[workspace]\n").unwrap();
        assert_eq!(m, Manifest { package: Some("both".into()), workspace: true });
        assert!(read_manifest("[package\nname=").is_err());
    }

    #[test]
    fn 파일_이름을_검사한다() {
        for good in ["main.rs", "한글.rs", ".gitignore", "a b.txt", "Cargo.toml", "x..y"] {
            assert!(plain_name(good), "{good}");
        }
        for bad in ["", ".", "..", "a/b", "a\\b", "a:b", "a?", "a*", "a|b", "a<b", "a\"b", "끝.", "끝 ", "con", "NUL.txt", "com1.rs", "a\u{1}b"] {
            assert!(!plain_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn 뿌리_안인지_대소문자를_가리지_않고_본다() {
        let root = PathBuf::from(r"C:\Work\Proj");
        assert!(within(&root, Path::new(r"C:\work\proj\src\main.rs")));
        assert!(within(&root, Path::new(r"\\?\C:\WORK\Proj\src")));
        assert!(within(&root, &root));
        assert!(!within(&root, Path::new(r"C:\Work\Proj2\a.rs")));
        assert!(!within(&root, Path::new(r"C:\Work")));
        assert!(!within(&root, Path::new(r"D:\Work\Proj\a.rs")));
        let unc = PathBuf::from(r"\\?\UNC\server\share\proj");
        assert!(within(&unc, Path::new(r"\\server\Share\proj\a.rs")));
    }

    #[test]
    fn git_폴더_안인지_본다() {
        let root = PathBuf::from(r"C:\p");
        assert!(in_git(&root, Path::new(r"C:\p\.git")));
        assert!(in_git(&root, Path::new(r"C:\p\.GIT\config")));
        assert!(in_git(&root, Path::new(r"C:\p\sub\.git\HEAD")));
        assert!(!in_git(&root, Path::new(r"C:\p\.gitignore")));
        assert!(!in_git(&root, Path::new(r"C:\p\src\git.rs")));
        // 뿌리 위쪽의 .git은 따지지 않는다(뿌리가 .git 안에 있을 수는 없지만, 위쪽 조각은 보지 않는다).
        assert!(!in_git(Path::new(r"C:\.git\x"), Path::new(r"C:\.git\x\a.rs")));
    }

    #[test]
    fn cargo_인자를_검사한다() {
        let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(run_args_problem(&args(&["run"])), None);
        assert_eq!(run_args_problem(&args(&["test", "--package", "ide2", "--", "tests::한글_테스트", "--exact"])), None);
        assert_eq!(run_args_problem(&args(&["+nightly", "build"])), None);
        assert_eq!(run_args_problem(&args(&["--version"])), None);
        // 셸을 거치지 않으므로 따옴표·셸 기호는 인자 그대로 넘어간다
        assert_eq!(run_args_problem(&args(&["run", "--", "a b", "\"q\"", "x;y&z"])), None);
        assert!(run_args_problem(&[]).is_some());
        assert!(run_args_problem(&args(&[""])).is_some());
        assert!(run_args_problem(&args(&["run now"])).is_some());
        assert!(run_args_problem(&args(&["run", "a\0b"])).is_some());
        assert!(run_args_problem(&vec!["x".to_string(); MAX_RUN_ARGS + 1]).is_some());
        assert!(run_args_problem(&args(&["run", &"가".repeat(MAX_RUN_CHARS)])).is_some());
    }

    #[test]
    fn cargo_실행의_환경_변수는_정해진_것만_받는다() {
        assert!(run_env_allowed("RUST_BACKTRACE"));
        assert!(run_env_allowed("RUST_LOG"));
        assert!(run_env_allowed("CARGO_TERM_COLOR"));
        assert!(!run_env_allowed("PATH"));
        assert!(!run_env_allowed("RUSTC_WRAPPER"));
        assert!(!run_env_allowed("RUSTFLAGS"));
        assert!(!run_env_allowed("CARGO_HOME"));
        assert!(!run_env_allowed("RUST_A=B"));
        assert!(!run_env_allowed("RUST_가"));
        assert!(!run_env_allowed(""));
    }

    #[test]
    fn 긴_경로_앞붙이를_뗀다() {
        assert_eq!(plain_path(r"\\?\C:\a\b"), r"C:\a\b");
        assert_eq!(plain_path(r"\\?\UNC\srv\share\a"), r"\\srv\share\a");
        assert_eq!(plain_path(r"C:\a"), r"C:\a");
    }

    #[test]
    fn 공유_폴더_경로를_알아본다() {
        assert_eq!(share_of(r"C:\a\b.rs"), None);
        assert_eq!(share_of(r"\\?\C:\a\b.rs"), None);
        assert_eq!(share_of("src/main.rs"), None);
        assert_eq!(share_of(r"\\Host\Share\x.rs").as_deref(), Some(r"host\share"));
        assert_eq!(share_of("//host/share/x.rs").as_deref(), Some(r"host\share"));
        assert_eq!(share_of(r"\\?\UNC\host\SHARE\x.rs").as_deref(), Some(r"host\share"));
        assert_eq!(share_of(r"\\host").as_deref(), Some(r"host\"));
        // 장치 경로도 이 컴퓨터의 드라이브가 아니다
        assert!(share_of(r"\\.\pipe\x").is_some());
        assert!(share_of(r"\\?\GLOBALROOT\Device\x").is_some());
        // 같은 공유인지 견줄 수 있다
        assert_eq!(share_of(r"\\?\UNC\host\share\proj"), share_of(r"\\HOST\share\proj\src\a.rs"));
    }
}
