//! Java 웹 프로젝트를 톰캣에 올리는 일의 순수 로직. 파일을 찾고 읽고 띄우는 일은 앱(`java_tomcat.rs`)이 한다.
//!
//! - 프로젝트가 바라는 서블릿 API(javax·jakarta)와 그 판: 소스의 import, 라이브러리·pom의 좌표, web.xml, Eclipse의 서버 이름
//! - 톰캣 고르기: 프로젝트가 바라는 것과 JDK에 맞는 것
//! - 컨텍스트 경로 검사, `server.xml`·`context.xml` 만들기, 자바 인자
//! - war 프로젝트의 pom: 산출물 이름, war 플러그인의 판, 의존성(부모 pom까지 합쳐)

use crate::java_ide::{parse_xml, resolve, Element, CMD_SPECIAL};
use crate::java_layout::args_problem;
use serde::Serialize;
use std::collections::HashMap;

/// 쓸 수 있는 가장 낮은 톰캣. 7까지는 `<Resources>`의 `PreResources`가 없어 컴파일한 클래스를 얹지 못한다.
pub const MIN_TOMCAT: u32 = 8;

/// 톰캣의 판(9.0.125 → (9, 0, 125)).
pub type Version = (u32, u32, u32);

/// `9.0.125`·`9.0.125.0`·`10.1.0-M1`을 읽는다.
pub fn version_of(text: &str) -> Option<Version> {
    let mut parts = text.trim().split('.').map(|p| p.chars().take_while(char::is_ascii_digit).collect::<String>().parse::<u32>().ok());
    Some((parts.next()??, parts.next().flatten().unwrap_or(0), parts.next().flatten().unwrap_or(0)))
}

/// 사람이 부르는 톰캣의 이름: 9, 10.1, 11(10은 10.0과 10.1이 다르다).
pub fn short_version(v: Version) -> String {
    if v.0 == 10 || (v.0 == 8 && v.1 > 0) { format!("{}.{}", v.0, v.1) } else { v.0.to_string() }
}

/// `lib\catalina.jar`의 `ServerInfo.properties`에서 판을 읽는다.
pub fn server_info(text: &str) -> Option<String> {
    let value = |key: &str| text.lines().find_map(|l| l.trim().strip_prefix(key)?.trim_start().strip_prefix('=').map(|v| v.trim().to_string()));
    value("server.info").and_then(|v| v.strip_prefix("Apache Tomcat/").map(String::from)).or_else(|| value("server.number")).filter(|v| version_of(v).is_some())
}

/// 그 톰캣이 요구하는 가장 낮은 자바.
pub fn tomcat_java(v: Version) -> u32 {
    match (v.0, v.1) {
        (0..=8, _) => 7,
        (9, _) | (10, 0) => 8,
        (10, _) => 11,
        _ => 17,
    }
}

// ───────────────────────── 프로젝트가 바라는 것 ─────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Api {
    /// `javax.servlet`(톰캣 9까지)
    Javax,
    /// `jakarta.servlet`(톰캣 10부터)
    Jakarta,
}

/// 프로젝트가 바라는 서블릿 API. 알 수 없으면 `api`가 None이다(JSP만 있는 것 등: 아무 톰캣이나 된다).
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Need {
    pub api: Option<Api>,
    /// 서블릿의 판(4.0, 6.1 …).
    pub servlet: Option<(u32, u32)>,
    /// Eclipse 프로젝트가 정해 둔 톰캣의 주 판.
    pub runtime: Option<u32>,
}

/// 자바 소스의 import에서.
pub fn source_api(text: &str) -> Option<Api> {
    text.lines().find_map(|line| {
        let rest = line.trim_start().strip_prefix("import")?.trim_start();
        let name = rest.strip_prefix("static").map_or(rest, str::trim_start);
        if name.starts_with("jakarta.servlet") {
            Some(Api::Jakarta)
        } else {
            name.starts_with("javax.servlet").then_some(Api::Javax)
        }
    })
}

fn by_servlet(version: (u32, u32)) -> Api {
    if version.0 >= 5 { Api::Jakarta } else { Api::Javax }
}

fn two(text: &str) -> Option<(u32, u32)> {
    version_of(text).map(|v| (v.0, v.1))
}

/// web.xml의 이름공간과 판에서.
pub fn web_xml_need(text: &str) -> (Option<Api>, Option<(u32, u32)>) {
    let Ok(root) = parse_xml(text) else { return (None, None) };
    if root.name != "web-app" {
        return (None, None);
    }
    let version = root.attr("version").and_then(two);
    let space = root.attr("xmlns").unwrap_or("");
    let api = if space.contains("jakarta.ee") {
        Some(Api::Jakarta)
    } else if space.contains("java.sun.com") || space.contains("jcp.org") || text.contains("DTD Web Application") {
        Some(Api::Javax)
    } else {
        version.map(by_servlet)
    };
    (api, version)
}

/// Eclipse 웹 모듈(facet)의 판에서.
pub fn facet_need(version: &str) -> (Option<Api>, Option<(u32, u32)>) {
    let version = two(version);
    (version.map(by_servlet), version)
}

/// `.classpath`의 서버 항목(`…tomcat.runtimeTarget/Apache Tomcat v9.0`)에서 톰캣의 주 판.
pub fn runtime_target(path: &str) -> Option<u32> {
    let name = path.split("tomcat.runtimeTarget/").nth(1)?;
    let at = name.rfind('v')?;
    version_of(&name[at + 1..]).map(|v| v.0)
}

