//! Java 프로젝트 항목의 순수 로직: 프로세스·화면과 무관한 것만 둔다(앱 쪽은 `cypher-app`의 `java_ide.rs`).
//!
//! - pom.xml 가볍게 읽기: 완전한 XML 해석기가 아니라 요소 나무만 만든다(주석·CDATA·처리 지시·DOCTYPE에 속지 않게, 엔티티 풀기).
//!   groupId·artifactId·이름·모듈·부모·속성·자바 판·Spring Boot·Lombok 의존성을 꺼낸다.
//! - JDK의 `release` 파일에서 판 읽기(`JAVA_VERSION="25.0.4"` → 25, `1.8.0_292` → 8)
//! - tar 읽기(ustar·GNU 긴 이름·pax 경로)와 압축 안의 경로 검사(대상 폴더 밖으로 나가지 못하게)
//! - 프로젝트 경로의 열쇠(분석 자료 폴더 이름), 감시한 변경 중 알릴 것 가리기

use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{self, Read};

// ───────────────────────── 가벼운 XML ─────────────────────────

/// 요소 하나: 이름(이름공간 앞붙이를 뗀 것), 바로 안의 글(앞뒤 공백을 떼지 않은 것), 자식 요소.
#[derive(Debug, Default, Clone)]
pub struct Element {
    pub name: String,
    pub text: String,
    /// 속성(이름공간 앞붙이를 뗀 이름, 엔티티를 푼 값).
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Element>,
}

impl Element {
    /// 속성의 값.
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    /// 이름이 같은 첫 자식.
    pub fn child(&self, name: &str) -> Option<&Element> {
        self.children.iter().find(|c| c.name == name)
    }

    /// 이름이 같은 자식들.
    pub fn children_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Element> + 'a {
        self.children.iter().filter(move |c| c.name == name)
    }

    /// 경로(`a/b/c`)를 따라간 요소.
    pub fn path(&self, path: &str) -> Option<&Element> {
        path.split('/').try_fold(self, |node, name| node.child(name))
    }

    /// 경로를 따라간 요소의 글(앞뒤 공백을 뗀 것). 없거나 비었으면 None.
    pub fn text_at(&self, path: &str) -> Option<String> {
        let text = self.path(path)?.text.trim().to_string();
        (!text.is_empty()).then_some(text)
    }
}

/// 읽을 XML의 가장 큰 크기(이보다 크면 pom이 아닌 것으로 본다).
const MAX_XML: usize = 8 << 20;
/// 요소가 겹칠 수 있는 깊이.
const MAX_DEPTH: usize = 64;
/// 요소 수의 한도.
const MAX_ELEMENTS: usize = 200_000;

