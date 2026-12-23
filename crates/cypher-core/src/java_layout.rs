//! Maven이 아닌 자바 프로젝트(순수 자바, Eclipse)의 순수 로직. 파일을 찾고 읽는 일은 앱(`java_plain.rs`)이 하고, 여기서는 글만 읽는다.
//!
//! - Eclipse 메타데이터: `.classpath`, `.project`, `.settings\*.prefs`, wst 웹 모듈 설정, facet. IntelliJ `*.iml`의 소스 폴더.
//! - 소스 뿌리 짐작(package 선언과 폴더 견주기), Ant 무늬(excluding·including), JUnit·서블릿 jar 알아보기
//! - 분석용 프로젝트(그림자 프로젝트)의 `.project`·`.classpath`·prefs 글 만들기
//! - 실행 인자 읽기(`--compile`, `--test 클래스#메서드`, `main클래스 인자…`)와 javac 인자 파일

use crate::java_ide::{java_major, parse_xml, Element, CMD_SPECIAL};
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

/// 프로젝트가 적어 둔 상대 경로를 `base`에 붙인다. 전체 경로(드라이브, 공유 폴더, `\`로 시작)면 None.
/// Windows의 `join`은 그런 글을 만나면 앞의 폴더를 버린다: `\\서버\공유`를 그대로 붙여 열면 프로젝트를 열기만 해도(신뢰를 묻기 전에)
/// 그 서버에 접속하고 로그인 정보가 넘어갈 수 있다. 프로젝트의 파일에서 읽은 경로는 모두 이것으로 붙인다.
pub fn join_inside(base: &Path, relative: &str) -> Option<PathBuf> {
    let relative = PathBuf::from(relative.replace('/', "\\"));
    let whole = relative.components().any(|c| matches!(c, Component::Prefix(_) | Component::RootDir));
    (!whole).then(|| base.join(relative))
}

// ───────────────────────── Eclipse 메타데이터 ─────────────────────────

/// `.classpath`의 항목 하나(kind가 src·lib·con·var·output).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClasspathEntry {
    pub kind: String,
    pub path: String,
    pub source: Option<String>,
    pub output: Option<String>,
    pub excluding: Vec<String>,
    pub including: Vec<String>,
    /// Eclipse가 시험 소스로 표시한 것(`<attribute name="test" value="true"/>`).
    pub test: bool,
}

fn patterns(value: Option<&str>) -> Vec<String> {
    value.unwrap_or("").split('|').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect()
}

/// `.classpath`를 읽는다. 맨 위가 `classpath`가 아니면 오류.
pub fn read_classpath(text: &str) -> Result<Vec<ClasspathEntry>, String> {
    let root = parse_xml(text)?;
    if root.name != "classpath" {
        return Err(".classpath의 맨 위 요소가 classpath가 아닙니다".into());
    }
    Ok(root
        .children_named("classpathentry")
        .filter_map(|e| {
            let test = e.child("attributes").is_some_and(|list| list.children_named("attribute").any(|a| a.attr("name") == Some("test") && a.attr("value") == Some("true")));
            Some(ClasspathEntry {
                kind: e.attr("kind")?.to_string(),
                path: e.attr("path")?.to_string(),
                source: e.attr("sourcepath").filter(|s| !s.is_empty()).map(String::from),
                output: e.attr("output").map(String::from),
                excluding: patterns(e.attr("excluding")),
                including: patterns(e.attr("including")),
                test,
            })
        })
        .collect())
}

/// `.project`에서 쓰는 것.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EclipseProject {
    pub name: String,
    pub natures: Vec<String>,
    /// 연결한 폴더·파일: 이름 → 이 컴퓨터의 전체 경로(`\` 구분). 변수가 든 것은 넣지 않는다.
    pub links: HashMap<String, String>,
}

impl EclipseProject {
    /// 웹 모듈(Dynamic Web Project)인지.
    pub fn web(&self) -> bool {
        self.natures.iter().any(|n| n == "org.eclipse.wst.common.modulecore.ModuleCoreNature")
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%').then(|| bytes.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        match hex {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 드라이브 글자로 시작하는 전체 경로(`C:/a`, `file:/C:/a`)를 `\` 구분으로. 아니면(상대·공유 폴더·변수) None.
pub fn drive_path(text: &str) -> Option<String> {
    let plain = match text.strip_prefix("file:") {
        Some(rest) => percent_decode(rest.trim_start_matches('/')),
        None => text.to_string(),
    };
    let bytes = plain.as_bytes();
    (bytes.len() > 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'/' | b'\\')).then(|| plain.replace('/', "\\"))
}

pub fn read_eclipse_project(text: &str) -> Result<EclipseProject, String> {
    let root = parse_xml(text)?;
    if root.name != "projectDescription" {
        return Err(".project의 맨 위 요소가 projectDescription이 아닙니다".into());
    }
    let natures = root.child("natures").map(|n| n.children_named("nature").map(|e| e.text.trim().to_string()).collect()).unwrap_or_default();
    let links = root
        .child("linkedResources")
        .map(|list| {
            list.children_named("link")
                .filter_map(|link| Some((link.text_at("name")?, drive_path(&link.text_at("locationURI").or_else(|| link.text_at("location"))?)?)))
                .collect()
        })
        .unwrap_or_default();
    Ok(EclipseProject { name: root.text_at("name").unwrap_or_default(), natures, links })
}

/// Eclipse prefs(자바 properties 꼴)를 읽는다: `\:`·`\=`·`\ `·`\uXXXX` 풀기, 줄 잇기는 쓰지 않는 것으로 본다.
pub fn read_prefs(text: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for line in text.lines() {
        let line = line.trim_start();
        if line.is_empty() || line.starts_with(['#', '!']) {
            continue;
        }
        let (mut key, mut value, mut in_value) = (String::new(), String::new(), false);
        let mut chars = line.chars();
        while let Some(c) = chars.next() {
            let ch = match c {
                '=' | ':' if !in_value => {
                    in_value = true;
                    continue;
                }
                '\\' => match chars.next() {
                    Some('u') => {
                        let hex: String = chars.by_ref().take(4).collect();
                        u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32).unwrap_or('\u{fffd}')
                    }
                    Some('t') => '\t',
                    Some('n') => '\n',
                    Some(other) => other,
                    None => break,
                },
                other => other,
            };
            if in_value { value.push(ch) } else { key.push(ch) }
        }
        map.insert(key.trim().to_string(), value.trim().to_string());
    }
    map
}