/// jar 이름(또는 `artifact-판.jar`로 만든 Maven 좌표)에서.
pub fn jar_need(name: &str) -> (Option<Api>, Option<(u32, u32)>) {
    let name = name.to_lowercase();
    let stem = name.strip_suffix(".jar").unwrap_or(&name);
    let (base, version) = match stem.char_indices().find(|&(i, c)| c == '-' && stem[i + 1..].starts_with(|c: char| c.is_ascii_digit())) {
        Some((i, _)) => (&stem[..i], two(&stem[i + 1..])),
        None => (stem, None),
    };
    let since = |least: u32| (version.map(|v| if v.0 >= least { Api::Jakarta } else { Api::Javax }), None);
    match base {
        // jakarta.servlet-api 4.x는 이름만 바뀐 javax.servlet이다.
        "jakarta.servlet-api" => (version.map(by_servlet), version),
        "javax.servlet-api" | "servlet-api" => (version.map(by_servlet).or(Some(Api::Javax)).filter(|_| base != "servlet-api" || version.is_some()), version),
        "jakarta.servlet.jsp.jstl" | "jakarta.servlet.jsp.jstl-api" => since(2),
        "jstl" | "javax.servlet.jsp.jstl" | "javax.servlet.jsp.jstl-api" => (Some(Api::Javax), None),
        // 스프링 7은 서블릿 6.1(톰캣 11)이 있어야 한다.
        "spring-web" | "spring-webmvc" | "spring-core" | "spring-context" | "spring-framework-bom" => {
            let api = since(6).0;
            (api, version.filter(|v| v.0 >= 7).map(|_| (6, 1)))
        }
        "spring-boot" | "spring-boot-dependencies" | "spring-boot-starter-web" => since(3),
        _ => (None, None),
    }
}

/// 모은 것을 합친다. 소스의 import가 가장 확실하고, 그다음이 라이브러리(여럿이면 앞의 것), web.xml, Eclipse의 서버 이름이다.
/// (web.xml의 이름공간은 옛것 그대로 두고 소스만 옮긴 프로젝트가 흔하다. 톰캣은 옛 web.xml도 읽는다.)
pub fn need_of(source: Option<Api>, libraries: &[(Option<Api>, Option<(u32, u32)>)], web_xml: (Option<Api>, Option<(u32, u32)>), runtime: Option<u32>) -> Need {
    let api = source
        .or_else(|| libraries.iter().find_map(|(api, _)| *api))
        .or(web_xml.0)
        .or_else(|| runtime.map(|major| if major >= 10 { Api::Jakarta } else { Api::Javax }));
    let servlet = libraries.iter().map(|(_, v)| *v).chain([web_xml.1]).flatten().filter(|v| api.is_none_or(|api| by_servlet(*v) == api)).max();
    Need { api, servlet, runtime }
}

// ───────────────────────── 톰캣 고르기 ─────────────────────────

/// 고르기에 쓰는 사실만. 목록의 차례가 "먼저 찾은 것"의 차례다(등록한 것이 앞).
#[derive(Debug, Clone, PartialEq)]
pub struct TomcatFacts {
    pub home: String,
    pub version: Version,
}

/// 그 톰캣이 바라는 서블릿 API를 주는지. 맞지 않으면 까닭.
fn api_problem(v: Version, need: &Need) -> Option<String> {
    let name = short_version(v);
    match need.api {
        Some(Api::Javax) if v.0 >= 10 => Some(format!("이 프로젝트는 javax.servlet을 씁니다. Tomcat {name}은(는) jakarta.servlet만 지원하므로 맞지 않습니다(Tomcat 9까지).")),
        Some(Api::Javax) if v.0 < 9 && need.servlet.is_some_and(|s| s >= (4, 0)) => Some(format!("이 프로젝트는 서블릿 4.0을 씁니다. Tomcat {name}에는 없습니다(Tomcat 9 필요).")),
        Some(Api::Jakarta) if v.0 < 10 => Some(format!("이 프로젝트는 jakarta.servlet을 씁니다. Tomcat {name}은(는) javax.servlet만 지원하므로 맞지 않습니다(Tomcat 10.1 이상).")),
        Some(Api::Jakarta) if v.0 < 11 && need.servlet.is_some_and(|s| s >= (6, 1)) => Some(format!("이 프로젝트는 서블릿 6.1을 씁니다. Tomcat {name}에는 없습니다(Tomcat 11 필요).")),
        Some(Api::Jakarta) if (v.0, v.1) < (10, 1) && need.servlet.is_some_and(|s| s >= (6, 0)) => Some(format!("이 프로젝트는 서블릿 6.0을 씁니다. Tomcat {name}에는 없습니다(Tomcat 10.1 이상).")),
        _ => None,
    }
}

/// 이 프로젝트와 JDK에서 그 톰캣을 쓸 때의 문제(없으면 None).
pub fn tomcat_problem(v: Version, need: &Need, jdk: Option<u32>) -> Option<String> {
    api_problem(v, need).or_else(|| {
        let java = tomcat_java(v);
        jdk.filter(|&jdk| jdk < java).map(|jdk| format!("Tomcat {}은(는) 자바 {java} 이상에서 실행됩니다. 지금 프로젝트 JDK는 {jdk}입니다.", short_version(v)))
    })
}

/// 쓸 톰캣(`list`에서의 자리). `chosen`은 사용자가 이 프로젝트에 고른 폴더(맞지 않아도 그대로 쓴다: 화면이 알린다).
/// 없으면 문제가 없는 것 가운데 Eclipse가 정해 둔 판 → javax면 가장 높은 것, jakarta면 바라는 판에 가장 가까운(낮은) 것, 모르면 9에 가까운 것.
pub fn pick_tomcat(list: &[TomcatFacts], need: &Need, jdk: Option<u32>, chosen: Option<&str>) -> Option<usize> {
    let plain = |s: &str| s.replace('/', "\\").trim_end_matches('\\').to_lowercase();
    if let Some(chosen) = chosen {
        if let Some(found) = list.iter().position(|t| plain(&t.home) == plain(chosen)) {
            return Some(found);
        }
    }
    let rank = |v: Version| -> (bool, i64) {
        let line = i64::from(v.0) * 100 + i64::from(v.1);
        let order = match need.api {
            Some(Api::Javax) => -line,
            Some(Api::Jakarta) => line,
            None => (line - 900).abs(),
        };
        (need.runtime != Some(v.0), order)
    };
    list.iter()
        .enumerate()
        .filter(|(_, t)| tomcat_problem(t.version, need, jdk).is_none())
        .min_by_key(|(index, t)| (rank(t.version), std::cmp::Reverse(t.version.2), *index))
        .map(|(index, _)| index)
}

/// 받으라고 권할 톰캣의 주 판(받을 수 있는 것: 9, 10(10.1), 11).
pub fn tomcat_to_install(need: &Need) -> u32 {
    match need.api {
        Some(Api::Jakarta) if need.servlet.is_some_and(|s| s >= (6, 1)) || need.runtime.is_some_and(|r| r >= 11) => 11,
        Some(Api::Jakarta) => 10,
        _ => 9,
    }
}