/// 엔티티를 푼다(`&lt;` `&gt;` `&amp;` `&quot;` `&apos;` `&#10;` `&#x41;`). 모르는 것은 글자 그대로.
fn unescape(text: &str, out: &mut String) {
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let tail = &rest[at..];
        // 바이트로 찾는다: 글자열을 12바이트에서 자르면 한글 가운데가 걸려 죽는다(`R&amp;D 센터`). `;`는 ASCII라 찾은 자리는 글자 경계다.
        let Some(end) = tail.as_bytes()[..tail.len().min(12)].iter().position(|&b| b == b';') else {
            out.push('&');
            rest = &tail[1..];
            continue;
        };
        let name = &tail[1..end];
        let ch = match name {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ if name.starts_with("#x") || name.starts_with("#X") => u32::from_str_radix(&name[2..], 16).ok().and_then(char::from_u32),
            _ if name.starts_with('#') => name[1..].parse::<u32>().ok().and_then(char::from_u32),
            _ => None,
        };
        match ch {
            Some(ch) => {
                out.push(ch);
                rest = &tail[end + 1..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
}

/// 이름공간 앞붙이(`x:`)를 뗀 이름.
fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

/// 태그 안(이름 뒤)의 속성들: `a="1" b='2'`. 따옴표가 없는 값은 건너뛴다.
fn attributes(mut rest: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    while let Some(eq) = rest.find('=') {
        let name = local(rest[..eq].trim().rsplit(char::is_whitespace).next().unwrap_or("")).to_string();
        let value = rest[eq + 1..].trim_start();
        let Some(quote) = value.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
            rest = value;
            continue;
        };
        let Some(end) = value[1..].find(quote) else { break };
        let mut text = String::new();
        unescape(&value[1..1 + end], &mut text);
        if !name.is_empty() {
            out.push((name, text));
        }
        rest = &value[end + 2..];
    }
    out
}

/// XML 글을 요소 나무로 읽는다. 맨 위 요소를 돌려준다. 짝이 맞지 않는 닫는 태그는 가장 가까운 같은 이름까지 닫는다(관대하게).
pub fn parse_xml(text: &str) -> Result<Element, String> {
    if text.len() > MAX_XML {
        return Err("XML 파일이 너무 큽니다".into());
    }
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut stack: Vec<Element> = vec![Element::default()]; // 맨 아래는 문서(이름 없음)
    let mut count = 0usize;
    let mut i = 0usize;
    let bytes = text.as_bytes();
    while i < bytes.len() {
        if bytes[i] != b'<' {
            let end = text[i..].find('<').map_or(bytes.len(), |n| i + n);
            let inside = stack.len() > 1;
            if let (true, Some(top)) = (inside, stack.last_mut()) {
                unescape(&text[i..end], &mut top.text);
            }
            i = end;
            continue;
        }
        let rest = &text[i..];
        if rest.starts_with("<!--") {
            i += rest.find("-->").map_or(rest.len(), |n| n + 3);
            continue;
        }
        if rest.starts_with("<![CDATA[") {
            let end = rest.find("]]>").unwrap_or(rest.len());
            let inside = stack.len() > 1;
            if let (true, Some(top)) = (inside, stack.last_mut()) {
                top.text.push_str(&rest[9..end.max(9)]);
            }
            i += (end + 3).min(rest.len());
            continue;
        }
        if rest.starts_with("<?") {
            i += rest.find("?>").map_or(rest.len(), |n| n + 2);
            continue;
        }
        if rest.starts_with("<!") {
            // DOCTYPE 등: 안의 [ … ](내부 부분집합)를 건너뛰며 닫는 >까지.
            let mut depth = 0i32;
            let mut end = rest.len();
            for (n, b) in rest.bytes().enumerate().skip(2) {
                match b {
                    b'[' => depth += 1,
                    b']' => depth -= 1,
                    b'>' if depth <= 0 => {
                        end = n + 1;
                        break;
                    }
                    _ => {}
                }
            }
            i += end;
            continue;
        }
        // 태그: 따옴표 안의 >는 태그 끝이 아니다.
        let mut end = None;
        let mut quote = 0u8;
        for (n, b) in rest.bytes().enumerate().skip(1) {
            if quote != 0 {
                if b == quote {
                    quote = 0;
                }
            } else if b == b'"' || b == b'\'' {
                quote = b;
            } else if b == b'>' {
                end = Some(n);
                break;
            }
        }
        let Some(end) = end else {
            break; // 닫히지 않은 태그: 거기서 끝낸다
        };
        let inner = &rest[1..end];
        i += end + 1;
        if let Some(name) = inner.strip_prefix('/') {
            let name = local(name.trim());
            // 가장 가까운 같은 이름까지 닫는다. 없으면 무시한다.
            if let Some(at) = stack.iter().rposition(|e| e.name == name).filter(|&at| at > 0) {
                while stack.len() > at {
                    let done = stack.pop().expect("요소");
                    if let Some(parent) = stack.last_mut() {
                        parent.children.push(done);
                    }
                }
            }
            continue;
        }
        let closed = inner.ends_with('/');
        let inner = inner.strip_suffix('/').unwrap_or(inner);
        let name = inner.split(|c: char| c.is_whitespace()).next().unwrap_or("");
        if name.is_empty() {
            continue;
        }
        count += 1;
        if count > MAX_ELEMENTS {
            return Err("XML 요소가 너무 많습니다".into());
        }
        let element = Element { name: local(name).to_string(), attrs: attributes(&inner[name.len()..]), ..Default::default() };
        if closed {
            if let Some(parent) = stack.last_mut() {
                parent.children.push(element);
            }
        } else {
            if stack.len() > MAX_DEPTH {
                return Err("XML 요소가 너무 깊게 중첩되어 있습니다".into());
            }
            stack.push(element);
        }
    }
    // 닫히지 않은 요소는 닫는다.
    while stack.len() > 1 {
        let done = stack.pop().expect("요소");
        if let Some(parent) = stack.last_mut() {
            parent.children.push(done);
        }
    }
    let document = stack.pop().unwrap_or_default();
    document.children.into_iter().next().ok_or_else(|| "XML 요소가 없습니다".into())
}

// ───────────────────────── pom.xml ─────────────────────────

#[derive(Debug, Default, Clone, PartialEq)]
pub struct PomParent {
    pub group_id: Option<String>,
    pub artifact_id: Option<String>,
    pub version: Option<String>,
    /// 부모 pom의 상대 경로. 적지 않았으면 `../pom.xml`(Maven의 기본), 빈 요소(`<relativePath/>`)면 None(저장소에서 받는 부모).
    pub relative_path: Option<String>,
}

#[derive(Debug, Default, Clone)]
pub struct Pom {
    pub group_id: Option<String>,
    pub artifact_id: Option<String>,
    pub name: Option<String>,
    pub version: Option<String>,
    pub packaging: Option<String>,
    pub modules: Vec<String>,
    pub parent: Option<PomParent>,
    /// 자바 판(정수, 예: 1.8 → 8)과 적힌 글.
    pub java_version: Option<u32>,
    pub java_version_text: Option<String>,
    pub spring_boot: bool,
    /// Spring Framework(`org.springframework`)를 쓴다.
    pub spring: bool,
    /// 의존성에 Lombok이 있다.
    pub lombok: bool,
}

/// `${이름}`을 속성으로 푼다(몇 번 겹친 것까지). 풀 수 없는 것은 그대로 둔다.
pub(crate) fn resolve(value: &str, properties: &HashMap<String, String>) -> String {
    let mut text = value.to_string();
    for _ in 0..5 {
        let Some(start) = text.find("${") else { break };
        let Some(len) = text[start..].find('}') else { break };
        let key = &text[start + 2..start + len];
        let Some(found) = properties.get(key) else { break };
        text = format!("{}{}{}", &text[..start], found, &text[start + len + 1..]);
    }
    text
}

/// 자바 판 글을 정수로: `17` → 17, `1.8` → 8, `21.0.2` → 21. 모르는 꼴이면 None.
pub fn java_major(text: &str) -> Option<u32> {
    let text = text.trim().trim_matches('"');
    let mut parts = text.split(['.', '_', '-', '+']);
    let first: u32 = parts.next()?.parse().ok()?;
    if first == 1 {
        let second: u32 = parts.next()?.parse().ok()?;
        return (second >= 1).then_some(second);
    }
    (first >= 1 && first < 1000).then_some(first)
}

/// pom.xml을 읽는다(가볍게). XML이 아니거나 맨 위가 `project`가 아니면 오류.
pub fn read_pom(text: &str) -> Result<Pom, String> {
    let project = parse_xml(text)?;
    if project.name != "project" {
        return Err("pom.xml의 최상위 요소가 project가 아닙니다".into());
    }
    let mut properties: HashMap<String, String> = HashMap::new();
    if let Some(props) = project.child("properties") {
        for prop in &props.children {
            properties.insert(prop.name.clone(), prop.text.trim().to_string());
        }
    }
    let parent = project.child("parent").map(|parent| PomParent {
        group_id: parent.text_at("groupId"),
        artifact_id: parent.text_at("artifactId"),
        version: parent.text_at("version"),
        relative_path: match parent.child("relativePath") {
            None => Some("../pom.xml".into()),
            Some(rel) => {
                let rel = rel.text.trim();
                (!rel.is_empty()).then(|| rel.to_string())
            }
        },
    });
    let group_id = project.text_at("groupId").or_else(|| parent.as_ref().and_then(|p| p.group_id.clone()));
    // 속성 풀기에 쓰는 기본 값(project.*)
    let artifact_id = project.text_at("artifactId");
    if let Some(v) = &artifact_id {
        properties.entry("project.artifactId".into()).or_insert_with(|| v.clone());
    }
    let modules = project
        .child("modules")
        .map(|m| m.children_named("module").map(|e| e.text.trim().to_string()).filter(|s| !s.is_empty()).collect())
        .unwrap_or_default();

    // 플러그인: build/plugins, build/pluginManagement/plugins
    let mut plugins: Vec<&Element> = Vec::new();
    if let Some(build) = project.child("build") {
        if let Some(list) = build.child("plugins") {
            plugins.extend(list.children_named("plugin"));
        }
        if let Some(list) = build.path("pluginManagement/plugins") {
            plugins.extend(list.children_named("plugin"));
        }
    }
    let compiler = plugins.iter().find(|p| p.text_at("artifactId").as_deref() == Some("maven-compiler-plugin"));
    let from_plugin = |key: &str| compiler.and_then(|p| p.text_at(&format!("configuration/{key}")));
    let candidates = [
        from_plugin("release"),
        properties.get("maven.compiler.release").cloned(),
        from_plugin("target"),
        properties.get("maven.compiler.target").cloned(),
        from_plugin("source"),
        properties.get("maven.compiler.source").cloned(),
        properties.get("java.version").cloned(),
    ];
    let mut java_version = None;
    let mut java_version_text = None;
    for value in candidates.into_iter().flatten() {
        let resolved = resolve(&value, &properties);
        if let Some(major) = java_major(&resolved) {
            java_version = Some(major);
            java_version_text = Some(resolved);
            break;
        }
    }
    let spring_boot = parent.as_ref().and_then(|p| p.artifact_id.as_deref()) == Some("spring-boot-starter-parent")
        || plugins.iter().any(|p| p.text_at("artifactId").as_deref() == Some("spring-boot-maven-plugin"));
    let mut dependencies: Vec<&Element> = Vec::new();
    if let Some(list) = project.child("dependencies") {
        dependencies.extend(list.children_named("dependency"));
    }
    let lombok = dependencies.iter().any(|d| d.text_at("artifactId").as_deref() == Some("lombok"));
    Ok(Pom {
        group_id,
        artifact_id,
        name: project.text_at("name"),
        version: project.text_at("version").or_else(|| project.text_at("parent/version")),
        packaging: project.text_at("packaging"),
        modules,
        parent,
        java_version,
        java_version_text,
        spring_boot,
        spring: crate::java_layout::uses_spring(&project),
        lombok,
    })
}

// ───────────────────────── JDK ─────────────────────────

/// JDK의 `release` 파일 글에서 `JAVA_VERSION`을 읽는다: (적힌 판, 주 판). 없거나 모르는 꼴이면 None.
pub fn jdk_release_version(text: &str) -> Option<(String, u32)> {
    for line in text.lines() {
        let Some(value) = line.trim().strip_prefix("JAVA_VERSION=") else { continue };
        let value = value.trim().trim_matches('"').to_string();
        let major = java_major(&value)?;
        return Some((value, major));
    }
    None
}

/// Spring Boot 부모 pom이 정하는 기본 자바 판(프로젝트가 `java.version`을 적지 않았을 때): 2.x까지 8, 3.x부터 17.
pub fn boot_default_java(version: &str) -> Option<u32> {
    let major: u32 = version.trim().split('.').next()?.parse().ok()?;
    Some(if major <= 2 { 8 } else { 17 })
}

/// 프로젝트 JDK로 쓰는 가장 낮은 판.
pub const MIN_PROJECT_JDK: u32 = 8;
/// 분석 서버(jdtls 1.64.0의 Eclipse 실행 환경 목록)가 아는 가장 높은 자바 판. jdtls를 올리면 함께 고친다.
pub const MAX_KNOWN_JAVA: u32 = 28;

/// JDK 고르기에 쓰는 사실만 추린 것. 목록의 차례가 "먼저 찾은 것"의 차례다(등록한 것을 앞에 둔다).
#[derive(Debug, Clone, PartialEq)]
pub struct JdkFacts {
    pub home: String,
    pub major: u32,
    /// `bin\javac.exe`가 있다(없으면 JRE: 프로젝트 JDK로 쓰지 못한다).
    pub compiler: bool,
}

/// 같은 폴더인지(Windows 경로: 대소문자·끝의 `\`·구분자를 가리지 않는다).
fn same_home(a: &str, b: &str) -> bool {
    let plain = |s: &str| s.replace('/', "\\").trim_end_matches('\\').to_lowercase();
    plain(a) == plain(b)
}

/// 그 판을 다룰 JDK: 주 판이 같은 것 → 그보다 높은 것 가운데 가장 낮은 것. 같은 판이 여럿이면 앞의 것.
fn jdk_for(jdks: &[JdkFacts], major: u32) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (index, jdk) in jdks.iter().enumerate() {
        if jdk.compiler && jdk.major >= major.max(MIN_PROJECT_JDK) && best.is_none_or(|b| jdk.major < jdks[b].major) {
            best = Some(index);
        }
    }
    best
}

/// 프로젝트 JDK를 고른다(`jdks`에서의 자리). `want`는 프로젝트가 바라는 자바 판(모르면 None: pom.xml이 없는 프로젝트도 이대로 쓴다),
/// `chosen`은 사용자가 이 프로젝트에 고른 폴더, `java_home`은 JAVA_HOME의 폴더.
/// 차례: ① 고른 것 ② 판이 같은 것 ③ 더 높은 것 가운데 가장 낮은 것 ④ 가장 높은 것. 판을 모르면 JAVA_HOME → 가장 높은 것.
pub fn pick_project_jdk(jdks: &[JdkFacts], want: Option<u32>, chosen: Option<&str>, java_home: Option<&str>) -> Option<usize> {
    let usable = |jdk: &JdkFacts| jdk.compiler && jdk.major >= MIN_PROJECT_JDK;
    let at = |home: Option<&str>| home.and_then(|home| jdks.iter().position(|jdk| usable(jdk) && same_home(&jdk.home, home)));
    if let Some(index) = at(chosen) {
        return Some(index);
    }
    let first = match want {
        Some(major) => jdk_for(jdks, major),
        None => at(java_home),
    };
    first.or_else(|| {
        let top = jdks.iter().filter(|jdk| usable(jdk)).map(|jdk| jdk.major).max()?;
        jdks.iter().position(|jdk| usable(jdk) && jdk.major == top)
    })
}

/// 분석 서버를 돌릴 자바를 고른다: `min` 이상 가운데 가장 낮은 판(시험해 본 판에 가까운 것), 같은 판이면 JDK를 JRE보다 먼저, 그다음 앞의 것.
pub fn pick_server_java(jdks: &[JdkFacts], min: u32) -> Option<usize> {
    (0..jdks.len()).filter(|&i| jdks[i].major >= min).min_by_key(|&i| (jdks[i].major, !jdks[i].compiler, i))
}

/// 분석 서버 설정 `java.configuration.runtimes`의 한 줄.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Runtime {
    /// Eclipse의 실행 환경 이름(`JavaSE-1.8`, `JavaSE-17` …).
    pub name: String,
    pub path: String,
    #[serde(rename = "default", skip_serializing_if = "std::ops::Not::not")]
    pub is_default: bool,
}