/// prefs의 열쇠·값으로 쓸 글(ASCII만, 특별한 글자는 `\`로).
fn prefs_text(text: &str) -> String {
    let mut out = String::new();
    for unit in text.encode_utf16() {
        match char::from_u32(unit as u32) {
            Some(c) if matches!(c, ':' | '=' | ' ' | '#' | '!' | '\\') => {
                out.push('\\');
                out.push(c);
            }
            Some(c) if c.is_ascii_graphic() => out.push(c),
            _ => out.push_str(&format!("\\u{unit:04x}")),
        }
    }
    out
}

/// JRE 컨테이너(`…JRE_CONTAINER/…/JavaSE-1.8`, `…/jdk1.7.0_80`)에서 자바 판. 이름이 없으면(기본 JRE) None.
pub fn container_java(path: &str) -> Option<u32> {
    let mut parts = path.split('/');
    if parts.next()? != "org.eclipse.jdt.launching.JRE_CONTAINER" {
        return None;
    }
    let name = parts.nth(1)?;
    // `J2SE-1.5`는 이름에 숫자가 있어 `SE-` 뒤를 본다.
    java_major(name.rsplit_once("SE-").map_or_else(|| name.trim_start_matches(|c: char| !c.is_ascii_digit()), |(_, tail)| tail))
}

/// 웹 모듈 설정(`.settings\org.eclipse.wst.common.component`): (웹 폴더들의 상대 경로, 컨텍스트 경로).
pub fn read_web_component(text: &str) -> (Vec<String>, Option<String>) {
    let Ok(root) = parse_xml(text) else { return (Vec::new(), None) };
    let Some(module) = root.child("wb-module") else { return (Vec::new(), None) };
    let mut folders: Vec<(bool, String)> = module
        .children_named("wb-resource")
        .filter(|r| r.attr("deploy-path") == Some("/"))
        .filter_map(|r| Some((r.attr("tag") == Some("defaultRootSource"), r.attr("source-path")?.trim_matches('/').replace('/', "\\"))))
        .collect();
    folders.sort_by_key(|(default, _)| !default);
    let context = module.children_named("property").find(|p| p.attr("name") == Some("context-root")).and_then(|p| p.attr("value")).map(|v| v.trim_matches('/').to_string());
    (folders.into_iter().map(|(_, path)| path).collect(), context)
}

/// facet 설정에서 (웹 모듈의 판 `4.0`, 자바 판 글).
pub fn read_facets(text: &str) -> (Option<String>, Option<String>) {
    let Ok(root) = parse_xml(text) else { return (None, None) };
    let version = |name: &str| root.children_named("installed").find(|f| f.attr("facet") == Some(name)).and_then(|f| f.attr("version")).map(String::from);
    (version("jst.web"), version("java"))
}

/// IntelliJ `*.iml`의 소스 폴더(모듈 폴더 기준 상대 경로 `\` 구분, 시험인지). 자원 폴더는 뺀다.
pub fn read_iml(text: &str) -> Vec<(String, bool)> {
    let Ok(root) = parse_xml(text) else { return Vec::new() };
    let mut out = Vec::new();
    for component in root.children_named("component") {
        for content in component.children_named("content") {
            for folder in content.children_named("sourceFolder") {
                if folder.attr("type").is_some_and(|t| t.contains("resource")) {
                    continue;
                }
                let Some(rest) = folder.attr("url").and_then(|u| u.strip_prefix("file://$MODULE_DIR$")) else { continue };
                if rest.contains("..") {
                    continue;
                }
                out.push((rest.trim_matches('/').replace('/', "\\"), folder.attr("isTestSource") == Some("true")));
            }
        }
    }
    out
}

// ───────────────────────── 종류 이름표 ─────────────────────────

/// 도구 줄의 이름표: `Maven · Spring Boot`, `Maven · Spring · 웹`, `Eclipse · 웹`, `순수 자바`.
pub fn kind_label(kind: &str, spring_boot: bool, spring: bool, web: bool) -> String {
    let mut parts = vec![match kind {
        "maven" => "Maven",
        "eclipse" => "Eclipse",
        "gradle" => "Gradle",
        _ => "순수 자바",
    }];
    if spring_boot {
        parts.push("Spring Boot");
    } else if spring {
        parts.push("Spring");
    }
    if web {
        parts.push("웹");
    }
    parts.join(" · ")
}

// ───────────────────────── 소스 뿌리 ─────────────────────────