/// 톰캣 `lib` 폴더의 API jar의 종류(구현 jar면 None). 프로젝트의 것과 겹치는지 견줄 때도 쓴다.
pub fn api_kind(name: &str) -> Option<&'static str> {
    let name = name.to_lowercase();
    if !name.ends_with(".jar") {
        return None;
    }
    // jsp-api는 `javax.servlet.jsp-api`처럼 servlet을 품은 이름도 있어 먼저 본다.
    [("jsp-api", "jsp"), ("el-api", "el"), ("websocket-client-api", "websocket-client"), ("websocket-api", "websocket"), ("annotations-api", "annotations"), ("annotation-api", "annotations"), ("jaspic-api", "jaspic"), ("servlet-api", "servlet")]
        .iter()
        .find(|(part, _)| name.strip_suffix(".jar").is_some_and(|stem| stem == *part || stem.starts_with(&format!("{part}-")) || stem.contains(&format!(".{part}"))))
        .map(|(_, kind)| *kind)
}

// ───────────────────────── 실행 설정 ─────────────────────────

/// 컨텍스트 경로를 톰캣의 꼴로: 뿌리면 빈 글, 아니면 `/shop`·`/a/b`. 쓸 수 없으면 까닭.
pub fn context_path(text: &str) -> Result<String, String> {
    let inner = text.trim().trim_matches('/');
    if inner.is_empty() {
        return Ok(String::new());
    }
    let fine = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '~' | '/');
    if inner.chars().count() > 100 || !inner.chars().all(fine) || inner.split('/').any(|p| p.is_empty() || p == "." || p == "..") {
        return Err(format!("컨텍스트 경로로 쓸 수 없습니다: {text} (글자·숫자와 - _ . ~ 만, 예: /shop)"));
    }
    Ok(format!("/{inner}"))
}

/// 사용자가 적은 자바 선택 사항(`-Xmx1g`, `-Dspring.profiles.active=local`)의 문제.
pub fn java_options_problem(options: &[String]) -> Option<String> {
    args_problem(options).or_else(|| {
        options.iter().find_map(|option| {
            if !option.starts_with('-') {
                return Some(format!("자바 옵션은 -로 시작해야 합니다: {option} (예: -Xmx1g -Dspring.profiles.active=local)"));
            }
            let name = option.split(['=', ':']).next().unwrap_or("");
            let ours = matches!(name, "-jar" | "-cp" | "-classpath" | "--class-path" | "-p" | "--module-path" | "-m" | "--module" | "-Djava.io.tmpdir") || name.starts_with("-Dcatalina.");
            ours.then(|| format!("이 옵션은 Cypher가 정하므로 쓸 수 없습니다: {option}"))
        })
    })
}

/// 사용자가 자바의 기본 인코딩을 UTF-8로 정했는지(`-Dfile.encoding=UTF-8`): 콘솔도 그것에 맞춰야 기록의 한글이 깨지지 않는다.
pub fn asks_utf8(options: &[String]) -> bool {
    options.iter().rev().find_map(|o| o.strip_prefix("-Dfile.encoding=")).is_some_and(|v| v.eq_ignore_ascii_case("utf-8") || v.eq_ignore_ascii_case("utf8"))
}

/// 톰캣을 띄우는 `java`의 인자(`catalina.bat run`이 하는 것). 클래스패스(`bootstrap.jar;tomcat-juli.jar`)는 환경 변수로 준다.
pub fn java_args(home: &str, base: &str, tomcat: Version, java: u32, options: &[String]) -> Vec<String> {
    let mut args = vec![
        format!("-Djava.util.logging.config.file={base}\\conf\\logging.properties"),
        "-Djava.util.logging.manager=org.apache.juli.ClassLoaderLogManager".into(),
        "-Djdk.tls.ephemeralDHKeySize=2048".into(),
        "-Djava.protocol.handler.pkgs=org.apache.catalina.webresources".into(),
        "-Dsun.io.useCanonCaches=false".into(),
        // 포트를 잡지 못하면 끝낸다(기본은 연결 없이 떠 있어, 뜬 것처럼 보인다).
        "-Dorg.apache.catalina.startup.EXIT_ON_INIT_FAILURE=true".into(),
    ];
    if java >= 9 {
        for package in ["java.base/java.lang", "java.base/java.lang.invoke", "java.base/java.lang.reflect", "java.base/java.io", "java.base/java.util", "java.base/java.util.concurrent", "java.rmi/sun.rmi.transport"] {
            args.push(format!("--add-opens={package}=ALL-UNNAMED"));
        }
        if tomcat.0 >= 11 {
            args.push("--enable-native-access=ALL-UNNAMED".into());
        }
    }
    args.extend(options.iter().cloned());
    if java < 18 && asks_utf8(options) {
        args.extend(["-Dsun.stdout.encoding=UTF-8".into(), "-Dsun.stderr.encoding=UTF-8".into()]);
    }
    args.extend([format!("-Dcatalina.home={home}"), format!("-Dcatalina.base={base}"), format!("-Djava.io.tmpdir={base}\\temp")]);
    args.extend(["org.apache.catalina.startup.Bootstrap".into(), "start".into()]);
    args
}

/// 기록은 콘솔에만 낸다. 톰캣의 기본 설정은 앱이 뜨지 못한 까닭(localhost.log)을 파일에만 적어 [출력]에서 볼 수 없다.
/// 인코딩은 적지 않는다: 자바의 기본 인코딩이 콘솔의 코드 페이지와 같다(앱이 맞춘다).
pub const LOGGING: &str = "# Cypher가 만든 파일입니다.\nhandlers = java.util.logging.ConsoleHandler\n.handlers = java.util.logging.ConsoleHandler\njava.util.logging.ConsoleHandler.level = ALL\njava.util.logging.ConsoleHandler.formatter = org.apache.juli.OneLineFormatter\n";

fn escaped(text: &str) -> String {
    // 속성 안의 줄바꿈은 빈칸이다(XML의 규칙: 여러 줄로 적은 연결 주소 등).
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace("\r\n", " ").replace(['\n', '\r', '\t'], " ")
}