/// 그 판의 실행 환경 이름들. 자바 8은 넷이다: jdtls(m2e)는 자바 8 프로젝트를 `JavaSE/compact3-1.8`로 정하는데, 그 이름에 JDK를
/// 정해 주지 않으면 아무 JDK(11·17 등)나 붙는다(직접 확인).
fn environments(major: u32) -> Vec<String> {
    match major {
        5 => vec!["J2SE-1.5".into()],
        6 | 7 => vec![format!("JavaSE-1.{major}")],
        8 => ["JavaSE-1.8", "JavaSE/compact1-1.8", "JavaSE/compact2-1.8", "JavaSE/compact3-1.8"].map(String::from).to_vec(),
        _ => vec![format!("JavaSE-{major}")],
    }
}

/// 분석 서버에 알릴 실행 환경들. `project`는 프로젝트 JDK의 자리, `want`는 프로젝트가 바라는 자바 판.
/// 서버가 아는 판마다 JDK를 하나씩 정해 준다(판이 같은 JDK → 더 높은 것 가운데 가장 낮은 것): 비워 두면 서버가 아무 JDK나 고른다.
/// 프로젝트가 바라는 판의 환경은 늘 프로젝트 JDK다(고른 JDK로 분석되게). 판을 모르면 Maven의 기본인 8의 환경을 프로젝트 JDK로 한다.
/// 서버가 모르는 새 판(MAX_KNOWN_JAVA 넘음)의 이름은 넣지 않는다("compatible하지 않다"며 버려진다). 그 JDK는 아는 판의 환경에 쓰인다.
pub fn runtimes(jdks: &[JdkFacts], project: Option<usize>, want: Option<u32>) -> Vec<Runtime> {
    let mut list = Vec::new();
    let mut marked = false;
    for major in 5..=MAX_KNOWN_JAVA {
        let own = project.filter(|&p| {
            let jdk = &jdks[p];
            jdk.major == major || (jdk.major > major && want.unwrap_or(8) == major)
        });
        let Some(index) = own.or_else(|| jdk_for(jdks, major)) else { continue };
        for name in environments(major) {
            list.push(Runtime { name, path: jdks[index].home.clone(), is_default: false });
        }
    }
    if let Some(home) = project.map(|p| jdks[p].home.as_str()) {
        let own = jdks[project.unwrap_or(0)].major;
        let name = environments(own).swap_remove(0);
        for runtime in list.iter_mut() {
            if !marked && runtime.name == name && runtime.path == home {
                runtime.is_default = true;
                marked = true;
            }
        }
        if !marked {
            if let Some(runtime) = list.iter_mut().find(|r| r.path == home) {
                runtime.is_default = true;
            }
        }
    }
    list
}

// ───────────────────────── Lombok ─────────────────────────

/// 분석 서버(jdtls 1.64.0)에 `-javaagent`로 붙여 쓸 수 있는 가장 낮은 Lombok. 1.18.4·1.16.22를 붙이면 서버는 뜨지만
/// `@Data`·`@Builder`가 풀리지 않고, 1.18.20부터는 풀린다(직접 확인. 그 사이의 판은 시험하지 않아 낡은 것으로 본다).
pub const MIN_LOMBOK: [u32; 3] = [1, 18, 20];

/// Lombok 판 글(`1.18.20`)을 견줄 수로. 정식판이 아닌 꼴(`edge` 등)이면 None.
pub fn lombok_version(text: &str) -> Option<[u32; 3]> {
    let parts: Vec<u32> = text.trim().split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    <[u32; 3]>::try_from(parts).ok()
}

/// 프로젝트의 Lombok 판이 너무 낡았으면 같은 저장소에 있는 판들 가운데 쓸 수 있는 가장 새 것. 쓸 만하면 프로젝트의 것 그대로. 없으면 None.
/// 판을 읽지 못한 프로젝트의 것은 그대로 쓴다.
pub fn pick_lombok<'a>(project: &'a str, available: &'a [String]) -> Option<&'a str> {
    if lombok_version(project).is_none_or(|v| v >= MIN_LOMBOK) {
        return Some(project);
    }
    available.iter().filter_map(|text| Some((lombok_version(text)?, text.as_str()))).filter(|(v, _)| *v >= MIN_LOMBOK).max().map(|(_, text)| text)
}

// ───────────────────────── 프로젝트 열쇠 ─────────────────────────

/// 프로젝트 폴더 경로의 열쇠(분석 자료 폴더 이름): 소문자로 맞추고 끝의 `\`를 뗀 경로의 sha256 앞 16자리.
pub fn project_key(root: &str) -> String {
    let plain = root.replace('/', "\\");
    let plain = plain.trim_end_matches('\\').to_lowercase();
    let digest = Sha256::digest(plain.as_bytes());
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

// ───────────────────────── tar ─────────────────────────

/// tar 항목의 종류.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TarKind {
    File,
    Dir,
    /// 심볼릭 링크·하드 링크(풀지 않는다)
    Link,
    /// 장치·FIFO 등(풀지 않는다)
    Other,
}

/// tar 항목의 머리.
#[derive(Debug, Clone)]
pub struct TarEntry {
    pub path: String,
    pub kind: TarKind,
    pub size: u64,
}

fn octal(field: &[u8]) -> io::Result<u64> {
    // GNU 큰 수: 첫 바이트의 높은 비트가 서 있으면 나머지가 big-endian 이진수.
    if field.first().is_some_and(|b| b & 0x80 != 0) {
        let mut value: u64 = 0;
        for (n, b) in field.iter().enumerate() {
            let b = if n == 0 { b & 0x7f } else { *b };
            value = value.checked_mul(256).and_then(|v| v.checked_add(b as u64)).ok_or_else(|| bad("tar 크기가 너무 큽니다"))?;
        }
        return Ok(value);
    }
    let text: String = field.iter().take_while(|&&b| b != 0).map(|&b| b as char).collect();
    let text = text.trim();
    if text.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(text, 8).map_err(|_| bad("tar 헤더의 숫자가 올바르지 않습니다"))
}

fn bad(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}

fn cstr(field: &[u8]) -> String {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).into_owned()
}

/// 남은 바이트를 버린다.
fn skip<R: Read>(reader: &mut R, mut count: u64) -> io::Result<()> {
    let mut buf = [0u8; 8192];
    while count > 0 {
        let want = count.min(buf.len() as u64) as usize;
        let n = reader.read(&mut buf[..want])?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "tar가 중간에 끝났습니다"));
        }
        count -= n as u64;
    }
    Ok(())
}

/// 작은 본문(긴 이름·pax 머리)을 읽는다.
fn small<R: Read>(reader: &mut R, size: u64) -> io::Result<Vec<u8>> {
    if size > 1 << 20 {
        return Err(bad("tar의 확장 헤더가 너무 큽니다"));
    }
    let mut data = vec![0u8; size as usize];
    reader.read_exact(&mut data)?;
    skip(reader, padding(size))?;
    Ok(data)
}

fn padding(size: u64) -> u64 {
    (512 - size % 512) % 512
}