/// 주석을 건너뛰고 package 선언을 읽는다. 선언이 없으면 빈 글(기본 패키지), 주석뿐이거나 비어서 알 수 없으면 None.
pub fn package_in(text: &str) -> Option<String> {
    let mut rest = text.trim_start_matches('\u{feff}');
    loop {
        rest = rest.trim_start();
        if let Some(tail) = rest.strip_prefix("//") {
            rest = tail.find('\n').map_or("", |n| &tail[n..]);
        } else if let Some(tail) = rest.strip_prefix("/*") {
            rest = tail.find("*/").map_or("", |n| &tail[n + 2..]);
        } else if rest.starts_with('@') && !rest.starts_with("@interface") {
            // package-info.java의 주석 표시: 이름과 괄호를 건너뛴다.
            let end = rest[1..].find(|c: char| !(c.is_alphanumeric() || matches!(c, '.' | '_' | '$'))).map_or(rest.len(), |n| n + 1);
            rest = rest[end..].trim_start();
            if rest.starts_with('(') {
                rest = rest.find(')').map_or("", |n| &rest[n + 1..]);
            }
        } else {
            break;
        }
    }
    if rest.is_empty() {
        return None;
    }
    let Some(tail) = rest.strip_prefix("package").filter(|t| t.starts_with(char::is_whitespace)) else { return Some(String::new()) };
    let Some(end) = tail.find(';') else { return Some(String::new()) };
    let name: String = tail[..end].chars().filter(|c| !c.is_whitespace()).collect();
    let good = name.split('.').all(|p| !p.is_empty() && p.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$'));
    Some(if good { name } else { String::new() })
}

/// 짐작한 소스 뿌리를 추린다. `named`는 package가 있는 파일들의 (뿌리, 폴더), `bare`는 package가 없는 파일들의 폴더(그 폴더가 뿌리가 된다).
/// package를 빠뜨린 파일 하나 때문에 `src\com\a`가 또 하나의 뿌리가 되면 그 폴더의 정상 클래스가 모두 오류가 된다:
/// 다른 뿌리의 아래에 있으면서 그 뿌리의 패키지 폴더와 겹치는 것은 버린다.
pub fn gather_roots(named: &[(String, String)], bare: &[String]) -> HashMap<String, usize> {
    let mut roots: HashMap<String, usize> = HashMap::new();
    for (root, _) in named {
        *roots.entry(root.clone()).or_default() += 1;
    }
    let under = |path: &str, dir: &str| dir.is_empty() || path.strip_prefix(dir).is_some_and(|rest| rest.starts_with('\\'));
    let folders: std::collections::HashSet<&(String, String)> = named.iter().collect();
    let bare_folders: std::collections::HashSet<&String> = bare.iter().collect();
    let dropped: std::collections::HashSet<&String> =
        bare_folders.iter().copied().filter(|at| folders.iter().any(|(root, folder)| root != *at && under(at, root) && (folder == *at || under(folder, at)))).collect();
    for at in bare.iter().filter(|at| !dropped.contains(at)) {
        *roots.entry(at.clone()).or_default() += 1;
    }
    roots
}

/// 파일의 폴더(뿌리에서의 상대 경로, `\` 구분)와 package에서 소스 뿌리(상대 경로, 뿌리 자신이면 빈 글)를 짐작한다. 맞지 않으면 None.
pub fn source_root(folder: &str, package: &str) -> Option<String> {
    let mut parts: Vec<&str> = folder.split('\\').filter(|p| !p.is_empty()).collect();
    for name in package.split('.').filter(|p| !p.is_empty()).rev() {
        if parts.pop()? != name {
            return None;
        }
    }
    Some(parts.join("\\"))
}

/// 짐작한 소스 뿌리들(상대 경로 → 파일 수) 가운데 쓸 것. 잘 알려진 자리(`src\main\java`, `src`, …)가 있으면 그것과 `src` 아래의 것만 쓴다
/// (백업해 둔 사본 폴더의 같은 클래스가 섞이지 않게). (상대 경로, 시험인지)를 이름 차례로 돌려준다.
pub fn choose_roots(found: &HashMap<String, usize>) -> Vec<(String, bool)> {
    let lower = |s: &str| s.to_lowercase();
    let known = |s: &str| matches!(lower(s).as_str(), "src" | "test" | "tests") || lower(s).starts_with("src\\");
    let is_test = |s: &str| {
        let s = lower(s);
        matches!(s.as_str(), "test" | "tests" | "src\\test" | "src\\tests") || s.starts_with("src\\test\\") || s.starts_with("test\\")
    };
    let main = found.keys().any(|r| known(r) && !is_test(r));
    let mut out: Vec<(String, bool)> = found.keys().filter(|r| !main || known(r)).map(|r| (r.clone(), is_test(r))).collect();
    out.sort();
    out
}

/// Ant 무늬(`**/*.java`, `gen/`, `com/a?/X.java`)가 상대 경로(`/` 구분)에 맞는지. 끝이 `/`면 그 아래 전부.
pub fn ant_match(pattern: &str, path: &str) -> bool {
    /// 여러 개에 맞는 것(`any`)이 든 무늬를 견준다. 마지막으로 만난 `any`로만 되돌아가므로 드는 시간이 두 길이의 곱을 넘지 않는다.
    fn glob<P, S>(p: &[P], s: &[S], any: impl Fn(&P) -> bool, same: impl Fn(&P, &S) -> bool) -> bool {
        let (mut i, mut j) = (0, 0);
        let mut back: Option<(usize, usize)> = None;
        while j < s.len() {
            if i < p.len() && any(&p[i]) {
                back = Some((i + 1, j));
                i += 1;
            } else if i < p.len() && same(&p[i], &s[j]) {
                i += 1;
                j += 1;
            } else if let Some((after, taken)) = back {
                back = Some((after, taken + 1));
                (i, j) = (after, taken + 1);
            } else {
                return false;
            }
        }
        p[i..].iter().all(any)
    }
    let full = if pattern.ends_with('/') { format!("{pattern}**") } else { pattern.to_string() };
    let split = |t: &str| t.split('/').filter(|x| !x.is_empty()).map(|x| x.chars().collect::<Vec<char>>()).collect::<Vec<_>>();
    let segment = |p: &Vec<char>, s: &Vec<char>| glob(p, s, |c| *c == '*', |c, x| *c == '?' || x.to_lowercase().eq(c.to_lowercase()));
    glob(&split(&full), &split(path), |p| p.as_slice() == ['*', '*'], segment)
}

// ───────────────────────── 라이브러리 알아보기 ─────────────────────────

/// 소스·문서 jar인지(클래스패스에 넣지 않는다).
pub fn is_source_jar(name: &str) -> bool {
    let name = name.to_lowercase();
    ["-sources.jar", "-source.jar", "-src.jar", "-javadoc.jar", "-doc.jar", "-docs.jar"].iter().any(|end| name.ends_with(end))
}

/// 서블릿 API가 든 jar 이름인지(`servlet-api.jar`, `javax.servlet-api-4.0.1.jar`, `jakarta.servlet-api…`, 톰캣 embed, Java EE API).
pub fn is_servlet_jar(name: &str) -> bool {
    let name = name.to_lowercase();
    name.contains("servlet-api") || name.contains("servlet_api") || name.starts_with("servlet") || (name.starts_with("javax.servlet") && !name.contains("jsp") && !name.contains("jstl")) || name.starts_with("tomcat-embed-core") || name.starts_with("javaee-api") || name.starts_with("jakartaee-api")
}

/// 테스트를 돌릴 수 있는 것: `junit5`(ConsoleLauncher가 든 jar) → `junit4`(junit 4와 hamcrest) → 빈 글.
pub fn junit_kind(names: &[String]) -> &'static str {
    let has = |test: &dyn Fn(&str) -> bool| names.iter().any(|n| test(&n.to_lowercase()));
    if has(&|n| n.starts_with("junit-platform-console-standalone")) {
        return "junit5";
    }
    let four = has(&|n| n == "junit.jar" || n.starts_with("junit-4") || n.starts_with("junit4") || n.starts_with("org.junit_4"));
    if four && has(&|n| n.contains("hamcrest")) { "junit4" } else { "" }
}