fn write_element(e: &Element, depth: usize, out: &mut String) {
    let pad = "  ".repeat(depth);
    out.push_str(&format!("{pad}<{}", e.name));
    for (name, value) in &e.attrs {
        out.push_str(&format!(" {name}=\"{}\"", escaped(value)));
    }
    let text = e.text.trim();
    if e.children.is_empty() && text.is_empty() {
        out.push_str("/>\n");
    } else if e.children.is_empty() {
        out.push_str(&format!(">{}</{}>\n", escaped(text), e.name));
    } else {
        out.push_str(">\n");
        for child in &e.children {
            write_element(child, depth + 1, out);
        }
        out.push_str(&format!("{pad}</{}>\n", e.name));
    }
}

fn element(name: &str, attrs: &[(&str, &str)]) -> Element {
    Element { name: name.into(), attrs: attrs.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect(), ..Default::default() }
}

/// 톰캣의 `conf\context.xml`(모든 앱의 기본)에서 `<Resources>`를 뺀 글: 있으면 우리가 얹은 클래스가 사라진다. 없으면 None(그대로 베낀다).
pub fn without_resources(text: &str) -> Option<String> {
    let mut root = parse_xml(text).ok()?;
    if root.name != "Context" || root.child("Resources").is_none() {
        return None;
    }
    root.children.retain(|c| c.name != "Resources");
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    write_element(&root, 0, &mut out);
    Some(out)
}

/// 톰캣의 연결에서 이어받을 설정(주소·포트·TLS·AJP는 이어받지 않는다). `URIEncoding="EUC-KR"`처럼 앱의 동작을 바꾸는 것들.
const CONNECTOR: &[&str] = &[
    "URIEncoding", "useBodyEncodingForURI", "relaxedPathChars", "relaxedQueryChars", "maxPostSize", "maxParameterCount", "maxHttpHeaderSize", "maxHttpRequestHeaderSize",
    "maxSavePostSize", "maxSwallowSize", "encodedSolidusHandling", "rejectIllegalHeader", "connectionTimeout", "parseBodyMethods", "maxPartCount", "maxPartHeaderSize",
];

/// 앱 하나를 올리는 `server.xml`에 넣을 것.
#[derive(Debug, Default, Clone)]
pub struct Site {
    pub port: u16,
    /// 톰캣의 꼴(뿌리면 빈 글).
    pub context: String,
    /// 웹 폴더.
    pub doc_base: String,
    /// `WEB-INF\classes`로 얹을 폴더(먼저 이긴다).
    pub classes: Option<String>,
    /// 웹 폴더 밖의 라이브러리: jar는 `WEB-INF\lib`로, 폴더는 `WEB-INF\classes`로 얹는다(웹 폴더의 것이 먼저다).
    pub jars: Vec<String>,
    pub class_dirs: Vec<String>,
    /// 톰캣의 `conf\server.xml`과 앱의 `META-INF\context.xml`(JNDI 자원 등). 읽지 못하는 글이면 없는 것으로 본다.
    pub server: Option<String>,
    pub app: Option<String>,
}

/// `server.xml`: 연결은 127.0.0.1의 HTTP 하나, 종료 포트·AJP·접근 기록 없음, 앱 하나.
pub fn server_xml(site: &Site) -> String {
    let ours = site.server.as_deref().and_then(|t| parse_xml(t).ok()).filter(|e| e.name == "Server").unwrap_or_default();
    let service = ours.child("Service").cloned().unwrap_or_default();

    // 앱의 META-INF\context.xml: server.xml에 적은 앱에는 톰캣이 읽어 주지 않으므로(폴더로 배포할 때만 읽는다) 합친다.
    let app = site.app.as_deref().and_then(|t| parse_xml(t).ok()).filter(|e| e.name == "Context").unwrap_or_default();
    let mut context = element("Context", &[("path", &site.context), ("docBase", &site.doc_base), ("reloadable", "false")]);
    context.attrs.extend(app.attrs.iter().filter(|(n, _)| !matches!(n.as_str(), "path" | "docBase" | "reloadable" | "xmlns")).cloned());
    let mut resources = app.child("Resources").cloned().unwrap_or_else(|| element("Resources", &[]));
    let mounted = |kind: &str, class: &str, base: &str, mount: &str| element(kind, &[("className", &format!("org.apache.catalina.webresources.{class}")), ("base", base), ("webAppMount", mount)]);
    if let Some(classes) = &site.classes {
        resources.children.insert(0, mounted("PreResources", "DirResourceSet", classes, "/WEB-INF/classes"));
    }
    for jar in &site.jars {
        let name = jar.rsplit('\\').next().unwrap_or(jar);
        resources.children.push(mounted("PostResources", "FileResourceSet", jar, &format!("/WEB-INF/lib/{name}")));
    }
    for dir in &site.class_dirs {
        resources.children.push(mounted("PostResources", "DirResourceSet", dir, "/WEB-INF/classes"));
    }
    context.children.push(resources);
    context.children.extend(app.children.into_iter().filter(|c| c.name != "Resources"));

    let mut host = element("Host", &[("name", "localhost"), ("appBase", "webapps"), ("autoDeploy", "false"), ("deployOnStartup", "false"), ("unpackWARs", "false")]);
    host.children.push(context);
    let mut engine = element("Engine", &[("name", "Catalina"), ("defaultHost", "localhost")]);
    engine.children.extend(service.child("Engine").into_iter().flat_map(|e| e.children_named("Realm").cloned()));
    engine.children.push(host);

    let port = site.port.to_string();
    let mut connector = element("Connector", &[("port", &port), ("address", "127.0.0.1"), ("protocol", "HTTP/1.1")]);
    let http = service.children_named("Connector").find(|c| !c.attr("protocol").unwrap_or("").to_lowercase().contains("ajp") && c.attr("SSLEnabled") != Some("true"));
    connector.attrs.extend(http.into_iter().flat_map(|c| c.attrs.iter()).filter(|(n, _)| CONNECTOR.contains(&n.as_str())).cloned());

    let mut inner = element("Service", &[("name", "Catalina")]);
    inner.children.extend([connector, engine]);
    let mut server = element("Server", &[("port", "-1"), ("shutdown", "SHUTDOWN")]);
    server.children.push(element("Listener", &[("className", "org.apache.catalina.core.JreMemoryLeakPreventionListener")]));
    server.children.extend(ours.children_named("GlobalNamingResources").cloned());
    server.children.push(inner);
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!-- Cypher가 만든 파일입니다. 실행할 때마다 새로 씁니다. -->\n");
    write_element(&server, 0, &mut out);
    out
}