/// pax 머리(`길이 열쇠=값\n`의 이어짐)에서 path·size를 꺼낸다.
fn pax(data: &[u8]) -> (Option<String>, Option<u64>) {
    let mut path = None;
    let mut size = None;
    let mut rest = data;
    while !rest.is_empty() {
        let Some(space) = rest.iter().position(|&b| b == b' ') else { break };
        let Some(len) = std::str::from_utf8(&rest[..space]).ok().and_then(|s| s.parse::<usize>().ok()) else { break };
        if len <= space || len > rest.len() {
            break;
        }
        let record = &rest[space + 1..len];
        let record = record.strip_suffix(b"\n").unwrap_or(record);
        if let Some(eq) = record.iter().position(|&b| b == b'=') {
            let (key, value) = (&record[..eq], &record[eq + 1..]);
            match key {
                b"path" => path = Some(String::from_utf8_lossy(value).into_owned()),
                b"size" => size = std::str::from_utf8(value).ok().and_then(|s| s.parse().ok()),
                _ => {}
            }
        }
        rest = &rest[len..];
    }
    (path, size)
}

/// tar를 처음부터 끝까지 읽으며 항목마다 `visit(머리, 본문 읽개)`를 부른다. 본문은 visit가 다 읽지 않아도 된다(남은 것은 버린다).
/// 머리의 검사합이 맞지 않거나 흐름이 깨지면 오류.
pub fn tar_walk<R: Read>(mut reader: R, mut visit: impl FnMut(&TarEntry, &mut dyn Read) -> io::Result<()>) -> io::Result<()> {
    let mut long_name: Option<String> = None;
    let mut pax_path: Option<String> = None;
    let mut pax_size: Option<u64> = None;
    let mut header = [0u8; 512];
    loop {
        // 머리 하나(끝은 0으로 채운 블록)
        let mut got = 0;
        while got < 512 {
            let n = reader.read(&mut header[got..])?;
            if n == 0 {
                if got == 0 {
                    return Ok(()); // 끝 블록 없이 끝난 것도 받는다
                }
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "tar 헤더가 중간에 끝났습니다"));
            }
            got += n;
        }
        if header.iter().all(|&b| b == 0) {
            return Ok(());
        }
        let stored = octal(&header[148..156])?;
        let sum: u64 = header.iter().enumerate().map(|(n, &b)| if (148..156).contains(&n) { b' ' as u64 } else { b as u64 }).sum();
        if stored != sum {
            return Err(bad("tar 헤더의 체크섬이 맞지 않습니다"));
        }
        let mut size = octal(&header[124..136])?;
        let flag = header[156];
        match flag {
            b'L' => {
                let data = small(&mut reader, size)?;
                long_name = Some(cstr(&data));
                continue;
            }
            b'K' => {
                small(&mut reader, size)?; // 긴 링크 이름: 링크는 풀지 않는다
                continue;
            }
            b'x' => {
                let data = small(&mut reader, size)?;
                let (path, size) = pax(&data);
                pax_path = path;
                pax_size = size;
                continue;
            }
            b'g' => {
                small(&mut reader, size)?;
                continue;
            }
            _ => {}
        }
        let mut path = cstr(&header[0..100]);
        if &header[257..262] == b"ustar" {
            let prefix = cstr(&header[345..500]);
            if !prefix.is_empty() {
                path = format!("{prefix}/{path}");
            }
        }
        if let Some(name) = long_name.take() {
            path = name;
        }
        if let Some(name) = pax_path.take() {
            path = name;
        }
        if let Some(value) = pax_size.take() {
            size = value;
        }
        let kind = match flag {
            b'0' | 0 | b'7' => {
                if path.ends_with('/') {
                    TarKind::Dir
                } else {
                    TarKind::File
                }
            }
            b'5' => TarKind::Dir,
            b'1' | b'2' => TarKind::Link,
            _ => TarKind::Other,
        };
        // 링크·디렉터리의 크기는 본문이 없다(하드 링크는 크기 0으로 적힌다).
        let body = if matches!(kind, TarKind::File | TarKind::Other) { size } else { 0 };
        let entry = TarEntry { path, kind, size: body };
        let mut limited = (&mut reader).take(body);
        visit(&entry, &mut limited)?;
        let left = limited.limit();
        skip(&mut reader, left)?;
        skip(&mut reader, padding(body))?;
    }
}

/// 압축 안의 경로를 풀 자리의 조각들로: `/`(또는 `\`)로 나누고 빈 조각·`.`은 버린다.
/// 절대 경로, 드라이브(`C:`), `..`, Windows에서 쓸 수 없는 이름이 있으면 None. 조각이 하나도 없으면(뿌리 자체) 빈 목록.
pub fn safe_relative(path: &str) -> Option<Vec<String>> {
    if path.starts_with('/') || path.starts_with('\\') || path.contains(':') {
        return None;
    }
    let mut parts = Vec::new();
    for part in path.split(['/', '\\']) {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || !crate::rust_ide::plain_name(part) {
            return None;
        }
        parts.push(part.to_string());
    }
    Some(parts)
}

// ───────────────────────── 파일 감시 ─────────────────────────

/// 감시한 변경(프로젝트 뿌리에서의 상대 경로, `\` 구분) 중 분석 서버에 알릴 종류.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WatchKind {
    /// `.java` 파일
    Java,
    /// `pom.xml`
    Pom,
    /// Maven이 아닌 프로젝트의 구성: 맨 위의 `.classpath`, `.jar`(화면이 라이브러리를 다시 읽는다)
    Setup,
    /// 확장자가 없는 것(폴더일 수 있다: 만들어진 것은 폴더인지 앱이 다시 본다)
    Bare,
}

/// 알릴 변경인지. 숨김 조각(`.`으로 시작: `.git`, `.idea` …)·`node_modules` 안은 알리지 않는다.
/// `target` 조각이 든 경로는 `target_at`(그 조각의 자리)로 알려, 앱이 그 위 폴더에 pom.xml이 있는지(빌드 산출물인지) 본다.
pub fn watch_kind(relative: &str) -> Option<(WatchKind, Option<usize>)> {
    let parts: Vec<&str> = relative.split(['\\', '/']).filter(|p| !p.is_empty()).collect();
    let last = parts.last()?;
    if parts.len() == 1 && last.eq_ignore_ascii_case(".classpath") {
        return Some((WatchKind::Setup, None));
    }
    if parts.iter().any(|p| p.starts_with('.') || p.eq_ignore_ascii_case("node_modules")) {
        return None;
    }
    let target_at = parts.iter().position(|p| p.eq_ignore_ascii_case("target"));
    let lower = last.to_ascii_lowercase();
    let kind = if lower.ends_with(".java") {
        WatchKind::Java
    } else if lower == "pom.xml" {
        WatchKind::Pom
    } else if lower.ends_with(".jar") {
        WatchKind::Setup
    } else if !last.contains('.') {
        WatchKind::Bare
    } else {
        return None;
    };
    Some((kind, target_at))
}

// ───────────────────────── Maven 실행 인자 ─────────────────────────

/// Maven 인자의 수·길이 한도.
pub const MAX_MAVEN_ARGS: usize = 64;
pub const MAX_MAVEN_CHARS: usize = 4000;

/// 명령 해석기(cmd.exe)를 거치면 글자 그대로 넘어가지 않는 글자. Maven은 배치 파일(`mvnw.cmd`·`mvn.cmd`)이라 cmd가 인자를
/// 다시 읽는다: `%`(변수 풀기), `^`(이스케이프), `!`(지연 풀기), `"`(따옴표), `&` `|` `<` `>`(명령 잇기·방향 바꾸기),
/// `(` `)`(mvnw.cmd가 `%*`를 괄호 묶음 안에서 쓴다). 이것들은 받지 않는다(따옴표로 감싸도 `call`이 `%`·`^`를 다시 읽는다).
pub const CMD_SPECIAL: &[char] = &['%', '^', '!', '"', '&', '|', '<', '>', '(', ')', '`'];

/// Maven에 넘길 인자들을 검사한다. 문제가 있으면 그 까닭. 공백이 든 인자는 받는다(따옴표로 감싸 넘긴다).
pub fn maven_args_problem(args: &[String]) -> Option<String> {
    if args.is_empty() || args.iter().all(|arg| arg.trim().is_empty()) {
        return Some("실행할 Maven 인자가 비어 있습니다".into());
    }
    if args.len() > MAX_MAVEN_ARGS {
        return Some(format!("Maven 인자가 너무 많습니다({MAX_MAVEN_ARGS}개까지)"));
    }
    if args.iter().map(|arg| arg.chars().count()).sum::<usize>() > MAX_MAVEN_CHARS {
        return Some(format!("Maven 인자가 너무 깁니다({MAX_MAVEN_CHARS}자까지)"));
    }
    for arg in args {
        if arg.is_empty() {
            return Some("빈 인자는 쓸 수 없습니다".into());
        }
        if arg.chars().any(|c| c.is_control()) {
            return Some("Maven 인자에 제어 문자(줄 바꿈 등)는 쓸 수 없습니다".into());
        }
        if let Some(bad) = arg.chars().find(|c| CMD_SPECIAL.contains(c)) {
            return Some(format!("Maven 인자에 이 글자는 쓸 수 없습니다: {bad} (명령 해석기가 다르게 읽습니다)"));
        }
    }
    None
}