/// ConsoleLauncher의 판이 `execute` 하위 명령을 아는지(1.10부터).
pub fn console_execute(name: &str) -> bool {
    let version = name.to_lowercase();
    let mut parts = version.trim_start_matches("junit-platform-console-standalone").trim_start_matches('-').split(['.', '-']).map(|p| p.parse::<u32>().ok());
    match (parts.next().flatten(), parts.next().flatten()) {
        (Some(1), Some(minor)) => minor >= 10,
        (Some(major), _) => major > 1,
        _ => true,
    }
}

// ───────────────────────── 분석용 프로젝트(그림자) ─────────────────────────

/// 소스 폴더 하나(전체 경로, `\` 구분).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SourceDir {
    pub path: String,
    /// 프로젝트 폴더에서 본 상대 경로(뿌리면 빈 글, 프로젝트 밖이면 전체 경로).
    pub relative: String,
    pub test: bool,
    #[serde(skip)]
    pub excluding: Vec<String>,
    #[serde(skip)]
    pub including: Vec<String>,
}

impl SourceDir {
    /// 이 소스 폴더에서 본 상대 경로(`/` 구분)의 파일이 드는지.
    pub fn takes(&self, relative: &str) -> bool {
        (self.including.is_empty() || self.including.iter().any(|p| ant_match(p, relative))) && !self.excluding.iter().any(|p| ant_match(p, relative))
    }
}