// ───────────────────────── war 프로젝트의 pom ─────────────────────────

/// war를 만드는 데 필요한 것(부모 pom까지 합친 것).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct WarPom {
    pub artifact: String,
    /// 산출물의 이름. 풀지 못한 속성이 있으면 None.
    pub final_name: Option<String>,
    /// `war:exploded`가 war를 펼치는 폴더(기본 `target\<이름>`)의 전체 경로.
    pub exploded: Option<String>,
    /// pom에 `finalName`을 적어 두었는지(컨텍스트 경로의 기본값을 정할 때 쓴다).
    pub named: bool,
    /// war 플러그인에 적어 둔 판.
    pub plugin: Option<String>,
    /// 의존성·BOM: `artifact-판.jar`(판을 모르면 `artifact.jar`).
    pub dependencies: Vec<String>,
}

/// `dir`은 모듈의 폴더, `chain`은 이 pom부터 부모의 차례(맨 앞이 이 pom).
pub fn war_pom(dir: &str, chain: &[Element]) -> WarPom {
    let mut properties: HashMap<String, String> = HashMap::new();
    for pom in chain.iter().rev() {
        for property in pom.child("properties").into_iter().flat_map(|p| &p.children) {
            properties.insert(property.name.clone(), property.text.trim().to_string());
        }
    }
    let own = |name: &str| chain.first().and_then(|p| p.text_at(name));
    let inherited = |name: &str| own(name).or_else(|| own(&format!("parent/{name}")));
    for (key, value) in [("artifactId", own("artifactId")), ("version", inherited("version")), ("groupId", inherited("groupId")), ("parent.version", own("parent/version"))] {
        if let Some(value) = value {
            // `${artifactId}`·`${pom.artifactId}`는 옛 꼴이다.
            for prefix in ["project.", "pom.", ""] {
                properties.entry(format!("{prefix}{key}")).or_insert_with(|| value.clone());
            }
        }
    }
    for key in ["project.basedir", "basedir"] {
        properties.insert(key.into(), dir.to_string());
    }
    let place = |text: String| {
        let text = text.replace('/', "\\");
        let full = if text.get(1..3) == Some(":\\") { text } else { format!("{dir}\\{}", text.trim_start_matches(".\\")) };
        Some(full.trim_end_matches('\\').to_string()).filter(|t| !t.contains("${") && t.split('\\').all(|p| p != ".."))
    };
    let build = chain.iter().find_map(|p| p.text_at("build/directory")).and_then(|d| place(resolve(&d, &properties))).unwrap_or_else(|| format!("{dir}\\target"));
    properties.insert("project.build.directory".into(), build.clone());
    let given = chain.iter().find_map(|p| p.text_at("build/finalName"));
    let named = given.is_some();
    let name = resolve(&given.unwrap_or_else(|| "${project.artifactId}-${project.version}".into()), &properties);
    properties.insert("project.build.finalName".into(), name.clone());
    let fill = |text: String| Some(resolve(&text, &properties)).filter(|t| !t.contains("${"));
    let artifact = own("artifactId").and_then(fill).unwrap_or_default();
    let final_name = Some(name).filter(|n| !n.contains("${")).filter(|n| !n.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) && n != "." && n != "..");

    let plugins = |path: &str| chain.iter().filter_map(|p| p.path(path)).flat_map(|l| l.children_named("plugin")).collect::<Vec<_>>();
    let war: Vec<&Element> = [plugins("build/plugins"), plugins("build/pluginManagement/plugins")].concat().into_iter().filter(|p| p.text_at("artifactId").as_deref() == Some("maven-war-plugin")).collect();
    let plugin = war.iter().find_map(|p| p.text_at("version")).and_then(fill);
    let exploded = match war.iter().find_map(|p| p.text_at("configuration/webappDirectory")) {
        Some(given) => place(resolve(&given, &properties)),
        None => final_name.as_ref().map(|name| format!("{build}\\{name}")),
    };

    let managed: Vec<&Element> = chain.iter().filter_map(|p| p.path("dependencyManagement/dependencies")).flat_map(|l| l.children_named("dependency")).collect();
    let version_at = |group: &Option<String>, artifact: &str| managed.iter().find(|d| d.text_at("artifactId").as_deref() == Some(artifact) && d.text_at("groupId") == *group).and_then(|d| d.text_at("version"));
    let mut dependencies = Vec::new();
    let boms = managed.iter().copied().filter(|d| d.text_at("scope").as_deref() == Some("import"));
    for dependency in chain.iter().filter_map(|p| p.child("dependencies")).flat_map(|l| l.children_named("dependency")).chain(boms) {
        let Some(name) = dependency.text_at("artifactId").and_then(fill) else { continue };
        let version = dependency.text_at("version").or_else(|| version_at(&dependency.text_at("groupId"), &name)).and_then(fill);
        dependencies.push(match version {
            Some(version) => format!("{name}-{version}.jar"),
            None => format!("{name}.jar"),
        });
    }
    WarPom { artifact, final_name, exploded, named, plugin, dependencies }
}

/// 판을 적지 않은 pom에 쓸 war 플러그인: Maven 3.2.5·자바 8부터 돌고 JDK 27까지 확인했다(2026-12-24).
pub const WAR_PLUGIN: &str = "3.4.0";

/// 펼친 war를 만드는 목표. 옛 Maven의 기본 판(2.2)을 비롯해 3.3.2보다 낮은 것은 JDK 17 이상에서 돌지 않으므로(직접 확인)
/// 판을 적지 않았거나, 적은 판이 이 JDK에서 돌지 않으면 판을 적어 부른다.
pub fn war_goal(plugin: Option<&str>, java: u32) -> String {
    match plugin.map(version_of) {
        Some(version) if java < 16 || version.is_none_or(|v| v >= (3, 3, 2)) => "war:exploded".into(),
        _ => format!("org.apache.maven.plugins:maven-war-plugin:{WAR_PLUGIN}:exploded"),
    }
}