// ───────────────────────── 새 프로젝트: 이름 검사와 템플릿 ─────────────────────────

const JAVA_KEYWORDS: &[&str] = &[
    "abstract", "assert", "boolean", "break", "byte", "case", "catch", "char", "class", "const", "continue", "default", "do", "double", "else",
    "enum", "extends", "final", "finally", "float", "for", "goto", "if", "implements", "import", "instanceof", "int", "interface", "long",
    "native", "new", "package", "private", "protected", "public", "return", "short", "static", "strictfp", "super", "switch", "synchronized",
    "this", "throw", "throws", "transient", "try", "void", "volatile", "while", "true", "false", "null", "_",
];

/// Maven의 groupId·artifactId로 쓸 수 있는지(Maven 규칙: 영문·숫자·`.`·`-`·`_`). `what`은 화면에 보일 이름.
pub fn maven_id_problem(what: &str, value: &str) -> Option<String> {
    if value.is_empty() {
        return Some(format!("{what}을(를) 입력하세요."));
    }
    if value.len() > 100 {
        return Some(format!("{what}이(가) 너무 깁니다(100자까지)."));
    }
    if !value.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')) {
        return Some(format!("{what}에는 영문·숫자·.·-·_만 쓸 수 있습니다."));
    }
    if value.starts_with('.') || value.ends_with('.') || value.contains("..") {
        return Some(format!("{what}의 .는 글자 사이에만 쓸 수 있습니다."));
    }
    None
}

/// 프로젝트 폴더 이름이 될 artifactId: Maven 규칙에 더해 Windows 폴더 이름으로 쓸 수 있어야 한다.
pub fn artifact_problem(value: &str) -> Option<String> {
    if let Some(problem) = maven_id_problem("이름(artifactId)", value) {
        return Some(problem);
    }
    if !crate::rust_ide::plain_name(value) {
        return Some("폴더 이름으로 쓸 수 없는 이름입니다.".into());
    }
    None
}

/// 자바 패키지 이름인지(`com.example.demo`): 점으로 나눈 조각마다 영문으로 시작하는 식별자, 예약어가 아님.
pub fn package_problem(value: &str) -> Option<String> {
    if value.is_empty() {
        return Some("패키지를 입력하세요.".into());
    }
    if value.len() > 200 {
        return Some("패키지 이름이 너무 깁니다.".into());
    }
    for part in value.split('.') {
        let ok = part.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
            && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
        if !ok {
            return Some(format!("패키지 이름이 올바르지 않습니다: {value} (점으로 나눈 부분마다 영문으로 시작하고 영문·숫자·_만 사용)"));
        }
        if JAVA_KEYWORDS.contains(&part) {
            return Some(format!("패키지 이름에 자바 예약어를 쓸 수 없습니다: {part}"));
        }
    }
    None
}

/// groupId·artifactId에서 기본 패키지 이름을 만든다(Spring Initializr와 같이: 쓸 수 없는 글자는 빼고 소문자로).
pub fn default_package(group: &str, artifact: &str) -> String {
    let clean = |text: &str| -> String {
        text.split('.')
            .map(|part| part.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').collect::<String>().to_ascii_lowercase())
            .filter(|part| !part.is_empty())
            .map(|part| if part.starts_with(|c: char| c.is_ascii_digit()) || JAVA_KEYWORDS.contains(&part.as_str()) { format!("_{part}") } else { part })
            .collect::<Vec<_>>()
            .join(".")
    };
    [clean(group), clean(artifact)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(".")
}

/// XML 글로 넣을 값(`<`·`&` 등을 엔티티로).
fn xml_text(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// 새 Maven 프로젝트의 파일들(뿌리에서의 상대 경로 `/` 구분, 내용). 값은 미리 검사한 것이어야 한다.
/// 자바 8은 `maven.compiler.source`·`target`(1.8)으로 적는다: JDK 8의 javac는 `--release`를 모른다. 적힌 의존성·플러그인 판은 모두 JDK 8에서 돈다.
/// pom.xml(자바 판, UTF-8, JUnit 5, 컴파일러·surefire·exec 플러그인 판 고정), `App.java`(main), `AppTest.java`(JUnit 5), `.gitignore`.
pub fn maven_template(group: &str, artifact: &str, package: &str, java: u32) -> Vec<(String, String)> {
    let dir = package.replace('.', "/");
    let level = if java <= 8 {
        format!("<maven.compiler.source>1.{java}</maven.compiler.source>\n    <maven.compiler.target>1.{java}</maven.compiler.target>")
    } else {
        format!("<maven.compiler.release>{java}</maven.compiler.release>")
    };
    let pom = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<project xmlns="http://maven.apache.org/POM/4.0.0" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
         xsi:schemaLocation="http://maven.apache.org/POM/4.0.0 https://maven.apache.org/xsd/maven-4.0.0.xsd">
  <modelVersion>4.0.0</modelVersion>

  <groupId>{group}</groupId>
  <artifactId>{artifact}</artifactId>
  <version>1.0-SNAPSHOT</version>
  <name>{artifact}</name>

  <properties>
    {level}
    <project.build.sourceEncoding>UTF-8</project.build.sourceEncoding>
    <exec.mainClass>{package}.App</exec.mainClass>
  </properties>

  <dependencies>
    <dependency>
      <groupId>org.junit.jupiter</groupId>
      <artifactId>junit-jupiter</artifactId>
      <version>5.14.5</version>
      <scope>test</scope>
    </dependency>
  </dependencies>

  <build>
    <plugins>
      <plugin>
        <groupId>org.apache.maven.plugins</groupId>
        <artifactId>maven-compiler-plugin</artifactId>
        <version>3.15.0</version>
      </plugin>
      <plugin>
        <groupId>org.apache.maven.plugins</groupId>
        <artifactId>maven-surefire-plugin</artifactId>
        <version>3.5.4</version>
      </plugin>
      <plugin>
        <groupId>org.codehaus.mojo</groupId>
        <artifactId>exec-maven-plugin</artifactId>
        <version>3.8.0</version>
      </plugin>
    </plugins>
  </build>
</project>
"#,
        group = xml_text(group),
        artifact = xml_text(artifact),
        package = xml_text(package),
    );
    let app = format!(
        "package {package};\n\n/**\n * 프로그램의 시작점.\n */\npublic class App {{\n\n    public static void main(String[] args) {{\n        System.out.println(greeting(\"Maven\"));\n    }}\n\n    static String greeting(String name) {{\n        return \"안녕하세요, \" + name + \"!\";\n    }}\n}}\n"
    );
    let test = format!(
        "package {package};\n\nimport static org.junit.jupiter.api.Assertions.assertEquals;\n\nimport org.junit.jupiter.api.Test;\n\nclass AppTest {{\n\n    @Test\n    void greetingHasName() {{\n        assertEquals(\"안녕하세요, Maven!\", App.greeting(\"Maven\"));\n    }}\n}}\n"
    );
    let ignore = "target/\n.idea/\n*.iml\n.vscode/\n.classpath\n.project\n.settings/\n".to_string();
    vec![
        ("pom.xml".into(), pom),
        (format!("src/main/java/{dir}/App.java"), app),
        (format!("src/test/java/{dir}/AppTest.java"), test),
        (".gitignore".into(), ignore),
    ]
}

/// 주소의 질의 글(`a=1&b=x%20y`). 값은 URL 인코딩한다.
pub fn query_string(pairs: &[(&str, &str)]) -> String {
    let mut out = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in pairs {
        out.append_pair(key, value);
    }
    out.finish()
}

// ───────────────────────── zip 읽기 ─────────────────────────

/// zip 항목(중앙 목록에서 읽은 것).
#[derive(Debug, Clone, PartialEq)]
pub struct ZipEntry {
    pub name: String,
    /// 0: 저장(압축 안 함), 8: deflate. 그 밖의 것은 풀지 않는다.
    pub method: u16,
    pub compressed: u64,
    pub size: u64,
    pub crc: u32,
    /// 압축된 본문이 시작하는 자리(파일 안의 바이트 자리).
    pub data_start: usize,
    pub dir: bool,
    /// 유닉스 심볼릭 링크(풀지 않는다).
    pub link: bool,
}

/// zip 항목 수의 한도.
pub const MAX_ZIP_ENTRIES: usize = 20_000;

fn le16(data: &[u8], at: usize) -> Option<u16> {
    data.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]))
}