/// 겹친 소스 폴더: 바깥 폴더에서 안쪽 폴더를 뺀다(같은 클래스가 두 번 들지 않게). 같은 폴더는 하나만 둔다.
pub fn separate_sources(list: &mut Vec<SourceDir>) {
    let key = |s: &SourceDir| s.path.trim_end_matches('\\').to_lowercase();
    let mut seen = std::collections::HashSet::new();
    list.retain(|s| seen.insert(key(s)));
    let all: Vec<(String, String)> = list.iter().map(|s| (key(s), s.path.trim_end_matches('\\').to_string())).collect();
    for source in list.iter_mut() {
        let own = format!("{}\\", key(source));
        for (other, path) in &all {
            if other.starts_with(&own) {
                // 소문자로 바꾼 글의 길이는 원래와 다를 수 있어 조각 수로 자른다.
                let depth = source.path.trim_end_matches('\\').split('\\').count();
                let inside = path.split('\\').skip(depth).collect::<Vec<_>>().join("/");
                source.excluding.push(format!("{inside}/"));
            }
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Library {
    pub path: String,
    pub source: Option<String>,
}

fn attr_text(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// 파일 경로 → `file:/C:/a%20b`.
fn file_uri(path: &str) -> String {
    let mut out = String::from("file:/");
    for b in path.replace('\\', "/").bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b':' | b'-' | b'_' | b'.' | b'~') { out.push(b as char) } else { out.push_str(&format!("%{b:02X}")) }
    }
    out
}

/// 분석용 프로젝트에 넣을 것.
#[derive(Debug, Default, Clone)]
pub struct Shadow {
    pub name: String,
    pub sources: Vec<SourceDir>,
    pub libraries: Vec<Library>,
    /// 그대로 넘길 컨테이너(서버가 푸는 것: JUnit).
    pub containers: Vec<String>,
    /// 자바 판(문법·클래스 파일의 판).
    pub java: u32,
    /// 프로젝트 전체의 인코딩과, 그와 다른 파일들((소스 폴더 자리, `/` 구분 상대 경로), 인코딩).
    pub encoding: String,
    pub file_encodings: Vec<(usize, String, String)>,
    /// 사용자의 `org.eclipse.jdt.core.prefs`(컴파일러 경고 설정 등). 자바 판은 `java`로 덮는다.
    pub prefs: HashMap<String, String>,
}

/// 분석 서버가 아는 실행 환경 이름의 자바 판 글(8 → `1.8`, 17 → `17`).
fn java_text(java: u32) -> String {
    if java <= 8 { format!("1.{java}") } else { java.to_string() }
}

/// 분석용 프로젝트의 파일들(상대 경로 `/` 구분, 글). 사용자의 폴더에는 아무것도 쓰지 않고, 소스 폴더는 연결(linkedResources)한다.
pub fn shadow_files(shadow: &Shadow) -> Vec<(String, String)> {
    let links: String = shadow
        .sources
        .iter()
        .enumerate()
        .map(|(i, s)| format!("\t\t<link>\n\t\t\t<name>src{i}</name>\n\t\t\t<type>2</type>\n\t\t\t<locationURI>{}</locationURI>\n\t\t</link>\n", file_uri(&s.path)))
        .collect();
    let project = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<projectDescription>\n\t<name>{}</name>\n\t<buildSpec>\n\t\t<buildCommand>\n\t\t\t<name>org.eclipse.jdt.core.javabuilder</name>\n\t\t</buildCommand>\n\t</buildSpec>\n\t<natures>\n\t\t<nature>org.eclipse.jdt.core.javanature</nature>\n\t</natures>\n\t<linkedResources>\n{links}\t</linkedResources>\n</projectDescription>\n",
        attr_text(&shadow.name)
    );
    let mut classpath = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<classpath>\n");
    for (i, s) in shadow.sources.iter().enumerate() {
        let list = |name: &str, items: &[String]| if items.is_empty() { String::new() } else { format!(" {name}=\"{}\"", attr_text(&items.join("|"))) };
        // module-info.java는 뺀다: 모듈이 되면 클래스패스의 jar를 보지 못한다.
        let mut excluding = s.excluding.clone();
        excluding.push("module-info.java".into());
        classpath.push_str(&format!("\t<classpathentry kind=\"src\" path=\"src{i}\"{}{}/>\n", list("including", &s.including), list("excluding", &excluding)));
    }
    // 라이브러리는 늘 클래스패스에 둔다(module-info.java를 뺐으니 모듈 경로에 있으면 보이지 않는다).
    let plain = "><attributes><attribute name=\"module\" value=\"false\"/></attributes></classpathentry>\n";
    let environment = match shadow.java {
        5 => "J2SE-1.5".to_string(),
        java => format!("JavaSE-{}", java_text(java)),
    };
    classpath.push_str(&format!("\t<classpathentry kind=\"con\" path=\"org.eclipse.jdt.launching.JRE_CONTAINER/org.eclipse.jdt.internal.debug.ui.launcher.StandardVMType/{environment}\"{plain}"));
    for container in &shadow.containers {
        classpath.push_str(&format!("\t<classpathentry kind=\"con\" path=\"{}\"/>\n", attr_text(container)));
    }
    for lib in &shadow.libraries {
        let source = lib.source.as_ref().map(|s| format!(" sourcepath=\"{}\"", attr_text(&s.replace('\\', "/")))).unwrap_or_default();
        classpath.push_str(&format!("\t<classpathentry kind=\"lib\" path=\"{}\"{source}{plain}", attr_text(&lib.path.replace('\\', "/"))));
    }
    classpath.push_str("\t<classpathentry kind=\"output\" path=\"bin\"/>\n</classpath>\n");

    let mut prefs: Vec<(String, String)> = shadow
        .prefs
        .iter()
        .filter(|(k, _)| k.starts_with("org.eclipse.jdt.core.compiler.problem.") || k.starts_with("org.eclipse.jdt.core.formatter."))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let version = java_text(shadow.java);
    for key in ["compliance", "source", "codegen.targetPlatform"] {
        prefs.push((format!("org.eclipse.jdt.core.compiler.{key}"), version.clone()));
    }
    prefs.sort();
    let lines = |items: Vec<(String, String)>| -> String {
        std::iter::once("eclipse.preferences.version=1\n".to_string()).chain(items.into_iter().map(|(k, v)| format!("{}={}\n", prefs_text(&k), prefs_text(&v)))).collect()
    };
    let mut encodings = vec![("encoding/<project>".to_string(), shadow.encoding.clone())];
    encodings.extend(shadow.file_encodings.iter().map(|(i, path, encoding)| (format!("encoding//src{i}/{path}"), encoding.clone())));
    vec![
        (".project".into(), project),
        (".classpath".into(), classpath),
        (".settings/org.eclipse.jdt.core.prefs".into(), lines(prefs)),
        (".settings/org.eclipse.core.resources.prefs".into(), lines(encodings)),
    ]
}

// ───────────────────────── 실행 ─────────────────────────

/// 실행할 것.
#[derive(Debug, Clone, PartialEq)]
pub enum RunWhat {
    Compile,
    /// main 클래스와 프로그램 인자.
    Main(String, Vec<String>),
    /// 테스트 클래스와(있으면) 메서드.
    Test(String, Option<String>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunRequest {
    pub what: RunWhat,
    /// 소스의 인코딩(`-encoding MS949`). 없으면 알아본다.
    pub encoding: Option<String>,
    /// 자바에 줄 선택 사항(`-Xmx1g`, `-Dkey=값`).
    pub java: Vec<String>,
}

fn class_name(text: &str) -> bool {
    text.len() <= 500 && text.split('.').all(|p| p.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_' || c == '$') && p.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$'))
}

/// 명령 해석기(cmd.exe)를 거쳐 자바에 넘길 인자들의 문제(없으면 None). 그것이 다르게 읽는 글자는 받지 않는다(Maven과 같다).
pub fn args_problem(args: &[String]) -> Option<String> {
    if args.len() > 64 || args.iter().map(|a| a.chars().count()).sum::<usize>() > 4000 {
        return Some("실행 인자가 너무 많거나 깁니다".into());
    }
    args.iter().find_map(|arg| {
        if arg.is_empty() || arg.chars().any(char::is_control) {
            return Some("빈 인자나 제어 문자가 든 인자는 넘기지 않습니다".into());
        }
        if let Some(bad) = arg.chars().find(|c| CMD_SPECIAL.contains(c)) {
            return Some(format!("실행 인자에 이 글자는 쓸 수 없습니다: {bad} (명령 해석기가 다르게 읽습니다)"));
        }
        // 끝의 역슬래시는 감싼 따옴표를 삼킨다.
        (arg.contains(char::is_whitespace) && arg.ends_with('\\')).then(|| format!("공백이 든 인자는 \\로 끝날 수 없습니다: {arg}"))
    })
}

/// 실행 인자를 읽는다: `[-encoding 이름] --compile` | `[-encoding 이름] --test 클래스[#메서드]` | `[-encoding 이름] [-X…] main클래스 [인자…]`.
pub fn parse_run(args: &[String]) -> Result<RunRequest, String> {
    if let Some(problem) = args_problem(args) {
        return Err(problem);
    }
    let (mut encoding, mut java) = (None, Vec::new());
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "-encoding" => {
                let name = rest.next().filter(|n| n.len() <= 40 && n.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))).ok_or("-encoding 뒤에 인코딩 이름을 적어 주세요(예: -encoding MS949)")?;
                encoding = Some(name.clone());
            }
            "--compile" => return Ok(RunRequest { what: RunWhat::Compile, encoding, java }),
            "--test" => {
                let target = rest.next().ok_or("테스트할 클래스를 적어 주세요")?;
                let (class, method) = target.split_once('#').map_or((target.as_str(), None), |(c, m)| (c, Some(m)));
                if !class_name(class) || method.is_some_and(|m| !class_name(m) || m.contains('.')) {
                    return Err(format!("테스트할 클래스 이름이 올바르지 않습니다: {target}"));
                }
                return Ok(RunRequest { what: RunWhat::Test(class.into(), method.map(String::from)), encoding, java });
            }
            "-jar" | "-cp" | "-classpath" | "--class-path" | "-p" | "--module-path" | "-m" | "--module" => {
                return Err(format!("이 선택 사항은 쓸 수 없습니다: {arg} (클래스패스는 Cypher가 정합니다)"));
            }
            flag if flag.starts_with('-') => java.push(flag.to_string()),
            class if class_name(class) => return Ok(RunRequest { what: RunWhat::Main(class.into(), rest.cloned().collect()), encoding, java }),
            other => return Err(format!("main 클래스 이름이 올바르지 않습니다: {other} (예: com.example.Main)")),
        }
    }
    Err("실행할 main 클래스를 적어 주세요(예: com.example.Main 인자1)".into())
}