/// 명령줄에 그대로 넣을 모듈의 상대 경로인지(`-pl`).
pub fn module_problem(module: &str) -> Option<String> {
    let bad = module.starts_with(['/', '\\', '-']) || module.contains(':') || module.split(['/', '\\']).any(|p| p == ".." || p.is_empty()) || module.chars().any(|c| CMD_SPECIAL.contains(&c) || c.is_control() || c == ',');
    bad.then(|| format!("모듈 이름에 쓸 수 없는 글자가 있습니다: {module}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(list: &[&str]) -> Vec<String> {
        list.iter().map(|x| x.to_string()).collect()
    }
    fn tomcats(list: &[Version]) -> Vec<TomcatFacts> {
        list.iter().map(|v| TomcatFacts { home: format!("C:\\t{}.{}.{}", v.0, v.1, v.2), version: *v }).collect()
    }
    const JAVAX: Need = Need { api: Some(Api::Javax), servlet: None, runtime: None };
    const JAKARTA: Need = Need { api: Some(Api::Jakarta), servlet: None, runtime: None };

    #[test]
    fn 톰캣의_판을_읽는다() {
        assert_eq!(server_info("server.info=Apache Tomcat/9.0.125\nserver.number=9.0.125.0\n").as_deref(), Some("9.0.125"));
        assert_eq!(server_info("# x\nserver.info=회사 서버\nserver.number=8.5.100.0"), Some("8.5.100.0".into()));
        assert_eq!(server_info("server.info=x"), None);
        assert_eq!(version_of("10.1.0-M1"), Some((10, 1, 0)));
        assert_eq!((short_version((9, 0, 1)), short_version((10, 1, 5)), short_version((8, 5, 1))), ("9".into(), "10.1".into(), "8.5".into()));
        assert_eq!([(8, 5, 0), (9, 0, 0), (10, 0, 0), (10, 1, 0), (11, 0, 0)].map(tomcat_java), [7, 8, 8, 11, 17]);
    }

    #[test]
    fn 소스와_web_xml에서_api를_안다() {
        assert_eq!(source_api("package a;\n// import javax.servlet.X;\nimport jakarta.servlet.http.HttpServlet;"), Some(Api::Jakarta));
        assert_eq!(source_api("import static javax.servlet.http.X.*;"), Some(Api::Javax));
        assert_eq!(source_api("import javax.sql.DataSource;"), None);
        assert_eq!(web_xml_need(r#"<web-app xmlns="https://jakarta.ee/xml/ns/jakartaee" version="6.0"/>"#), (Some(Api::Jakarta), Some((6, 0))));
        assert_eq!(web_xml_need(r#"<web-app xmlns="http://xmlns.jcp.org/xml/ns/javaee" xmlns:xsi="x" version="4.0"/>"#), (Some(Api::Javax), Some((4, 0))));
        assert_eq!(web_xml_need(r#"<!DOCTYPE web-app PUBLIC "-//Sun Microsystems, Inc.//DTD Web Application 2.3//EN" "http://java.sun.com/dtd/web-app_2_3.dtd"><web-app/>"#), (Some(Api::Javax), None));
        assert_eq!(web_xml_need("<web-app/>"), (None, None));
        assert_eq!(web_xml_need("<x"), (None, None));
    }

    #[test]
    fn 라이브러리_이름에서_api를_안다() {
        let api = |n: &str| jar_need(n).0;
        assert_eq!(api("jakarta.servlet-api-4.0.4.jar"), Some(Api::Javax));
        assert_eq!(jar_need("jakarta.servlet-api-6.1.0.jar"), (Some(Api::Jakarta), Some((6, 1))));
        assert_eq!(jar_need("javax.servlet-api-3.1.0.jar"), (Some(Api::Javax), Some((3, 1))));
        assert_eq!(api("servlet-api-2.5.jar"), Some(Api::Javax));
        // 판이 없는 servlet-api.jar는 어느 톰캣의 것인지 모른다.
        assert_eq!(api("servlet-api.jar"), None);
        assert_eq!((api("spring-webmvc-5.3.31.jar"), api("spring-web-6.2.1.jar"), api("spring-web.jar")), (Some(Api::Javax), Some(Api::Jakarta), None));
        assert_eq!(jar_need("spring-webmvc-7.0.1.jar"), (Some(Api::Jakarta), Some((6, 1))));
        assert_eq!((api("jstl-1.2.jar"), api("gson-2.15.0.jar")), (Some(Api::Javax), None));
    }

    #[test]
    fn 이클립스의_서버와_웹_모듈() {
        assert_eq!(runtime_target("org.eclipse.jst.server.core.container/org.eclipse.jst.server.tomcat.runtimeTarget/Apache Tomcat v9.0"), Some(9));
        assert_eq!(runtime_target("org.eclipse.jst.server.core.container/org.eclipse.jst.server.tomcat.runtimeTarget/Apache Tomcat v10.1 (2)"), Some(10));
        assert_eq!(runtime_target("org.eclipse.jdt.launching.JRE_CONTAINER"), None);
        assert_eq!((facet_need("4.0"), facet_need("6.0"), facet_need("")), ((Some(Api::Javax), Some((4, 0))), (Some(Api::Jakarta), Some((6, 0))), (None, None)));
    }

    #[test]
    fn 모은_것을_합친다() {
        // 소스가 web.xml을 이기고, 맞지 않는 web.xml의 판은 쓰지 않는다.
        let need = need_of(Some(Api::Jakarta), &[(None, None)], (Some(Api::Javax), Some((4, 0))), Some(9));
        assert_eq!(need, Need { api: Some(Api::Jakarta), servlet: None, runtime: Some(9) });
        assert_eq!(need_of(None, &[(Some(Api::Javax), Some((3, 1)))], (Some(Api::Javax), Some((4, 0))), None).servlet, Some((4, 0)));
        assert_eq!(need_of(None, &[], (None, None), Some(10)).api, Some(Api::Jakarta));
        assert_eq!(need_of(None, &[], (None, None), None), Need::default());
    }

    #[test]
    fn 톰캣을_고른다() {
        let list = tomcats(&[(11, 0, 30), (10, 1, 63), (9, 0, 100), (9, 0, 125), (8, 5, 100)]);
        let pick = |need: &Need, jdk: u32| pick_tomcat(&list, need, Some(jdk), None).map(|i| list[i].version);
        assert_eq!(pick(&JAVAX, 8), Some((9, 0, 125)));
        assert_eq!(pick(&JAVAX, 25), Some((9, 0, 125)));
        assert_eq!(pick(&JAKARTA, 21), Some((10, 1, 63)));
        // JDK가 낮아 10.1도 돌지 못한다.
        assert_eq!(pick(&JAKARTA, 8), None);
        assert_eq!(pick(&Need { servlet: Some((6, 1)), ..JAKARTA }, 21), Some((11, 0, 30)));
        assert_eq!(pick(&Need { servlet: Some((6, 1)), ..JAKARTA }, 11), None);
        assert_eq!(pick(&Need::default(), 17), Some((9, 0, 125)));
        // Eclipse가 정해 둔 판이 있으면 그것.
        assert_eq!(pick(&Need { runtime: Some(8), ..JAVAX }, 8), Some((8, 5, 100)));
        assert_eq!(pick(&Need { runtime: Some(11), ..JAKARTA }, 17), Some((11, 0, 30)));
        // 고른 것은 맞지 않아도 그대로.
        assert_eq!(pick_tomcat(&list, &JAVAX, Some(8), Some("c:/T11.0.30/")), Some(0));
        assert_eq!(pick_tomcat(&list, &JAVAX, Some(8), Some("C:\\none")), Some(3));
        assert_eq!(pick_tomcat(&[], &JAVAX, None, None), None);
    }

    #[test]
    fn 맞지_않는_까닭과_권할_판() {
        assert!(tomcat_problem((10, 1, 0), &JAVAX, None).unwrap().contains("javax.servlet"));
        assert!(tomcat_problem((9, 0, 0), &JAKARTA, None).unwrap().contains("10.1 이상"));
        assert!(tomcat_problem((11, 0, 0), &JAKARTA, Some(11)).unwrap().contains("자바 17 이상"));
        assert!(tomcat_problem((8, 5, 0), &Need { servlet: Some((4, 0)), ..JAVAX }, None).is_some());
        assert!(tomcat_problem((10, 0, 0), &Need { servlet: Some((6, 0)), ..JAKARTA }, None).is_some());
        assert_eq!(tomcat_problem((9, 0, 0), &JAVAX, Some(8)), None);
        assert_eq!((tomcat_to_install(&JAVAX), tomcat_to_install(&JAKARTA), tomcat_to_install(&Need::default())), (9, 10, 9));
        assert_eq!(tomcat_to_install(&Need { servlet: Some((6, 1)), ..JAKARTA }), 11);
    }

    #[test]
    fn api_jar의_종류() {
        let names = ["servlet-api.jar", "jsp-api.jar", "el-api.jar", "websocket-api.jar", "websocket-client-api.jar", "annotations-api.jar", "jaspic-api.jar"];
        assert_eq!(names.map(api_kind), [Some("servlet"), Some("jsp"), Some("el"), Some("websocket"), Some("websocket-client"), Some("annotations"), Some("jaspic")]);
        assert_eq!((api_kind("javax.servlet.jsp-api-2.3.3.jar"), api_kind("javax.servlet-api-4.0.1.jar"), api_kind("jakarta.annotation-api-2.1.1.jar")), (Some("jsp"), Some("servlet"), Some("annotations")));
        assert_eq!(["catalina.jar", "tomcat-api.jar", "jasper-el.jar", "model-api.jar", "gson.jar"].map(api_kind), [None; 5]);
    }

    #[test]
    fn 컨텍스트_경로() {
        assert_eq!((context_path("/"), context_path(" "), context_path("shop/"), context_path("/a/b")), (Ok("".into()), Ok("".into()), Ok("/shop".into()), Ok("/a/b".into())));
        assert_eq!(context_path("/쇼핑"), Ok("/쇼핑".into()));
        for bad in ["/a b", "/../x", "/a//b", "/a?b", "/a\"b", "/a%20", "/a\\b", "/."] {
            assert!(context_path(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn 자바_선택_사항() {
        assert_eq!(java_options_problem(&s(&["-Xmx1g", "-Dspring.profiles.active=local"])), None);
        assert_eq!(java_options_problem(&[]), None);
        for bad in ["Xmx1g", "-Dcatalina.base=C:\\x", "-cp", "-Da=b&calc", "-Djava.io.tmpdir=x", ""] {
            assert!(java_options_problem(&s(&[bad])).is_some(), "{bad}");
        }
        assert!(asks_utf8(&s(&["-Dfile.encoding=utf-8"])) && !asks_utf8(&s(&["-Dfile.encoding=UTF-8", "-Dfile.encoding=MS949"])) && !asks_utf8(&[]));
    }

    #[test]
    fn 자바_인자() {
        let args = java_args("C:\\t c", "C:\\b", (9, 0, 125), 8, &s(&["-Xmx1g"]));
        assert!(args.iter().all(|a| !a.starts_with("--")));
        assert!(args.contains(&"-Dcatalina.home=C:\\t c".to_string()) && args.contains(&"-Xmx1g".to_string()));
        assert_eq!(args[args.len() - 2..], s(&["org.apache.catalina.startup.Bootstrap", "start"]));
        let eleven = java_args("C:\\t", "C:\\b", (11, 0, 30), 17, &s(&["-Dfile.encoding=UTF-8"]));
        assert!(eleven.contains(&"--add-opens=java.base/java.lang=ALL-UNNAMED".to_string()) && eleven.contains(&"--enable-native-access=ALL-UNNAMED".to_string()));
        assert!(eleven.contains(&"-Dsun.stdout.encoding=UTF-8".to_string()));
    }

    #[test]
    fn server_xml을_만든다() {
        let text = server_xml(&Site {
            port: 9476,
            context: "/shop".into(),
            doc_base: "C:\\일 감\\R&D\\WebContent".into(),
            classes: Some("C:\\c\\classes".into()),
            jars: s(&["C:\\p\\lib\\x.jar"]),
            class_dirs: s(&["C:\\p\\cls"]),
            server: Some(r#"<Server port="8005"><GlobalNamingResources><Resource name="UserDatabase"/></GlobalNamingResources><Service name="Catalina">
                <Connector port="8009" protocol="AJP/1.3" URIEncoding="x"/><Connector port="80" protocol="HTTP/1.1" URIEncoding="EUC-KR" redirectPort="8443" address="0.0.0.0"/>
                <Engine name="Catalina"><Realm className="a.B"/><Host name="localhost"><Valve className="org.apache.catalina.valves.AccessLogValve"/></Host></Engine></Service></Server>"#.into()),
            app: Some(r#"<Context path="/x" docBase="y" reloadable="true" sessionCookieName="S"><Resource name="jdbc/db" url="jdbc:x?a=1&amp;b=2"/><Resources cachingMaxSize="9"/><WatchedResource>WEB-INF/web.xml</WatchedResource></Context>"#.into()),
        });
        let root = parse_xml(&text).unwrap();
        assert_eq!(root.attr("port"), Some("-1"));
        assert!(root.child("GlobalNamingResources").is_some());
        let connectors: Vec<_> = root.child("Service").unwrap().children_named("Connector").collect();
        assert_eq!(connectors.len(), 1);
        assert_eq!((connectors[0].attr("port"), connectors[0].attr("address"), connectors[0].attr("URIEncoding"), connectors[0].attr("redirectPort")), (Some("9476"), Some("127.0.0.1"), Some("EUC-KR"), None));
        assert!(!text.contains("AccessLogValve") && !text.contains("AJP"));
        assert!(root.path("Service/Engine/Realm").is_some());
        let context = root.path("Service/Engine/Host/Context").unwrap();
        assert_eq!((context.attr("path"), context.attr("docBase"), context.attr("reloadable"), context.attr("sessionCookieName")), (Some("/shop"), Some("C:\\일 감\\R&D\\WebContent"), Some("false"), Some("S")));
        assert_eq!(context.attrs.iter().filter(|(n, _)| n == "path").count(), 1);
        assert_eq!(context.child("Resource").unwrap().attr("url"), Some("jdbc:x?a=1&b=2"));
        assert_eq!(context.text_at("WatchedResource").as_deref(), Some("WEB-INF/web.xml"));
        assert_eq!(context.children_named("Resources").count(), 1);
        let resources = context.child("Resources").unwrap();
        assert_eq!(resources.attr("cachingMaxSize"), Some("9"));
        let mounts: Vec<_> = resources.children.iter().map(|r| (r.name.as_str(), r.attr("webAppMount").unwrap())).collect();
        assert_eq!(mounts, [("PreResources", "/WEB-INF/classes"), ("PostResources", "/WEB-INF/lib/x.jar"), ("PostResources", "/WEB-INF/classes")]);
        // 읽을 것이 없어도 된다.
        assert!(parse_xml(&server_xml(&Site { port: 1, server: Some("<x".into()), app: Some("<y/>".into()), ..Default::default() })).is_ok());
    }

    #[test]
    fn 기본_context_xml에서_resources를_뺀다() {
        assert_eq!(without_resources("<Context><WatchedResource>a</WatchedResource></Context>"), None);
        let text = without_resources("<Context><Resources/><Resource name=\"x\"/></Context>").unwrap();
        assert!(!text.contains("Resources") && text.contains("<Resource name=\"x\"/>"));
    }

    fn pom(text: &str) -> Element {
        parse_xml(text).unwrap()
    }

    #[test]
    fn war의_pom() {
        let child = pom("<project><parent><groupId>g</groupId><artifactId>up</artifactId><version>1.2</version></parent><artifactId>web</artifactId><packaging>war</packaging>\
            <dependencies><dependency><groupId>org.springframework</groupId><artifactId>spring-webmvc</artifactId></dependency>\
            <dependency><groupId>javax.servlet</groupId><artifactId>javax.servlet-api</artifactId><version>${servlet}</version></dependency></dependencies></project>");
        let parent = pom("<project><artifactId>up</artifactId><properties><servlet>4.0.1</servlet><spring.version>5.3.31</spring.version></properties>\
            <dependencyManagement><dependencies><dependency><groupId>org.springframework</groupId><artifactId>spring-webmvc</artifactId><version>${spring.version}</version></dependency></dependencies></dependencyManagement>\
            <build><pluginManagement><plugins><plugin><artifactId>maven-war-plugin</artifactId><version>2.6</version></plugin></plugins></pluginManagement></build></project>");
        let found = war_pom("C:\\p\\web", &[child.clone(), parent]);
        assert_eq!(found.exploded.as_deref(), Some("C:\\p\\web\\target\\web-1.2"));
        assert_eq!((found.final_name.as_deref(), found.named, found.plugin.as_deref()), (Some("web-1.2"), false, Some("2.6")));
        assert_eq!(found.dependencies, s(&["spring-webmvc-5.3.31.jar", "javax.servlet-api-4.0.1.jar"]));
        // 부모를 찾지 못하면 판을 모른다.
        assert_eq!(war_pom("C:\\p", &[child]).dependencies, s(&["spring-webmvc.jar", "javax.servlet-api.jar"]));
        let custom = pom("<project><artifactId>a</artifactId><version>1</version><build><directory>out</directory><plugins><plugin><artifactId>maven-war-plugin</artifactId>\
            <configuration><webappDirectory>${project.build.directory}/exp/${project.build.finalName}</webappDirectory></configuration></plugin></plugins></build></project>");
        assert_eq!(war_pom("C:\\p", &[custom]).exploded.as_deref(), Some("C:\\p\\out\\exp\\a-1"));
        let named = |name: &str| war_pom("C:\\p", &[pom(&format!("<project><artifactId>a</artifactId><version>1</version><build><finalName>{name}</finalName></build></project>"))]).final_name;
        assert_eq!((named("shop"), named("${artifactId}"), named("${git.id}"), named("../x")), (Some("shop".into()), Some("a".into()), None, None));
    }

    #[test]
    fn war_플러그인의_목표() {
        let pinned = "org.apache.maven.plugins:maven-war-plugin:3.4.0:exploded";
        assert_eq!((war_goal(None, 8), war_goal(Some("2.6"), 17), war_goal(Some("2.6"), 8), war_goal(Some("3.5.1"), 27)), (pinned.into(), pinned.into(), "war:exploded".into(), "war:exploded".into()));
        assert_eq!((module_problem("web"), module_problem("apps/web")), (None, None));
        for bad in ["../web", "C:\\x", "-X", "a&b", "a,b", ""] {
            assert!(module_problem(bad).is_some(), "{bad}");
        }
    }
}