fn le32(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// 메모리에 읽어 둔 zip의 항목들을 중앙 목록에서 읽는다. 암호화·ZIP64·여러 조각으로 나눈 zip은 받지 않는다.
/// 본문의 자리는 각 항목의 지역 머리를 읽어 정한다(중앙 목록의 크기를 믿는다: 데이터 설명자를 쓴 zip도 된다).
pub fn zip_entries(data: &[u8]) -> Result<Vec<ZipEntry>, String> {
    const EOCD: u32 = 0x0605_4b50;
    const CENTRAL: u32 = 0x0201_4b50;
    const LOCAL: u32 = 0x0403_4b50;
    if data.len() < 22 {
        return Err("zip 파일이 아닙니다(너무 작습니다)".into());
    }
    // 끝 레코드는 맨 끝에서 주석(최대 65535바이트)만큼 앞까지 있을 수 있다.
    let lowest = data.len().saturating_sub(22 + 65_535);
    let mut eocd = None;
    let mut at = data.len() - 22;
    loop {
        if le32(data, at) == Some(EOCD) {
            eocd = Some(at);
            break;
        }
        if at == lowest {
            break;
        }
        at -= 1;
    }
    let eocd = eocd.ok_or("zip 파일이 아닙니다(끝 레코드가 없습니다)")?;
    let disk = le16(data, eocd + 4).unwrap_or(1);
    let cd_disk = le16(data, eocd + 6).unwrap_or(1);
    let count = le16(data, eocd + 10).unwrap_or(0) as usize;
    let cd_size = le32(data, eocd + 12).unwrap_or(0) as usize;
    let cd_offset = le32(data, eocd + 16).unwrap_or(u32::MAX);
    if disk != 0 || cd_disk != 0 {
        return Err("분할 압축된 zip은 지원하지 않습니다".into());
    }
    if count == 0xFFFF || cd_offset == u32::MAX {
        return Err("ZIP64 형식은 지원하지 않습니다".into());
    }
    if count > MAX_ZIP_ENTRIES {
        return Err("zip 안의 항목이 너무 많습니다".into());
    }
    let cd_offset = cd_offset as usize;
    if cd_offset.checked_add(cd_size).is_none_or(|end| end > eocd) {
        return Err("zip의 중앙 디렉터리 위치가 올바르지 않습니다".into());
    }
    let mut entries = Vec::with_capacity(count);
    let mut pos = cd_offset;
    for _ in 0..count {
        if le32(data, pos) != Some(CENTRAL) {
            return Err("zip의 중앙 디렉터리가 손상되었습니다".into());
        }
        let field = |off: usize| le16(data, pos + off).ok_or("zip의 중앙 디렉터리가 중간에 끝났습니다");
        let field32 = |off: usize| le32(data, pos + off).ok_or("zip의 중앙 디렉터리가 중간에 끝났습니다");
        let made_by = field(4)?;
        let flags = field(8)?;
        let method = field(10)?;
        let crc = field32(16)?;
        let compressed = field32(20)?;
        let size = field32(24)?;
        let name_len = field(28)? as usize;
        let extra_len = field(30)? as usize;
        let comment_len = field(32)? as usize;
        let external = field32(38)?;
        let local = field32(42)?;
        if flags & 0x1 != 0 {
            return Err("암호화된 zip은 지원하지 않습니다".into());
        }
        if compressed == u32::MAX || size == u32::MAX || local == u32::MAX {
            return Err("ZIP64 형식은 지원하지 않습니다".into());
        }
        let name_bytes = data.get(pos + 46..pos + 46 + name_len).ok_or("zip의 이름이 중간에 끝났습니다")?;
        let name = String::from_utf8_lossy(name_bytes).into_owned();
        // 지역 머리: 이름·추가 필드 길이가 중앙 목록과 다를 수 있어 지역 머리의 것으로 본문 자리를 정한다.
        let local = local as usize;
        if le32(data, local) != Some(LOCAL) {
            return Err(format!("zip 항목의 헤더가 손상되었습니다: {name}"));
        }
        let local_name = le16(data, local + 26).ok_or("zip 항목의 헤더가 손상되었습니다")? as usize;
        let local_extra = le16(data, local + 28).ok_or("zip 항목의 헤더가 손상되었습니다")? as usize;
        let data_start = local + 30 + local_name + local_extra;
        if data_start.checked_add(compressed as usize).is_none_or(|end| end > data.len()) {
            return Err(format!("zip 항목의 데이터가 파일 범위를 벗어났습니다: {name}"));
        }
        let unix = made_by >> 8 == 3;
        let mode = external >> 16;
        let link = unix && mode & 0o170000 == 0o120000;
        let dir = name.ends_with('/') || name.ends_with('\\') || (unix && mode & 0o170000 == 0o040000) || (!unix && external & 0x10 != 0);
        entries.push(ZipEntry { name, method, compressed: compressed as u64, size: size as u64, crc, data_start, dir, link });
        pos += 46 + name_len + extra_len + comment_len;
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 시험용 zip(저장 방식만): (이름, 내용, 유닉스 모드).
    fn stored_zip(files: &[(&str, &[u8], u32)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, body, mode) in files {
            let offset = out.len() as u32;
            let crc = crc32(body);
            out.extend(0x0403_4b50u32.to_le_bytes());
            out.extend(20u16.to_le_bytes());
            out.extend(0u16.to_le_bytes());
            out.extend(0u16.to_le_bytes());
            out.extend([0u8; 4]);
            out.extend(crc.to_le_bytes());
            out.extend((body.len() as u32).to_le_bytes());
            out.extend((body.len() as u32).to_le_bytes());
            out.extend((name.len() as u16).to_le_bytes());
            out.extend(0u16.to_le_bytes());
            out.extend(name.as_bytes());
            out.extend(*body);
            central.extend(0x0201_4b50u32.to_le_bytes());
            central.extend((3u16 << 8 | 20).to_le_bytes());
            central.extend(20u16.to_le_bytes());
            central.extend(0u16.to_le_bytes());
            central.extend(0u16.to_le_bytes());
            central.extend([0u8; 4]);
            central.extend(crc.to_le_bytes());
            central.extend((body.len() as u32).to_le_bytes());
            central.extend((body.len() as u32).to_le_bytes());
            central.extend((name.len() as u16).to_le_bytes());
            central.extend(0u16.to_le_bytes());
            central.extend(0u16.to_le_bytes());
            central.extend(0u16.to_le_bytes());
            central.extend(0u16.to_le_bytes());
            central.extend((mode << 16).to_le_bytes());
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

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &b in data {
            crc ^= b as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }
        !crc
    }

    #[test]
    fn zip_목록을_읽는다() {
        let zip = stored_zip(&[("a/", b"", 0o040755), ("a/b.txt", b"hello", 0o100644), ("link", b"/etc/passwd", 0o120777)]);
        let entries = zip_entries(&zip).unwrap();
        assert_eq!(entries.len(), 3);
        assert!(entries[0].dir && !entries[0].link);
        assert_eq!(entries[1].name, "a/b.txt");
        assert_eq!(entries[1].method, 0);
        assert_eq!(&zip[entries[1].data_start..entries[1].data_start + 5], b"hello");
        assert_eq!(entries[1].crc, crc32(b"hello"));
        assert!(entries[2].link);
        assert!(zip_entries(b"not a zip at all, just text that is long enough").is_err());
        let mut broken = zip.clone();
        let cut = broken.len() - 30;
        broken.truncate(cut);
        assert!(zip_entries(&broken).is_err());
    }

    #[test]
    fn maven_인자를_검사한다() {
        let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(maven_args_problem(&args(&["test", "-Dtest=CalculatorTest#한글_이름_시험"])).is_none());
        assert!(maven_args_problem(&args(&["spring-boot:run", "-Dspring-boot.run.arguments=--server.port=9473"])).is_none());
        assert!(maven_args_problem(&args(&["-Dexec.args=a b"])).is_none());
        assert!(maven_args_problem(&[]).is_some());
        assert!(maven_args_problem(&args(&[""])).is_some());
        for bad in ["a&calc", "%PATH%", "x|y", "a^b", "\"q\"", "a>b", "(x)", "a!b", "a\nb"] {
            assert!(maven_args_problem(&args(&["test", bad])).is_some(), "{bad}");
        }
        assert!(maven_args_problem(&vec!["x".to_string(); MAX_MAVEN_ARGS + 1]).is_some());
    }

    #[test]
    fn 새_프로젝트_이름을_검사한다() {
        assert!(maven_id_problem("그룹", "com.example").is_none());
        assert!(maven_id_problem("그룹", "com..example").is_some());
        assert!(maven_id_problem("그룹", "com example").is_some());
        assert!(artifact_problem("demo-app_1").is_none());
        assert!(artifact_problem("con").is_some());
        assert!(artifact_problem("데모").is_some());
        assert!(package_problem("com.example.demo").is_none());
        assert!(package_problem("com.example.1demo").is_some());
        assert!(package_problem("com.class.demo").is_some());
        assert!(package_problem("com..demo").is_some());
        assert_eq!(default_package("com.example", "my-app"), "com.example.myapp");
        assert_eq!(default_package("org.Acme", "1st"), "org.acme._1st");
        assert!(package_problem(&default_package("com.example", "my-app")).is_none());
    }

    #[test]
    fn 템플릿을_만든다() {
        let files = maven_template("com.example", "hello", "com.example.hello", 21);
        let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, vec!["pom.xml", "src/main/java/com/example/hello/App.java", "src/test/java/com/example/hello/AppTest.java", ".gitignore"]);
        let pom = read_pom(&files[0].1).unwrap();
        assert_eq!(pom.artifact_id.as_deref(), Some("hello"));
        assert_eq!(pom.java_version, Some(21));
        assert!(files[1].1.starts_with("package com.example.hello;"));
        assert!(files[2].1.contains("@Test"));
        let old = maven_template("com.example", "hello", "com.example.hello", 8).remove(0).1;
        assert!(old.contains("<maven.compiler.target>1.8</maven.compiler.target>") && !old.contains("release>"));
        assert_eq!(read_pom(&old).unwrap().java_version, Some(8));
        assert_eq!(query_string(&[("a", "x y"), ("b", "가&")]), "a=x+y&b=%EA%B0%80%26");
    }

    #[test]
    fn xml_주석_cdata_엔티티에_속지_않는다() {
        let text = r#"<?xml version="1.0"?>
<!DOCTYPE project [ <!ENTITY x "y"> ]>
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <!-- <artifactId>가짜</artifactId> -->
  <groupId>com.example</groupId>
  <artifactId><![CDATA[데모]]></artifactId>
  <name>A &amp; B &#65;&#x42;</name>
  <description attr="a > b">설명</description>
  <empty/>
</project>"#;
        let root = parse_xml(text).unwrap();
        assert_eq!(root.name, "project");
        assert_eq!(root.text_at("groupId").as_deref(), Some("com.example"));
        assert_eq!(root.text_at("artifactId").as_deref(), Some("데모"));
        assert_eq!(root.text_at("name").as_deref(), Some("A & B AB"));
        assert_eq!(root.text_at("description").as_deref(), Some("설명"));
        assert!(root.child("empty").is_some());
        assert_eq!(root.children_named("artifactId").count(), 1);
    }

    #[test]
    fn 엔티티_뒤의_한글에서_죽지_않는다() {
        // `&`에서 12바이트째가 한글 가운데인 글들.
        for (text, want) in [
            ("<name>R&amp;D 센터</name>", "R&D 센터"),
            ("<name>Q&amp;A 게시판</name>", "Q&A 게시판"),
            ("<name>가&나다라마바사</name>", "가&나다라마바사"),
            ("<name>&가나다라마</name>", "&가나다라마"),
            ("<name>끝&</name>", "끝&"),
        ] {
            let root = parse_xml(text).unwrap();
            assert_eq!(root.text.trim(), want, "{text}");
        }
    }

    #[test]
    fn xml_깨진_글도_멈추지_않는다() {
        assert!(parse_xml("").is_err());
        assert!(parse_xml("그냥 글").is_err());
        let root = parse_xml("<project><a>1</b><c>2").unwrap();
        assert_eq!(root.name, "project");
        assert!(parse_xml("<a><!-- 끝나지 않는 주석").is_ok());
        let deep = "<a>".repeat(100);
        assert!(parse_xml(&deep).is_err());
    }

    #[test]
    fn pom_기본_값을_읽는다() {
        let pom = read_pom(
            r#"<project>
  <parent><groupId>org.springframework.boot</groupId><artifactId>spring-boot-starter-parent</artifactId><version>3.5.0</version><relativePath/></parent>
  <artifactId>boot-demo</artifactId>
  <name>데모</name>
  <properties><java.version>21</java.version></properties>
  <dependencies><dependency><groupId>org.projectlombok</groupId><artifactId>lombok</artifactId></dependency></dependencies>
</project>"#,
        )
        .unwrap();
        assert_eq!(pom.group_id.as_deref(), Some("org.springframework.boot"));
        assert_eq!(pom.artifact_id.as_deref(), Some("boot-demo"));
        assert_eq!(pom.name.as_deref(), Some("데모"));
        assert_eq!(pom.version.as_deref(), Some("3.5.0"));
        assert_eq!(pom.java_version, Some(21));
        assert!(pom.spring_boot);
        assert!(pom.lombok);
        assert_eq!(pom.parent.as_ref().unwrap().relative_path, None);
    }

    #[test]
    fn pom_자바_판의_우선순위와_속성_풀기() {
        let pom = read_pom(
            r#"<project><groupId>g</groupId><artifactId>a</artifactId>
  <properties><jdk>17</jdk><maven.compiler.source>1.8</maven.compiler.source><maven.compiler.release>${jdk}</maven.compiler.release></properties>
  <modules><module>core</module><module> web </module></modules>
  <parent><artifactId>p</artifactId></parent>
</project>"#,
        )
        .unwrap();
        assert_eq!(pom.java_version, Some(17));
        assert_eq!(pom.modules, vec!["core".to_string(), "web".to_string()]);
        assert_eq!(pom.parent.as_ref().unwrap().relative_path.as_deref(), Some("../pom.xml"));
        assert!(!pom.spring_boot);
        let pom = read_pom(
            r#"<project><artifactId>a</artifactId><build><plugins><plugin><artifactId>maven-compiler-plugin</artifactId>
  <configuration><source>1.8</source><target>1.8</target></configuration></plugin>
  <plugin><groupId>org.springframework.boot</groupId><artifactId>spring-boot-maven-plugin</artifactId></plugin></plugins></build></project>"#,
        )
        .unwrap();
        assert_eq!(pom.java_version, Some(8));
        assert!(pom.spring_boot);
        assert!(read_pom("<settings/>").is_err());
    }

    #[test]
    fn jdk_판을_읽는다() {
        assert_eq!(jdk_release_version("IMPLEMENTOR=\"x\"\nJAVA_VERSION=\"25.0.4\"\n"), Some(("25.0.4".into(), 25)));
        assert_eq!(jdk_release_version("JAVA_VERSION=\"1.8.0_292\""), Some(("1.8.0_292".into(), 8)));
        assert_eq!(jdk_release_version("JAVA_VERSION=\"21\""), Some(("21".into(), 21)));
        assert_eq!(jdk_release_version("OTHER=1"), None);
        assert_eq!(java_major("1.8"), Some(8));
        assert_eq!(java_major("abc"), None);
    }

    fn jdks(list: &[(&str, u32)]) -> Vec<JdkFacts> {
        list.iter().map(|(home, major)| JdkFacts { home: home.to_string(), major: *major, compiler: !home.contains("jre") }).collect()
    }

    #[test]
    fn 프로젝트_jdk를_고른다() {
        let all = jdks(&[("C:\\j\\25", 25), ("C:\\j\\jre8", 8), ("C:\\j\\17", 17), ("C:\\j\\11", 11), ("C:\\j\\17b", 17)]);
        let pick = |want, chosen, home| pick_project_jdk(&all, want, chosen, home).map(|i| all[i].home.as_str());
        assert_eq!(pick(Some(17), None, None), Some("C:\\j\\17")); // 같은 판: 앞의 것
        assert_eq!(pick(Some(8), None, None), Some("C:\\j\\11")); // JRE 8은 못 쓴다 → 더 높은 것 가운데 가장 낮은 것
        assert_eq!(pick(Some(6), None, None), Some("C:\\j\\11"));
        assert_eq!(pick(Some(21), None, None), Some("C:\\j\\25"));
        assert_eq!(pick(Some(27), None, None), Some("C:\\j\\25")); // 모자라면 가장 높은 것
        assert_eq!(pick(Some(8), Some("c:/j/17B/"), None), Some("C:\\j\\17b")); // 고른 것이 먼저(경로 표기는 가리지 않는다)
        assert_eq!(pick(Some(8), Some("C:\\없음"), None), Some("C:\\j\\11")); // 고른 것이 없어졌으면 자동으로
        assert_eq!(pick(Some(8), Some("C:\\j\\jre8"), None), Some("C:\\j\\11")); // JRE는 골라도 쓰지 않는다
        assert_eq!(pick(None, None, Some("C:\\j\\11")), Some("C:\\j\\11"));
        assert_eq!(pick(None, None, Some("C:\\j\\jre8")), Some("C:\\j\\25"));
        assert_eq!(pick(None, None, None), Some("C:\\j\\25"));
        assert_eq!(pick_project_jdk(&jdks(&[("jre", 25)]), Some(8), None, None), None);
        assert_eq!(pick_project_jdk(&[], None, None, None), None);
    }

    #[test]
    fn 분석_서버용_자바를_고른다() {
        let all = jdks(&[("27", 27), ("21", 21), ("jre25", 25), ("25", 25), ("25b", 25)]);
        assert_eq!(pick_server_java(&all, 25), Some(3));
        assert_eq!(pick_server_java(&all[..3], 25), Some(2)); // JRE라도 된다
        assert_eq!(pick_server_java(&all[..2], 25), Some(0));
        assert_eq!(pick_server_java(&all[1..2], 25), None);
    }

    #[test]
    fn 실행_환경마다_jdk를_정한다() {
        let all = jdks(&[("8", 8), ("17", 17), ("27", 27)]);
        let find = |list: &[Runtime], name: &str| list.iter().find(|r| r.name == name).map(|r| r.path.clone());
        let list = runtimes(&all, Some(0), Some(8));
        for name in ["J2SE-1.5", "JavaSE-1.7", "JavaSE-1.8", "JavaSE/compact3-1.8"] {
            assert_eq!(find(&list, name).as_deref(), Some("8"), "{name}");
        }
        assert_eq!(find(&list, "JavaSE-11").as_deref(), Some("17"));
        assert_eq!(find(&list, "JavaSE-17").as_deref(), Some("17"));
        assert_eq!(find(&list, "JavaSE-21").as_deref(), Some("27"));
        assert_eq!(find(&list, "JavaSE-28"), None);
        assert_eq!(list.iter().filter(|r| r.is_default).map(|r| r.name.as_str()).collect::<Vec<_>>(), vec!["JavaSE-1.8"]);
        // 자바 8 프로젝트에 JDK 17을 골랐다: 8의 환경도 17로 분석한다.
        let list = runtimes(&all, Some(1), Some(8));
        assert_eq!(find(&list, "JavaSE/compact3-1.8").as_deref(), Some("17"));
        assert_eq!(find(&list, "JavaSE-1.7").as_deref(), Some("8"));
        assert_eq!(list.iter().find(|r| r.is_default).map(|r| r.name.as_str()), Some("JavaSE-17"));
        // 판을 모르면 8의 환경이 프로젝트 JDK다.
        assert_eq!(find(&runtimes(&all, Some(2), None), "JavaSE-1.8").as_deref(), Some("27"));
        // 서버가 모르는 새 판은 이름을 만들지 않고 아는 판에 쓴다.
        let new = jdks(&[("99", 99)]);
        let list = runtimes(&new, Some(0), Some(99));
        assert!(list.iter().all(|r| r.path == "99" && r.name != "JavaSE-99"));
        assert_eq!(list.iter().filter(|r| r.is_default).count(), 1);
        assert!(runtimes(&[], None, Some(8)).is_empty());
    }

    #[test]
    fn 낡은_lombok은_새_것으로_바꾼다() {
        let have: Vec<String> = ["1.18.4", "1.18.48", "1.18.30", "edge", "1.18.9"].map(String::from).to_vec();
        assert_eq!(pick_lombok("1.18.4", &have), Some("1.18.48"));
        assert_eq!(pick_lombok("1.16.22", &have), Some("1.18.48"));
        assert_eq!(pick_lombok("1.18.20", &have), Some("1.18.20"));
        assert_eq!(pick_lombok("1.18.4", &have[..1]), None);
        assert_eq!(pick_lombok("edge", &have), Some("edge"));
    }

    #[test]
    fn 스프링_부트의_기본_자바_판() {
        assert_eq!(boot_default_java("2.7.18"), Some(8));
        assert_eq!(boot_default_java("1.5.22.RELEASE"), Some(8));
        assert_eq!(boot_default_java("3.0.0"), Some(17));
        assert_eq!(boot_default_java("${x}"), None);
    }

    #[test]
    fn 프로젝트_열쇠는_대소문자와_끝_구분자를_무시한다() {
        let a = project_key(r"C:\Work\Demo");
        assert_eq!(a.len(), 16);
        assert_eq!(a, project_key(r"c:\work\demo\"));
        assert_ne!(a, project_key(r"C:\Work\Demo2"));
    }

    /// 시험용 tar 머리 하나.
    fn header(name: &str, flag: u8, size: usize, prefix: &str) -> Vec<u8> {
        let mut h = vec![0u8; 512];
        h[..name.len()].copy_from_slice(name.as_bytes());
        h[100..107].copy_from_slice(b"0000644");
        let size = format!("{size:011o}");
        h[124..135].copy_from_slice(size.as_bytes());
        h[156] = flag;
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        h[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
        for b in &mut h[148..156] {
            *b = b' ';
        }
        let sum: u32 = h.iter().map(|&b| b as u32).sum();
        let sum = format!("{sum:06o}\0 ");
        h[148..156].copy_from_slice(sum.as_bytes());
        h
    }

    fn body(data: &[u8]) -> Vec<u8> {
        let mut out = data.to_vec();
        out.resize(data.len().div_ceil(512) * 512, 0);
        out
    }

    #[test]
    fn tar를_읽는다() {
        let mut tar = Vec::new();
        tar.extend(header("plugins/", b'5', 0, ""));
        tar.extend(header("a.txt", b'0', 5, "plugins"));
        tar.extend(body(b"hello"));
        let long = format!("{}/long.jar", "x".repeat(150));
        tar.extend(header("././@LongLink", b'L', long.len() + 1, ""));
        tar.extend(body(format!("{long}\0").as_bytes()));
        tar.extend(header("cut", b'0', 3, ""));
        tar.extend(body(b"abc"));
        let record = "path=pax/이름.txt\n";
        let record = format!("{} {record}", record.len() + 3);
        tar.extend(header("PaxHeader", b'x', record.len(), ""));
        tar.extend(body(record.as_bytes()));
        tar.extend(header("short", b'0', 2, ""));
        tar.extend(body(b"ok"));
        tar.extend(header("link", b'2', 0, ""));
        tar.extend(vec![0u8; 1024]);
        let mut seen = Vec::new();
        tar_walk(&tar[..], |entry, data| {
            let mut text = String::new();
            data.read_to_string(&mut text)?;
            seen.push((entry.path.clone(), entry.kind, text));
            Ok(())
        })
        .unwrap();
        assert_eq!(seen[0], ("plugins/".into(), TarKind::Dir, String::new()));
        assert_eq!(seen[1], ("plugins/a.txt".into(), TarKind::File, "hello".into()));
        assert_eq!(seen[2], (long, TarKind::File, "abc".into()));
        assert_eq!(seen[3], ("pax/이름.txt".into(), TarKind::File, "ok".into()));
        assert_eq!(seen[4].1, TarKind::Link);
        assert_eq!(seen.len(), 5);
    }

    #[test]
    fn tar_검사합이_틀리면_멈춘다() {
        let mut h = header("a", b'0', 0, "");
        h[0] = b'b';
        assert!(tar_walk(&h[..], |_, _| Ok(())).is_err());
    }

    #[test]
    fn 압축_안의_경로를_검사한다() {
        assert_eq!(safe_relative("plugins/a.jar"), Some(vec!["plugins".into(), "a.jar".into()]));
        assert_eq!(safe_relative("./bin/"), Some(vec!["bin".into()]));
        assert_eq!(safe_relative("./"), Some(vec![]));
        assert_eq!(safe_relative("../x"), None);
        assert_eq!(safe_relative("a/../../x"), None);
        assert_eq!(safe_relative("/etc/passwd"), None);
        assert_eq!(safe_relative("C:/Windows"), None);
        assert_eq!(safe_relative("a/con"), None);
        assert_eq!(safe_relative("a\\..\\b"), None);
    }

    #[test]
    fn 감시한_변경을_가린다() {
        assert_eq!(watch_kind(r"src\main\java\A.java"), Some((WatchKind::Java, None)));
        assert_eq!(watch_kind("pom.xml"), Some((WatchKind::Pom, None)));
        assert_eq!(watch_kind(r"core\POM.XML"), Some((WatchKind::Pom, None)));
        assert_eq!(watch_kind(r"src\main\java\pkg"), Some((WatchKind::Bare, None)));
        assert_eq!(watch_kind(r"target\classes\A.java"), Some((WatchKind::Java, Some(0))));
        assert_eq!(watch_kind(".classpath"), Some((WatchKind::Setup, None)));
        assert_eq!(watch_kind(r"lib\gson-2.8.jar"), Some((WatchKind::Setup, None)));
        assert_eq!(watch_kind(r"sub\.classpath"), None);
        assert_eq!(watch_kind(r"target\app.jar"), Some((WatchKind::Setup, Some(0))));
        assert_eq!(watch_kind(r".git\HEAD"), None);
        assert_eq!(watch_kind(r"src\.hidden\A.java"), None);
        assert_eq!(watch_kind(r"README.md"), None);
        assert_eq!(watch_kind(r"node_modules\x"), None);
    }
}