/// javac의 `-source`·`-target`에 줄 판: 그 JDK가 받는 가장 낮은 판보다 낮으면 올린다(9~11은 6, 12~19는 7, 20부터 8).
/// JDK의 판과 같으면 None(적지 않는다).
pub fn javac_level(level: u32, jdk: u32) -> Option<String> {
    let least = match jdk {
        0..=8 => 5,
        9..=11 => 6,
        12..=19 => 7,
        _ => 8,
    };
    let level = level.max(least);
    (level != jdk).then(|| java_text(level))
}

/// javac 인자 파일의 글: 한 줄에 하나, 큰따옴표로 감싸고 `\`는 `/`로(따옴표 안의 `\`는 이스케이프다. JDK 8도 같다).
pub fn argfile(args: &[String]) -> String {
    args.iter().map(|a| format!("\"{}\"\n", a.replace('\\', "/").replace('"', "\\\""))).collect()
}

/// CLASSPATH의 글. 너무 길면(환경 변수의 한도) jar를 폴더의 `*`로 묶는다.
pub fn classpath_text(entries: &[String]) -> String {
    let full = entries.join(";");
    if full.encode_utf16().count() < 30_000 {
        return full;
    }
    let mut out: Vec<String> = Vec::new();
    for entry in entries {
        let short = match entry.rsplit_once('\\') {
            Some((dir, name)) if name.to_lowercase().ends_with(".jar") => format!("{dir}\\*"),
            _ => entry.clone(),
        };
        if !out.contains(&short) {
            out.push(short);
        }
    }
    out.join(";")
}

/// 새 "순수 자바" 프로젝트의 파일들.
pub fn plain_template(name: &str) -> Vec<(String, String)> {
    vec![
        ("src/Main.java".into(), "public class Main {\n\n    public static void main(String[] args) {\n        System.out.println(\"안녕하세요, Java!\");\n    }\n}\n".into()),
        ("README.md".into(), format!("# {name}\n\n소스는 `src`, 라이브러리(jar)는 `lib` 폴더에 넣습니다.\n")),
        (".gitignore".into(), "/bin/\n/out/\n*.class\n".into()),
    ]
}

/// pom.xml의 의존성(또는 부모·의존성 관리)에 Spring Framework가 있는지.
pub fn uses_spring(project: &Element) -> bool {
    let list = |path: &str| project.path(path).into_iter().flat_map(|l| l.children_named("dependency"));
    list("dependencies").chain(list("dependencyManagement/dependencies")).any(|d| d.text_at("groupId").as_deref() == Some("org.springframework"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(list: &[&str]) -> Vec<String> {
        list.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn 이클립스_클래스패스를_읽는다() {
        let text = r#"<?xml version="1.0"?><classpath>
            <classpathentry excluding="gen/|**/Old*.java" kind="src" path="src"/>
            <classpathentry kind="src" output="bin-test" path="test"><attributes><attribute name="test" value="true"/></attributes></classpathentry>
            <classpathentry kind="con" path="org.eclipse.jdt.launching.JRE_CONTAINER/x.StandardVMType/JavaSE-1.8"/>
            <classpathentry kind="lib" path="lib/a &amp; b.jar" sourcepath="lib/a-src.zip"/>
            <classpathentry kind="output" path="bin"/></classpath>"#;
        let list = read_classpath(text).unwrap();
        assert_eq!(list.len(), 5);
        assert_eq!(list[0].excluding, s(&["gen/", "**/Old*.java"]));
        assert!(list[1].test && list[1].output.as_deref() == Some("bin-test"));
        assert_eq!(container_java(&list[2].path), Some(8));
        assert_eq!((list[3].path.as_str(), list[3].source.as_deref()), ("lib/a & b.jar", Some("lib/a-src.zip")));
        assert!(read_classpath("<project/>").is_err());
    }

    #[test]
    fn jre_컨테이너의_판() {
        let of = |tail: &str| container_java(&format!("org.eclipse.jdt.launching.JRE_CONTAINER{tail}"));
        assert_eq!(of("/x.StandardVMType/JavaSE-17"), Some(17));
        assert_eq!(of("/x.StandardVMType/J2SE-1.5"), Some(5));
        assert_eq!(of("/x.StandardVMType/jdk1.7.0_80"), Some(7));
        assert_eq!(of(""), None);
        assert_eq!(container_java("org.eclipse.jst.j2ee.internal.web.container"), None);
    }

    #[test]
    fn 이클립스_프로젝트와_연결한_폴더() {
        let p = read_eclipse_project(
            "<projectDescription><name>쇼핑</name><natures><nature>org.eclipse.wst.common.modulecore.ModuleCoreNature</nature></natures>\
             <linkedResources><link><name>shared</name><type>2</type><locationURI>file:/C:/a%20b/src</locationURI></link>\
             <link><name>var</name><type>2</type><locationURI>PARENT-1-PROJECT_LOC/x</locationURI></link></linkedResources></projectDescription>",
        )
        .unwrap();
        assert!(p.web());
        assert_eq!(p.name, "쇼핑");
        assert_eq!(p.links, HashMap::from([("shared".to_string(), "C:\\a b\\src".to_string())]));
        assert_eq!(drive_path("//server/share"), None);
    }

    #[test]
    fn prefs를_읽는다() {
        let p = read_prefs("#x\neclipse.preferences.version=1\nencoding/<project>=MS949\nencoding//src/a\\ b/\\uac00.java=UTF-8\n");
        assert_eq!(p["encoding/<project>"], "MS949");
        assert_eq!(p["encoding//src/a b/가.java"], "UTF-8");
        assert_eq!(prefs_text("a b/가"), "a\\ b/\\uac00");
    }

    #[test]
    fn 웹_모듈과_facet() {
        let (folders, context) = read_web_component(
            r#"<project-modules><wb-module deploy-name="shop"><wb-resource deploy-path="/" source-path="/target/m2e-wtp"/><wb-resource deploy-path="/" source-path="/WebContent" tag="defaultRootSource"/>
            <wb-resource deploy-path="/WEB-INF/classes" source-path="/src"/><property name="context-root" value="/shop"/></wb-module></project-modules>"#,
        );
        assert_eq!(folders, s(&["WebContent", "target\\m2e-wtp"]));
        assert_eq!(context.as_deref(), Some("shop"));
        assert_eq!(read_facets(r#"<faceted-project><installed facet="java" version="1.8"/><installed facet="jst.web" version="4.0"/></faceted-project>"#), (Some("4.0".into()), Some("1.8".into())));
    }

    #[test]
    fn iml의_소스_폴더() {
        let list = read_iml(
            r#"<module><component name="NewModuleRootManager"><content url="file://$MODULE_DIR$">
            <sourceFolder url="file://$MODULE_DIR$/src/java" isTestSource="false"/><sourceFolder url="file://$MODULE_DIR$/test" isTestSource="true"/>
            <sourceFolder url="file://$MODULE_DIR$/res" type="java-resource"/><sourceFolder url="file://$MODULE_DIR$/../x" isTestSource="false"/></content></component></module>"#,
        );
        assert_eq!(list, vec![("src\\java".to_string(), false), ("test".to_string(), true)]);
    }

    #[test]
    fn 패키지와_소스_뿌리() {
        let package_of = |text: &str| package_in(text).unwrap();
        assert_eq!(package_of("/* 저작권 */\n// 한 줄\npackage com . example ;\nclass A{}"), "com.example");
        assert_eq!(package_of("@Deprecated(since=\"1\") package a.b;"), "a.b");
        assert_eq!(package_of("import x.Y;\nclass packageA {}"), "");
        assert_eq!(package_of("public class 가 {}"), "");
        assert_eq!(package_in("\u{feff}\n// class A {}\n/* 끝나지 않은"), None);
        assert_eq!(package_in(""), None);
        assert_eq!(source_root("src\\com\\example", "com.example").as_deref(), Some("src"));
        assert_eq!(source_root("", "").as_deref(), Some(""));
        assert_eq!(source_root("com", "org"), None);
        assert_eq!(source_root("", "a"), None);
    }

    #[test]
    fn 상대_경로만_붙인다() {
        let base = Path::new("C:\\p");
        assert_eq!(join_inside(base, "a/b.jar"), Some(PathBuf::from("C:\\p\\a\\b.jar")));
        assert_eq!(join_inside(base, "../q"), Some(PathBuf::from("C:\\p\\..\\q")));
        assert_eq!(join_inside(base, ""), Some(base.join("")));
        for bad in ["\\\\server\\share\\x", "//server/share", "/\\server/share", "\\\\?\\UNC\\server\\share", "\\\\.\\pipe\\x", "D:\\x", "D:x", "\\x", "/x"] {
            assert_eq!(join_inside(base, bad), None, "{bad}");
        }
    }

    #[test]
    fn package가_없는_파일은_패키지_폴더를_뿌리로_만들지_않는다() {
        let of = |named: &[(&str, &str)], bare: &[&str]| {
            let named: Vec<_> = named.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
            let mut roots: Vec<_> = gather_roots(&named, &bare.iter().map(|s| s.to_string()).collect::<Vec<_>>()).into_keys().collect();
            roots.sort();
            roots
        };
        assert_eq!(of(&[("src", "src\\com\\a")], &["src\\com\\a", "src\\com", "src\\com\\ab"]), ["src", "src\\com\\ab"]);
        assert_eq!(of(&[("source", "source\\a")], &["", "source"]), ["", "source"]);
        assert_eq!(of(&[("", "a")], &["a", ""]), [""]);
        assert_eq!(of(&[], &["src"]), ["src"]);
    }

    #[test]
    fn 소스_뿌리_고르기() {
        let of = |list: &[&str]| choose_roots(&list.iter().map(|x| (x.to_string(), 1)).collect());
        assert_eq!(of(&["src", "backup\\src", "test"]), vec![("src".into(), false), ("test".into(), true)]);
        assert_eq!(of(&["src\\main\\java", "src\\test\\java"]), vec![("src\\main\\java".into(), false), ("src\\test\\java".into(), true)]);
        assert_eq!(of(&["", "test"]), vec![("".into(), false), ("test".into(), true)]);
        assert_eq!(of(&["WebContent\\WEB-INF\\src"]), vec![("WebContent\\WEB-INF\\src".into(), false)]);
    }

    #[test]
    fn ant_무늬() {
        assert!(ant_match("gen/", "gen/a/B.java"));
        assert!(!ant_match("gen/", "src/gen/B.java"));
        assert!(ant_match("**/Old*.java", "a/b/OldOne.java"));
        assert!(ant_match("com/a?/*.java", "com/ab/X.java"));
        assert!(!ant_match("*.java", "a/X.java"));
        assert!(ant_match("**", "a/X.java") && ant_match("**/*.java", "X.java") && ant_match("a/**/b/**/*.java", "a/x/b/y/b/z/C.java"));
        assert!(!ant_match("a/**/b/*.java", "a/x/b/y/C.java") && ant_match("gen/**", "gen") && !ant_match("gen/a", "gen"));
        assert!(ant_match("**/가*나.JAVA", "x/가다나.java"));
        // 되풀이된 무늬에서 시간이 폭발하지 않는다.
        let start = std::time::Instant::now();
        assert!(!ant_match(&format!("{}b", "*a".repeat(30)), &"a".repeat(200)));
        assert!(!ant_match(&format!("{}b", "**/a/".repeat(30)), &"a/".repeat(200)));
        assert!(start.elapsed().as_secs() < 2);
    }

    #[test]
    fn 겹친_소스_폴더는_안쪽을_뺀다() {
        let dir = |p: &str| SourceDir { path: p.into(), ..Default::default() };
        let mut list = vec![dir("C:\\p"), dir("C:\\p\\src\\main"), dir("c:\\P\\"), dir("C:\\pq")];
        separate_sources(&mut list);
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].excluding, s(&["src/main/"]));
        assert!(list[0].takes("A.java") && !list[0].takes("src/main/B.java"));
        assert!(list[1].excluding.is_empty());
    }

    #[test]
    fn 라이브러리_이름() {
        assert!(is_source_jar("gson-2.15.0-sources.jar") && !is_source_jar("gson-2.15.0.jar"));
        assert!(is_servlet_jar("servlet-api.jar") && is_servlet_jar("jakarta.servlet-api-6.1.0.jar") && !is_servlet_jar("gson.jar"));
        assert!(is_servlet_jar("javax.servlet_3.0.0.jar") && !is_servlet_jar("javax.servlet.jsp-api-2.3.3.jar") && !is_servlet_jar("javax.servlet.jsp.jstl-1.2.1.jar"));
        assert_eq!(junit_kind(&s(&["junit-4.13.2.jar", "hamcrest-core-1.3.jar"])), "junit4");
        assert_eq!(junit_kind(&s(&["junit-4.13.2.jar"])), "");
        assert_eq!(junit_kind(&s(&["junit-platform-console-standalone-1.11.0.jar", "junit-4.13.2.jar"])), "junit5");
        assert!(console_execute("junit-platform-console-standalone-1.10.2.jar") && console_execute("junit-platform-console-standalone-6.0.1.jar"));
        assert!(!console_execute("junit-platform-console-standalone-1.9.3.jar"));
    }

    #[test]
    fn 이름표() {
        assert_eq!(kind_label("maven", true, true, false), "Maven · Spring Boot");
        assert_eq!(kind_label("maven", false, true, true), "Maven · Spring · 웹");
        assert_eq!(kind_label("eclipse", false, false, true), "Eclipse · 웹");
        assert_eq!(kind_label("plain", false, false, false), "순수 자바");
    }

    #[test]
    fn 분석용_프로젝트의_글() {
        let files: HashMap<String, String> = shadow_files(&Shadow {
            name: "a&b".into(),
            sources: vec![SourceDir { path: "C:\\일 감\\src".into(), excluding: s(&["gen/"]), ..Default::default() }],
            libraries: vec![Library { path: "C:\\l\\a.jar".into(), source: Some("C:\\l\\a-sources.jar".into()) }],
            java: 8,
            encoding: "MS949".into(),
            file_encodings: vec![(0, "a/가.java".into(), "UTF-8".into())],
            prefs: HashMap::from([("org.eclipse.jdt.core.compiler.compliance".into(), "1.4".into()), ("org.eclipse.jdt.core.compiler.problem.unusedImport".into(), "ignore".into())]),
            ..Default::default()
        })
        .into_iter()
        .collect();
        assert!(files[".project"].contains("<name>a&amp;b</name>") && files[".project"].contains("file:/C:/%EC%9D%BC%20%EA%B0%90/src"));
        let cp = read_classpath(&files[".classpath"]).unwrap();
        assert_eq!(cp[0].excluding, s(&["gen/", "module-info.java"]));
        assert_eq!(container_java(&cp[1].path), Some(8));
        assert_eq!(cp[2].source.as_deref(), Some("C:/l/a-sources.jar"));
        let jdt = read_prefs(&files[".settings/org.eclipse.jdt.core.prefs"]);
        assert_eq!(jdt["org.eclipse.jdt.core.compiler.compliance"], "1.8");
        assert_eq!(jdt["org.eclipse.jdt.core.compiler.problem.unusedImport"], "ignore");
        let enc = read_prefs(&files[".settings/org.eclipse.core.resources.prefs"]);
        assert_eq!((enc["encoding/<project>"].as_str(), enc["encoding//src0/a/가.java"].as_str()), ("MS949", "UTF-8"));
    }

    #[test]
    fn 실행_인자() {
        let run = |list: &[&str]| parse_run(&s(list));
        assert_eq!(run(&["--compile"]).unwrap().what, RunWhat::Compile);
        assert_eq!(run(&["--test", "a.BTest#가_시험"]).unwrap().what, RunWhat::Test("a.BTest".into(), Some("가_시험".into())));
        let main = run(&["-encoding", "MS949", "-Xmx1g", "a.Main", "하나 둘", "-x"]).unwrap();
        assert_eq!(main, RunRequest { what: RunWhat::Main("a.Main".into(), s(&["하나 둘", "-x"])), encoding: Some("MS949".into()), java: s(&["-Xmx1g"]) });
        for bad in [&["a.Main", "x & calc"][..], &["-cp", "x", "a.B"], &["a b"], &["-encoding"], &[], &["--test", "a.B#c d"], &["a.Main", "x y\\"], &["a/B"], &["-encoding", "a b", "X"]] {
            assert!(run(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn javac의_판() {
        assert_eq!(javac_level(8, 8), None);
        assert_eq!(javac_level(8, 25).as_deref(), Some("1.8"));
        assert_eq!(javac_level(5, 17).as_deref(), Some("1.7"));
        assert_eq!(javac_level(11, 17).as_deref(), Some("11"));
    }

    #[test]
    fn 인자_파일과_클래스패스() {
        assert_eq!(argfile(&s(&["-d", "C:\\a b\\c"])), "\"-d\"\n\"C:/a b/c\"\n");
        assert_eq!(classpath_text(&s(&["C:\\a", "C:\\l\\x.jar"])), "C:\\a;C:\\l\\x.jar");
        let many: Vec<String> = (0..2000).map(|i| format!("C:\\lib\\long-name-{i:05}.jar")).collect();
        assert_eq!(classpath_text(&many), "C:\\lib\\*");
    }
}
