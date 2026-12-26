//! Java 웹 프로젝트를 톰캣에 올려 실행: 톰캣 찾기·받기·지우기, 프로젝트에 맞는 것 고르기, 포트 확인, 띄우기.
//!
//! - 톰캣은 앱에 싣지 않는다. PC에서 찾고(`find_tomcats`), 없으면 사용자가 버튼을 누를 때 Maven 중앙 저장소에서 받아 sha512를 확인한 뒤
//!   `%LOCALAPPDATA%\cypher\tomcat\apache-tomcat-<판>`에 푼다(`RELEASES` 표).
//! - 사용자의 톰캣 폴더와 프로젝트 폴더에는 아무것도 쓰지 않는다: 설정(`server.xml` 등)·작업 폴더는 `%LOCALAPPDATA%\cypher\tomcat-run\<열쇠>`
//!   (CATALINA_BASE)에 따로 두고, 컴파일한 클래스는 `java-run\<열쇠>\classes`에서 `WEB-INF\classes`로 얹는다. (Maven의 빌드는 제 `target`에 쓴다.)
//! - 연결은 127.0.0.1에만 연다: 같은 망의 다른 PC에서는 접속되지 않는다.
//! - 실행은 배치 파일(`catalina.bat`)을 거치지 않고 프로젝트 JDK의 `java.exe`로 한다. 가상 터미널·작업 개체는 다른 실행과 같아서
//!   멈추면 톰캣도 끝나고 포트가 풀린다(`rust_run_stop`).
//! - 고르기·설정 글 만들기 같은 순수 로직은 `cypher_core::java_tomcat`에 있다.

use crate::java_ide::{self as ide, clean_old, cmd_options, cmd_safe_path, data_dir, download, find_maven, free_work, hold_work, jdk_env, place, read_pom_at, same_path, text_of, unzip, work_dir, Download, JDKS_IN_USE};
use crate::java_plain::{compile_plan, layout_with, read_small, walk, Layout};
use crate::rust_ide::{self as rust, blocking, err, lock};
use cypher_core::java_ide::{self as core, Element};
use cypher_core::java_layout as layout;
use cypher_core::java_tomcat::{self as tomcat, Api, Need, Site, TomcatFacts, Version};
use cypher_core::rust_ide::share_of;
use serde::Serialize;
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;
use tauri::ipc::{Channel, InvokeResponseBody};

/// Cypher가 받아 줄 수 있는 톰캣(크기와 해시를 직접 받아 확인했다).
struct Release {
    major: u32,
    version: &'static str,
    url: &'static str,
    size: u64,
    sha512: &'static str,
}

const RELEASES: &[Release] = &[
    Release {
        major: 9,
        version: "9.0.125",
        url: "https://repo.maven.apache.org/maven2/org/apache/tomcat/tomcat/9.0.125/tomcat-9.0.125.zip",
        size: 14_111_019,
        sha512: "8d7c92305f609c6d6fc2af15bcb9835c95d442706033db3ae9763c423c2224f2ab0a54ca55c2a6fe848c40cc651632be134e03cfbb9ac03edc814a8f4dff1843",
    },
    Release {
        major: 10,
        version: "10.1.63",
        url: "https://repo.maven.apache.org/maven2/org/apache/tomcat/tomcat/10.1.63/tomcat-10.1.63.zip",
        size: 15_374_750,
        sha512: "7861550290421060d7098f339d747400d79816c29a49f54a6545380891b1f8e33080f2762fa680f92fc3d10ee72093b2e0d0392ca2bf1bd65afc657b692a517c",
    },
    Release {
        major: 11,
        version: "11.0.30",
        url: "https://repo.maven.apache.org/maven2/org/apache/tomcat/tomcat/11.0.30/tomcat-11.0.30.zip",
        size: 15_430_919,
        sha512: "808d0d26ab6a7d32af910e4764c50776ea0c92d6d172d89957a07981b43384f5a08aa2a00c692eb1e33ea8d947d8737707d73303a6d1fea46b7d075054c8c87b",
    },
];
/// 푼 톰캣의 크기 한도(11.0.30이 약 17MB).
const MAX_UNPACKED: u64 = 128 << 20;
/// 받는 중인 톰캣의 주 판(0: 없음. 한 번에 하나).
static INSTALLING: AtomicU32 = AtomicU32::new(0);

// ───────────────────────── 찾기 ─────────────────────────

#[derive(Serialize, Clone)]
pub struct Tomcat {
    home: String,
    /// `9.0.125`와 부르는 이름 `9`·`10.1`.
    version: String,
    name: String,
    /// 이 톰캣이 요구하는 자바.
    java: u32,
    /// 어디서 찾았는지: `listed`(등록한 폴더) · `CATALINA_HOME` · `found`(흔한 자리) · `cypher`(Cypher가 받은 것)
    source: &'static str,
    /// 이 프로젝트(와 JDK)에 맞지 않는 까닭.
    problem: Option<String>,
    #[serde(skip)]
    number: Version,
}

/// `lib\catalina.jar`의 ServerInfo.properties, 없으면 RELEASE-NOTES에서 판을 읽는다. jar는 바뀌지 않는 한 한 번만 연다.
fn read_version(home: &Path) -> Option<String> {
    static KNOWN: LazyLock<Mutex<HashMap<PathBuf, (SystemTime, Option<String>)>>> = LazyLock::new(Default::default);
    let jar = home.join("lib").join("catalina.jar");
    let meta = fs::metadata(&jar).ok().filter(|m| m.is_file() && m.len() < 32 << 20)?;
    let time = meta.modified().ok()?;
    if let Some((at, version)) = lock(&KNOWN).get(&jar) {
        if *at == time {
            return version.clone();
        }
    }
    let from_jar = || -> Option<String> {
        let data = fs::read(&jar).ok()?;
        let entry = core::zip_entries(&data).ok()?.into_iter().find(|e| e.name == "org/apache/catalina/util/ServerInfo.properties" && e.size < 64 << 10)?;
        let raw = data.get(entry.data_start..entry.data_start + entry.compressed as usize)?;
        let mut text = Vec::new();
        match entry.method {
            0 => text.extend_from_slice(raw),
            8 => {
                flate2::read::DeflateDecoder::new(raw).take(64 << 10).read_to_end(&mut text).ok()?;
            }
            _ => return None,
        }
        tomcat::server_info(&String::from_utf8_lossy(&text))
    };
    let version = from_jar().or_else(|| {
        let notes = read_small(&home.join("RELEASE-NOTES"))?;
        notes.lines().find_map(|l| l.trim().strip_prefix("Apache Tomcat Version ").map(|v| v.trim().to_string())).filter(|v| tomcat::version_of(v).is_some())
    });
    lock(&KNOWN).insert(jar, (time, version.clone()));
    version
}

/// 톰캣 폴더를 검사한다: 전체 경로, 공유 폴더 아님, `bin\bootstrap.jar`·`lib\catalina.jar`가 있음, 쓸 수 있는 판.
fn check_tomcat(home: &str, source: &'static str) -> Result<Tomcat, String> {
    if share_of(home).is_some() {
        return Err("공유 폴더(네트워크)의 톰캣은 쓰지 않습니다.".into());
    }
    let path = PathBuf::from(home);
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::CurDir | Component::ParentDir)) {
        return Err("톰캣 폴더 경로가 전체 경로가 아닙니다.".into());
    }
    let canonical = fs::canonicalize(&path).map_err(|_| format!("폴더가 없습니다: {home}"))?;
    let shown = text_of(&canonical);
    if share_of(&shown).is_some() {
        return Err("공유 폴더(네트워크)의 톰캣은 쓰지 않습니다.".into());
    }
    if ["bin\\bootstrap.jar", "bin\\tomcat-juli.jar", "lib\\catalina.jar"].iter().any(|f| !canonical.join(f).is_file()) {
        return Err(format!("톰캣 폴더가 아닙니다(bin\\bootstrap.jar나 lib\\catalina.jar가 없습니다): {shown}"));
    }
    let version = read_version(&canonical).ok_or_else(|| format!("톰캣 버전을 읽지 못했습니다: {shown}"))?;
    let number = tomcat::version_of(&version).unwrap_or_default();
    if number.0 < tomcat::MIN_TOMCAT {
        return Err(format!("Tomcat {} 이상만 쓸 수 있습니다(선택한 버전: Tomcat {version}).", tomcat::MIN_TOMCAT));
    }
    Ok(Tomcat { home: shown, name: tomcat::short_version(number), java: tomcat::tomcat_java(number), version, source, problem: None, number })
}

/// Cypher가 받은 톰캣을 두는 폴더.
fn tomcats_dir() -> Result<PathBuf, String> {
    Ok(data_dir()?.join("tomcat"))
}

/// 이 PC에서 톰캣을 찾는다(찾는 차례대로, 같은 폴더는 한 번만): 등록한 폴더 → CATALINA_HOME → 흔한 자리 → Cypher가 받은 것.
fn find_tomcats(listed: &[String]) -> Vec<Tomcat> {
    let mut found: Vec<Tomcat> = Vec::new();
    let mut push = |home: &str, source: &'static str| {
        if let Ok(one) = check_tomcat(home.trim(), source) {
            if !found.iter().any(|f| f.home.eq_ignore_ascii_case(&one.home)) {
                found.push(one);
            }
        }
    };
    for home in listed.iter().take(100) {
        push(home, "listed");
    }
    if let Some(home) = std::env::var_os("CATALINA_HOME") {
        push(&home.to_string_lossy(), "CATALINA_HOME");
    }
    let var = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let drive = var("SystemDrive").map(|d| PathBuf::from(format!("{}\\", d.display()))).unwrap_or_else(|| PathBuf::from("C:\\"));
    let mut bases = vec![drive.clone(), drive.join("dev"), drive.join("tools")];
    for programs in ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"].iter().filter_map(|v| var(v)) {
        bases.extend([programs.join("Apache Software Foundation"), programs]);
    }
    bases.extend(var("USERPROFILE"));
    for base in bases {
        let Ok(entries) = fs::read_dir(&base) else { continue };
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .filter(|e| {
                let name = e.file_name().to_string_lossy().to_lowercase();
                (name.starts_with("tomcat") || name.starts_with("apache-tomcat")) && e.file_type().is_ok_and(|t| t.is_dir())
            })
            .map(|e| e.path())
            .collect();
        dirs.sort();
        for dir in dirs.iter().rev().take(32) {
            push(&text_of(dir), "found");
        }
    }
    let mut own: Vec<PathBuf> = tomcats_dir().ok().and_then(|dir| fs::read_dir(dir).ok()).into_iter().flatten().flatten().filter(|e| !e.file_name().to_string_lossy().starts_with('.')).map(|e| e.path()).collect();
    own.sort();
    for dir in own {
        push(&text_of(&dir), "cypher");
    }
    found
}

/// 고른 톰캣의 폴더(화면이 준 것). 쓸 수 없으면 없는 것으로 본다(분석·컴파일은 톰캣 없이도 한다).
pub(crate) fn chosen_home(home: Option<&str>) -> Option<PathBuf> {
    let home = home.map(str::trim).filter(|h| !h.is_empty())?;
    check_tomcat(home, "listed").ok().map(|t| PathBuf::from(t.home))
}

/// 톰캣이 주는 API jar(`lib\servlet-api.jar`, `jsp-api.jar` …). 구현 jar는 넣지 않는다.
pub(crate) fn api_jars(home: &Path) -> Vec<layout::Library> {
    let mut list: Vec<String> = fs::read_dir(home.join("lib")).into_iter().flatten().flatten().filter(|e| tomcat::api_kind(&e.file_name().to_string_lossy()).is_some()).map(|e| text_of(&e.path())).collect();
    list.sort();
    list.into_iter().map(|path| layout::Library { path, source: None }).collect()
}

// ───────────────────────── 프로젝트가 바라는 것 ─────────────────────────

/// 자바 소스에서 서블릿 API의 import를 찾는다(처음 만난 것. 1500개까지, 파일 앞 32KB만).
fn scan_sources(dir: &Path) -> Option<Api> {
    let mut found = None;
    let mut left = 1500;
    walk(dir, &mut |_, _| true, &mut |_, path, name| {
        if found.is_some() || left == 0 || !name.to_lowercase().ends_with(".java") {
            return;
        }
        left -= 1;
        let mut head = Vec::new();
        if fs::File::open(path).is_ok_and(|f| f.take(32 << 10).read_to_end(&mut head).is_ok()) {
            found = tomcat::source_api(&String::from_utf8_lossy(&head));
        }
    });
    found
}

/// 이 pom부터 부모의 차례로 읽는다(디스크의 relativePath → 로컬 저장소 `~\.m2`). 저장소에 아직 없는 부모는 건너뛴다.
fn pom_chain(dir: &Path) -> Vec<Element> {
    let read = |path: &Path| read_small(path).and_then(|t| core::parse_xml(&t).ok()).filter(|e| e.name == "project");
    let mut chain = Vec::new();
    let mut at = dir.join("pom.xml");
    let Some(mut now) = read(&at) else { return chain };
    for _ in 0..8 {
        let next = now.child("parent").and_then(|parent| {
            let (group, artifact, version) = (parent.text_at("groupId")?, parent.text_at("artifactId")?, parent.text_at("version")?);
            // 빈 relativePath는 디스크에서 찾지 말라는 뜻이다.
            let relative = match parent.child("relativePath") {
                Some(e) => e.text.trim().replace('/', "\\"),
                None => "..\\pom.xml".into(),
            };
            if let Some(path) = Some(&relative).filter(|r| !r.is_empty()).and_then(|r| layout::join_inside(at.parent()?, r)) {
                let path = if path.is_dir() { path.join("pom.xml") } else { path };
                if let Some(found) = read(&path).filter(|p| p.text_at("artifactId").as_deref() == Some(&artifact)) {
                    return Some((path, found));
                }
            }
            let plain = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')) && !s.contains("..");
            if ![&group, &artifact, &version].iter().all(|s| plain(s)) {
                return None;
            }
            let path = PathBuf::from(std::env::var_os("USERPROFILE")?).join(".m2").join("repository").join(group.replace('.', "\\")).join(&artifact).join(&version).join(format!("{artifact}-{version}.pom"));
            read(&path).map(|found| (path, found))
        });
        chain.push(now);
        let Some((path, found)) = next else { return chain };
        (at, now) = (path, found);
    }
    chain
}

/// 톰캣에 올릴 수 있는 Maven 모듈(war). Spring Boot의 것은 넣지 않는다(spring-boot:run으로 돌린다).
#[derive(Serialize, Clone)]
pub struct War {
    /// 프로젝트 폴더에서 본 상대 경로(`/` 구분). 프로젝트 자신이면 빈 글.
    module: String,
    name: String,
    /// 기본 컨텍스트 경로.
    context: String,
}

fn default_context(name: &str) -> String {
    let name = name.trim_matches('/');
    let path = if name.eq_ignore_ascii_case("ROOT") { String::new() } else { tomcat::context_path(name).unwrap_or_default() };
    if path.is_empty() { "/".into() } else { path }
}

/// Maven이 아닌 웹 프로젝트: 웹 폴더가 있으면 프로젝트 자신.
pub(crate) fn own_war(root: &Path, found: &Layout) -> Vec<War> {
    let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let context = default_context(found.context_root.as_deref().unwrap_or(""));
    if found.web && found.web_root.is_some() { vec![War { module: String::new(), name, context }] } else { Vec::new() }
}

/// Maven 프로젝트의 war 모듈들(자신과 모듈, 모듈의 모듈까지. Spring Boot의 것은 빼고).
pub(crate) fn war_modules(root: &Path) -> Vec<War> {
    let mut found = Vec::new();
    let mut queue = vec![(String::new(), 0usize)];
    let mut seen = 0;
    while let Some((module, depth)) = queue.pop() {
        seen += 1;
        let dir = if module.is_empty() { root.to_path_buf() } else { root.join(module.replace('/', "\\")) };
        let Ok(pom) = read_pom_at(&dir) else { continue };
        if depth < 5 && seen < 200 {
            // 끝에서 꺼내므로 거꾸로 넣어야 pom에 적힌 차례가 된다.
            for name in pom.modules.iter().rev() {
                let name = name.replace('\\', "/");
                let at = if module.is_empty() { name } else { format!("{module}/{name}") };
                if tomcat::module_problem(&at).is_none() {
                    queue.push((at, depth + 1));
                }
            }
        }
        if pom.packaging.as_deref() != Some("war") {
            continue;
        }
        let chain = pom_chain(&dir);
        let boot = pom.spring_boot || chain.iter().any(|p| p.text_at("parent/artifactId").as_deref() == Some("spring-boot-starter-parent"));
        if boot {
            continue;
        }
        let war = tomcat::war_pom(&text_of(&dir), &chain);
        found.push(War { context: default_context(war.final_name.as_deref().filter(|_| war.named).unwrap_or(&war.artifact)), name: war.artifact, module });
    }
    found
}

/// war 모듈이 바라는 서블릿 API.
fn war_need(root: &Path, war: &War) -> Need {
    let dir = if war.module.is_empty() { root.to_path_buf() } else { root.join(war.module.replace('/', "\\")) };
    let pom = tomcat::war_pom(&text_of(&dir), &pom_chain(&dir));
    let libraries: Vec<_> = pom.dependencies.iter().map(|name| tomcat::jar_need(name)).collect();
    let web_xml = read_small(&dir.join("src\\main\\webapp\\WEB-INF\\web.xml")).map(|t| tomcat::web_xml_need(&t)).unwrap_or_default();
    tomcat::need_of(scan_sources(&dir.join("src\\main\\java")), &libraries, web_xml, None)
}

fn layout_need(root: &Path, found: &Layout) -> Need {
    let mut libraries: Vec<_> = found.libraries.iter().map(|lib| tomcat::jar_need(lib.path.rsplit('\\').next().unwrap_or(""))).collect();
    libraries.extend(found.web_version.as_deref().map(tomcat::facet_need));
    let web_xml = found.web_root.as_ref().and_then(|web| read_small(&root.join(web).join("WEB-INF").join("web.xml"))).map(|t| tomcat::web_xml_need(&t)).unwrap_or_default();
    let source = found.sources.iter().filter(|s| !s.test).find_map(|s| scan_sources(Path::new(&s.path)));
    tomcat::need_of(source, &libraries, web_xml, found.runtime)
}

#[derive(Serialize)]
pub struct ReleaseRow {
    major: u32,
    name: String,
    version: &'static str,
    size: u64,
    /// 이 프로젝트(와 JDK)에 맞지 않는 까닭.
    problem: Option<String>,
}

#[derive(Serialize)]
pub struct Tomcats {
    /// 찾은 것 모두.
    list: Vec<Tomcat>,
    /// 쓸 것(고른 것이거나 자동). 맞는 것이 없으면 None.
    picked: Option<Tomcat>,
    /// 고른 폴더를 쓸 수 없는 까닭(그때는 자동으로 고른 것이 picked다).
    chosen_problem: Option<String>,
    /// 프로젝트가 바라는 서블릿 API(`javax`·`jakarta`. 모르면 None).
    api: Option<Api>,
    /// 받을 수 있는 것, 그 가운데 권할 것의 주 판, 받는 중인 것의 주 판.
    releases: Vec<ReleaseRow>,
    suggest: u32,
    installing: Option<u32>,
}

/// 이 웹 프로젝트가 쓸 톰캣을 알아본다. `jdk`는 프로젝트 JDK의 주 판, `chosen`은 사용자가 고른 톰캣 폴더, `listed`는 등록한 폴더들.
#[tauri::command]
pub async fn java_tomcats(root: String, jdk: Option<u32>, chosen: Option<String>, listed: Option<Vec<String>>) -> Result<Tomcats, String> {
    blocking(move || {
        if share_of(&root).is_some() {
            return Err("공유 폴더(네트워크)의 프로젝트입니다.".into());
        }
        let root = PathBuf::from(&root);
        if !root.is_absolute() || !root.is_dir() {
            return Err(format!("폴더가 없습니다: {}", root.display()));
        }
        // 여러 war가 든 프로젝트는 첫 모듈을 기준으로 고른다(톰캣은 프로젝트마다 하나).
        let need = if root.join("pom.xml").is_file() { war_modules(&root).first().map(|war| war_need(&root, war)).unwrap_or_default() } else { layout_need(&root, &layout_with(&root, None)) };
        let mut list = find_tomcats(&listed.unwrap_or_default());
        let chosen = chosen.map(|c| c.trim().to_string()).filter(|c| !c.is_empty());
        let mut chosen_problem = None;
        if let Some(home) = &chosen {
            if !list.iter().any(|t| same_path(Path::new(&t.home), Path::new(home))) {
                match check_tomcat(home, "listed") {
                    Ok(one) => list.push(one),
                    Err(e) => chosen_problem = Some(format!("이 프로젝트에 지정한 톰캣을 쓸 수 없어 자동으로 선택합니다. {e}")),
                }
            }
        }
        for one in &mut list {
            one.problem = tomcat::tomcat_problem(one.number, &need, jdk);
        }
        let facts: Vec<TomcatFacts> = list.iter().map(|t| TomcatFacts { home: t.home.clone(), version: t.number }).collect();
        let picked = tomcat::pick_tomcat(&facts, &need, jdk, chosen.as_deref()).map(|i| list[i].clone());
        let releases = RELEASES
            .iter()
            .map(|r| {
                let number = tomcat::version_of(r.version).unwrap_or_default();
                ReleaseRow { major: r.major, name: tomcat::short_version(number), version: r.version, size: r.size, problem: tomcat::tomcat_problem(number, &need, jdk) }
            })
            .collect();
        Ok(Tomcats { list, picked, chosen_problem, api: need.api, releases, suggest: tomcat::tomcat_to_install(&need), installing: Some(INSTALLING.load(Ordering::SeqCst)).filter(|&m| m != 0) })
    })
    .await
}

/// 사용자가 등록하려는 톰캣 폴더를 검사한다. 쓸 수 있으면 그 톰캣.
#[tauri::command]
pub async fn java_tomcat_check(path: String) -> Result<Tomcat, String> {
    blocking(move || check_tomcat(path.trim(), "listed")).await
}

// ───────────────────────── 받기와 지우기 ─────────────────────────

/// 톰캣을 받아 `%LOCALAPPDATA%\cypher\tomcat\apache-tomcat-<판>`에 놓는다(`java_install`이 부른다). 설치한 폴더.
pub(crate) fn install_tomcat(major: u32, say: &dyn Fn(String)) -> Result<String, String> {
    let spec = RELEASES.iter().find(|r| r.major == major).ok_or_else(|| format!("Cypher에서 설치할 수 없는 톰캣입니다: {major}"))?;
    INSTALLING.compare_exchange(0, major, Ordering::SeqCst, Ordering::SeqCst).map_err(|now| format!("이미 Tomcat {now} 설치가 진행 중입니다."))?;
    struct Done;
    impl Drop for Done {
        fn drop(&mut self) {
            INSTALLING.store(0, Ordering::SeqCst);
        }
    }
    let _done = Done;
    let base = tomcats_dir()?;
    let folder = format!("apache-tomcat-{}", spec.version);
    let target = base.join(&folder);
    if check_tomcat(&text_of(&target), "cypher").is_ok_and(|t| t.version == spec.version) {
        say(format!("이미 설치되어 있습니다: {}", target.display()));
        return Ok(text_of(&target));
    }
    let work = work_dir(&base)?;
    let result = (|| -> Result<(), String> {
        let archive = work.join("tomcat.zip");
        download(&Download { what: "Tomcat", url: spec.url, size: spec.size, sha256: None, sha512: Some(spec.sha512) }, &archive, say, None)?;
        say("압축을 푸는 중…".into());
        let out = work.join("out");
        unzip(&fs::read(&archive).map_err(err)?, &out, MAX_UNPACKED)?;
        let inner = out.join(&folder);
        let got = check_tomcat(&text_of(&inner), "cypher")?;
        if got.version != spec.version {
            return Err(format!("다운로드한 톰캣의 버전이 다릅니다: {}", got.version));
        }
        if target.exists() {
            fs::remove_dir_all(&target).map_err(|e| format!("설치가 끝나지 않은 폴더를 삭제하지 못했습니다: {e}"))?;
        }
        place(&inner, &target).map_err(|e| format!("톰캣을 설치 폴더로 옮기지 못했습니다: {e}"))
    })();
    let _ = fs::remove_dir_all(&work);
    result?;
    say(format!("설치했습니다: {}", target.display()));
    crate::log(&format!("Tomcat {}을(를) 설치했습니다: {}", spec.version, target.display()));
    Ok(text_of(&target))
}

/// Cypher가 받은 톰캣을 지운다. 다른 폴더의 것은 지우지 않고, 쓰고 있는 것(떠 있는 분석 서버, 실행 중인 톰캣)도 지우지 않는다.
#[tauri::command]
pub async fn java_tomcat_remove(home: String) -> Result<(), String> {
    blocking(move || {
        let base = fs::canonicalize(tomcats_dir()?).map_err(|_| "Cypher가 설치한 톰캣이 없습니다.".to_string())?;
        ide::remove_received(&base, &home, "톰캣")
    })
    .await
}

// ───────────────────────── 포트 ─────────────────────────

#[derive(Serialize)]
pub struct PortState {
    /// 쓸 수 없는 까닭(누가 쓰고 있는지). 비었으면 None.
    problem: Option<String>,
    /// 그다음의 빈 포트.
    next: Option<u16>,
}

/// 그 포트로 127.0.0.1에 열 수 없는 까닭. 듣는 프로그램이 있으면 그 이름과 번호.
/// (열어 보는 것만으로는 모른다: 다른 프로그램이 `0.0.0.0:8080`으로 듣고 있어도 `127.0.0.1:8080`은 열리는 일이 있고, 그러면 접속이 엇갈린다.)
fn port_problem(port: u16) -> Option<String> {
    if let Some(pid) = crate::peer::listener_on(port) {
        let mut system = sysinfo::System::new();
        let id = sysinfo::Pid::from_u32(pid);
        system.refresh_processes_specifics(sysinfo::ProcessesToUpdate::Some(&[id]), true, sysinfo::ProcessRefreshKind::nothing());
        let name = system.process(id).map(|p| p.name().to_string_lossy().into_owned()).unwrap_or_else(|| "다른 프로그램".into());
        return Some(format!("{name}(PID {pid})이(가) 사용 중입니다"));
    }
    std::net::TcpListener::bind(("127.0.0.1", port)).err().map(|e| match e.kind() {
        std::io::ErrorKind::PermissionDenied => "Windows에서 사용이 제한된 포트입니다(Hyper-V·WSL 등이 예약한 범위)".into(),
        _ => format!("열 수 없습니다: {e}"),
    })
}

/// 포트를 쓸 수 있는지, 쓸 수 없으면 까닭과 그다음의 빈 포트.
#[tauri::command]
pub async fn java_tomcat_port(port: u16) -> Result<PortState, String> {
    blocking(move || {
        let problem = port_problem(port);
        let next = if problem.is_some() { (port.saturating_add(1)..=port.saturating_add(50)).find(|&p| p > port && port_problem(p).is_none()) } else { None };
        Ok(PortState { problem, next })
    })
    .await
}

// ───────────────────────── 띄우기 ─────────────────────────

#[derive(Serialize)]
pub struct TomcatStarted {
    #[serde(flatten)]
    run: rust::RunStarted,
    copies: Vec<(String, String)>,
    /// 주소의 컨텍스트 부분(`/shop`, 뿌리면 빈 글).
    context: String,
    /// JSP가 든 폴더(출력의 JSP 위치를 열 때 쓴다).
    web: String,
    /// 웹 폴더의 `WEB-INF\classes`에 남은, 소스가 없는 클래스(앱이 뜨지 못했을 때 까닭의 후보로 보인다).
    orphans: Vec<String>,
}

/// 톰캣의 설정 폴더에서 베낄 것. `server.xml`·`logging.properties`는 만들어 쓴다.
const CONF: &[&str] = &["web.xml", "catalina.properties", "tomcat-users.xml", "tomcat-users.xsd", "jaspic-providers.xml", "jaspic-providers.xsd"];

/// CATALINA_BASE를 만든다. 앱이 여기에 써 둔 것이 있을 수 있어 작업 폴더(work·temp)와 설정만 새로 만든다.
fn write_base(base: &Path, home: &Path, site: &Site) -> Result<(), String> {
    for name in ["conf", "work", "temp"] {
        let dir = base.join(name);
        if dir.exists() {
            fs::remove_dir_all(&dir).map_err(|e| format!("이전 톰캣 작업 폴더를 삭제하지 못했습니다({}): {e}", dir.display()))?;
        }
    }
    for name in ["conf", "work", "temp", "logs", "webapps"] {
        fs::create_dir_all(base.join(name)).map_err(err)?;
    }
    let (from, to) = (home.join("conf"), base.join("conf"));
    for name in CONF {
        if from.join(name).is_file() {
            // 읽기 전용 표시까지 베끼지 않게 글만 옮긴다.
            fs::write(to.join(name), fs::read(from.join(name)).map_err(err)?).map_err(err)?;
        }
    }
    if let Ok(bytes) = fs::read(from.join("context.xml")) {
        let changed = tomcat::without_resources(&String::from_utf8_lossy(&bytes));
        fs::write(to.join("context.xml"), changed.map(String::into_bytes).unwrap_or(bytes)).map_err(err)?;
    }
    fs::write(to.join("logging.properties"), tomcat::LOGGING).map_err(err)?;
    fs::write(to.join("server.xml"), tomcat::server_xml(site)).map_err(err)
}

/// 30일 넘게 쓰지 않은 톰캣 작업 폴더를 치운다. 톰캣은 이 폴더에서 돌므로 앱이 상대 경로로 만든 것(내장 데이터베이스, 올린 파일, 로그)이
/// 있을 수 있다: Cypher가 만든 것만 지우고 다른 것이 남으면 폴더째 그대로 둔다.
fn clean_runs(base: &Path) {
    clean_old(base, &|dir| {
        for name in ["conf", "work", "temp"] {
            let _ = fs::remove_dir_all(dir.join(name));
        }
        // 비어 있을 때만 지워진다.
        for name in ["logs", "webapps"] {
            let _ = fs::remove_dir(dir.join(name));
        }
        let ours = |name: &str| matches!(name, "last-used" | "project.txt");
        if fs::read_dir(dir).is_ok_and(|entries| entries.flatten().all(|e| ours(&e.file_name().to_string_lossy()))) {
            let _ = fs::remove_dir_all(dir);
        }
    });
}

/// 웹 폴더 밖의 라이브러리 가운데 앱에 얹을 것: (jar, 클래스 폴더). 톰캣이 주는 API와 시험용은 뺀다.
fn extra_of(found: &Layout, web: &Path) -> (Vec<String>, Vec<String>) {
    let inside = format!("{}\\", text_of(&web.join("WEB-INF").join("lib")).to_lowercase());
    let (mut jars, mut dirs) = (Vec::new(), Vec::new());
    for lib in &found.libraries {
        let name = lib.path.rsplit('\\').next().unwrap_or("").to_lowercase();
        let skip = tomcat::api_kind(&name).is_some() || layout::is_servlet_jar(&name) || name.contains("junit") || name.contains("hamcrest");
        if skip || lib.path.to_lowercase().starts_with(&inside) {
            continue;
        }
        if Path::new(&lib.path).is_dir() {
            dirs.push(lib.path.clone());
        } else if name.ends_with(".jar") {
            jars.push(lib.path.clone());
        }
    }
    (jars, dirs)
}

/// 웹 폴더의 `WEB-INF\classes`에 있는 클래스 가운데 이 프로젝트에 소스가 없는 것(몇 개까지만). 이클립스가 예전에 컴파일해 둔 것이
/// 남아 있으면 톰캣이 새로 컴파일한 것과 함께 읽는다: 이름을 바꾼 서블릿의 주소가 겹쳐 앱이 뜨지 못하는 일이 있다.
fn orphan_classes(found: &Layout, web: &Path) -> Vec<String> {
    const SHOWN: usize = 5;
    let mut orphans = Vec::new();
    walk(&web.join("WEB-INF").join("classes"), &mut |_, _| true, &mut |folder, _, name| {
        let Some(class) = name.strip_suffix(".class").filter(|c| orphans.len() < SHOWN && !c.contains('$') && !c.contains('-')) else { return };
        let source = Path::new(folder).join(format!("{class}.java"));
        if !found.sources.iter().any(|s| Path::new(&s.path).join(&source).is_file()) {
            orphans.push(source.with_extension("").to_string_lossy().replace(['\\', '/'], "."));
        }
    });
    orphans
}

/// 웹 프로젝트를 만들어(순수 자바·Eclipse는 javac, Maven은 war:exploded) 톰캣에 올린다. 만들지 못하면 톰캣은 뜨지 않는다.
/// `context`는 컨텍스트 경로, `options`는 자바 선택 사항(Maven이면 `-P프로필`도), `module`은 Maven의 war 모듈(`/` 구분, 프로젝트 자신이면 빈 글).
/// JDK·톰캣·Maven이 없으면 `no-jdk`·`no-tomcat`·`no-maven`으로 시작하는 오류. 멈춤·되살리기는 `rust_run_stop`·`rust_run_reset`.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn java_tomcat_start(
    app: tauri::AppHandle,
    root: String,
    jdk: Option<String>,
    tomcat: Option<String>,
    port: u16,
    context: String,
    options: Vec<String>,
    module: Option<String>,
    cols: u16,
    rows: u16,
    on_output: Channel<InvokeResponseBody>,
) -> Result<TomcatStarted, String> {
    use cypher_core::java_tomcat as rules;
    let (profiles, options): (Vec<String>, Vec<String>) = options.into_iter().partition(|o| o.starts_with("-P"));
    if let Some(problem) = rules::java_options_problem(&options).or_else(|| layout::args_problem(&profiles)) {
        return Err(problem);
    }
    if port == 0 {
        return Err("포트는 1~65535입니다.".into());
    }
    let context = rules::context_path(&context)?;
    let generation = rust::run_generation();
    blocking(move || {
        if share_of(&root).is_some() {
            return Err("공유 폴더(네트워크)의 프로젝트는 실행하지 않습니다.".into());
        }
        let root = PathBuf::from(text_of(&rust::canonical_root(&root)?));
        let home = jdk.as_deref().map(str::trim).filter(|s| !s.is_empty()).ok_or("no-jdk: JDK를 찾지 못했습니다.")?;
        let java = jdk_env(home)?;
        let server = tomcat.as_deref().map(str::trim).filter(|s| !s.is_empty()).ok_or("no-tomcat: 이 프로젝트에 맞는 톰캣을 찾지 못했습니다.")?;
        let server = check_tomcat(server, "listed").map_err(|e| format!("no-tomcat: {e}"))?;
        if java.major < server.java {
            return Err(format!("Tomcat {}은(는) 자바 {} 이상에서 실행됩니다(지금 프로젝트 JDK: {}). 도구 모음의 [JDK]나 [톰캣]에서 다른 버전을 선택하세요.", server.name, server.java, java.major));
        }
        if let Some(problem) = port_problem(port) {
            return Err(format!("포트 {port}: {problem}. 다른 포트를 입력하세요."));
        }
        let server_home = PathBuf::from(&server.home);
        let maven = root.join("pom.xml").is_file();
        let module = module.unwrap_or_default();
        if !maven && !module.is_empty() {
            return Err("모듈은 Maven 프로젝트에만 있습니다.".into());
        }
        let dir = if module.is_empty() {
            root.clone()
        } else {
            if let Some(problem) = rules::module_problem(&module) {
                return Err(problem);
            }
            root.join(module.replace('/', "\\"))
        };

        // 만들기: 명령의 앞부분과, 톰캣에 올릴 것.
        let mut site = Site { port, context: context.clone(), server: read_small(&server_home.join("conf").join("server.xml")), ..Default::default() };
        let mut orphans = Vec::new();
        let runs = data_dir()?.join("tomcat-run");
        let base = runs.join(core::project_key(&text_of(&dir)));
        free_work(&base)?;
        let mut works = vec![base.clone()];
        let (build, copies, web) = if maven {
            let pom = read_pom_at(&dir)?;
            if pom.packaging.as_deref() != Some("war") {
                return Err(format!("war 프로젝트가 아닙니다(pom.xml의 packaging): {}", dir.display()));
            }
            let war = rules::war_pom(&text_of(&dir), &pom_chain(&dir));
            site.doc_base = war.exploded.ok_or("pom.xml의 산출물 이름(finalName)이나 폴더에 값을 알 수 없는 속성(${…})이 있어 톰캣에 배포할 폴더를 알 수 없습니다.")?;
            let found = find_maven(Some(&root)).ok_or("no-maven: Maven을 찾지 못했습니다(프로젝트에 mvnw.cmd가 없고 PATH에도 mvn이 없습니다).")?;
            let path = found.path().to_string();
            if !cmd_safe_path(&path) {
                return Err(format!("Maven 경로에 명령 해석기가 다르게 읽는 글자가 있어 실행하지 않습니다: {path}"));
            }
            let mut build = vec!["call".to_string(), path];
            build.extend(profiles);
            if module.is_empty() {
                build.extend(["process-classes".into(), rules::war_goal(war.plugin.as_deref(), java.major)]);
            } else {
                // 다른 모듈이 만든 jar가 있어야 한다: 전체에서 이 모듈과 그것이 쓰는 모듈만 만든다.
                build.extend(["package", "-DskipTests", "-pl", &module, "-am"].map(String::from));
            }
            (build, Vec::new(), dir.join("src\\main\\webapp"))
        } else {
            if !profiles.is_empty() {
                return Err("-P(Maven 프로필)는 Maven 프로젝트에만 씁니다.".into());
            }
            let found = layout_with(&root, Some(&server_home));
            let web = found.web_root.as_ref().map(|w| if w.is_empty() { root.clone() } else { root.join(w) }).ok_or("웹 폴더(WEB-INF가 든 폴더)를 찾지 못했습니다.")?;
            let compiled = compile_plan(&root, &java, &found, None, false)?;
            site.doc_base = text_of(&web);
            site.classes = Some(text_of(&compiled.classes));
            (site.jars, site.class_dirs) = extra_of(&found, &web);
            orphans = orphan_classes(&found, &web);
            works.push(compiled.work);
            (compiled.argv, compiled.copies, web)
        };
        site.app = read_small(&web.join("META-INF").join("context.xml"));

        write_base(&base, &server_home, &site)?;
        let _ = fs::write(base.join("last-used"), b"");
        let _ = fs::write(base.join("project.txt"), text_of(&dir));
        std::thread::spawn(move || clean_runs(&runs));

        let runner = text_of(&java.bin.join("java.exe"));
        let base = text_of(&base);
        for path in [&runner, &server.home, &base] {
            if !cmd_safe_path(path) {
                return Err(format!("경로에 명령 해석기가 다르게 읽는 글자가 있어 실행하지 않습니다: {path}"));
            }
        }
        // `chcp N>nul & (만들기) && cd /d <작업 폴더> && java … Bootstrap start`. 앱이 상대 경로로 쓰는 파일이 프로젝트 폴더에 생기지 않게
        // 톰캣은 제 작업 폴더에서 띄운다(Maven은 프로젝트 폴더에서 돌아야 래퍼와 .mvn을 찾는다).
        let mut argv: Vec<String> = ["/d", "/c", "chcp", &format!("{}>nul", java.code_page), "&"].iter().map(|s| s.to_string()).collect();
        if !build.is_empty() {
            argv.extend(build);
            argv.push("&&".into());
        }
        if rules::asks_utf8(&options) && java.code_page != 65001 {
            argv.extend(["chcp", "65001>nul", "&&"].map(String::from));
        }
        argv.extend(["cd".into(), "/d".into(), base.clone(), "&&".into(), runner]);
        argv.extend(rules::java_args(&server.home, &base, server.number, java.major, &options));
        if argv.iter().map(|a| a.chars().count() + 3).sum::<usize>() > 8000 {
            return Err("실행할 명령이 너무 깁니다(명령 해석기의 한도 8191자). 자바 옵션을 줄여 주세요.".into());
        }
        let mut vars = java.vars;
        vars.push(("CLASSPATH".into(), format!("{0}\\bin\\bootstrap.jar;{0}\\bin\\tomcat-juli.jar", server.home)));
        let (id, pid) = rust::spawn_run(&app, cmd_options(argv, &root, vars, java.bin, cols, rows)?, generation, "톰캣", on_output)?;
        for work in works {
            hold_work(work, id);
        }
        Ok(TomcatStarted { run: rust::RunStarted::new(id, pid, server.home, text_of(&root)), copies, context, web: text_of(&web), orphans })
    })
    .await
}

/// 떠 있는 분석 서버가 이 폴더(JDK·톰캣)를 쓰고 있는지.
pub(crate) fn in_use(home: &str) -> bool {
    lock(&JDKS_IN_USE).values().flatten().any(|used| same_path(Path::new(used), Path::new(home)))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);
    impl Temp {
        fn new(name: &str) -> Temp {
            let dir = std::env::temp_dir().join(format!("cypher-java-tomcat-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Temp(dir)
        }
        fn put(&self, relative: &str, text: &str) {
            let path = self.0.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// 톰캣처럼 보이는 폴더(판은 RELEASE-NOTES에서).
    fn fake_tomcat(t: &Temp, dir: &str, version: &str) -> String {
        for file in ["bin/bootstrap.jar", "bin/tomcat-juli.jar", "lib/catalina.jar", "lib/servlet-api.jar", "lib/jsp-api.jar"] {
            t.put(&format!("{dir}/{file}"), "x");
        }
        t.put(&format!("{dir}/RELEASE-NOTES"), &format!("\n   Apache Tomcat Version {version}\n"));
        t.put(&format!("{dir}/conf/server.xml"), "<Server><Service name=\"Catalina\"/></Server>");
        t.put(&format!("{dir}/conf/context.xml"), "<Context><Resources/></Context>");
        t.put(&format!("{dir}/conf/web.xml"), "<web-app/>");
        text_of(&fs::canonicalize(t.0.join(dir)).unwrap())
    }

    #[test]
    fn 오래된_작업_폴더에서_앱이_만든_것은_남긴다() {
        let t = Temp::new("runs");
        let old = SystemTime::now() - std::time::Duration::from_secs(40 * 24 * 3600);
        for (key, extra) in [("0123456789abcdef", Some("data/app.mv.db")), ("0123456789abcde0", None), ("0123456789abcde1", Some("logs/app.log"))] {
            for file in ["conf/server.xml", "work/x", "temp/x", "project.txt"] {
                t.put(&format!("{key}/{file}"), "x");
            }
            for name in ["logs", "webapps"] {
                fs::create_dir_all(t.0.join(key).join(name)).unwrap();
            }
            if let Some(extra) = extra {
                t.put(&format!("{key}/{extra}"), "내 자료");
            }
            t.put(&format!("{key}/last-used"), "");
            fs::File::options().write(true).open(t.0.join(key).join("last-used")).unwrap().set_modified(old).unwrap();
        }
        clean_runs(&t.0);
        assert!(t.0.join("0123456789abcdef/data/app.mv.db").is_file() && !t.0.join("0123456789abcdef/work").exists());
        assert!(t.0.join("0123456789abcde1/logs/app.log").is_file());
        assert!(!t.0.join("0123456789abcde0").exists());
    }

    #[test]
    fn 톰캣_폴더를_검사한다() {
        let t = Temp::new("check");
        let home = fake_tomcat(&t, "t9", "9.0.99");
        let found = check_tomcat(&home, "listed").unwrap();
        assert_eq!((found.version.as_str(), found.name.as_str(), found.java), ("9.0.99", "9", 8));
        let old = fake_tomcat(&t, "t7", "7.0.109");
        assert!(check_tomcat(&old, "listed").err().unwrap().contains("8 이상"));
        assert!(check_tomcat(&text_of(&t.0), "listed").err().unwrap().contains("톰캣 폴더가 아닙니다"));
        assert!(check_tomcat("\\\\server\\share\\tomcat", "listed").err().unwrap().contains("공유 폴더"));
        assert!(check_tomcat("tomcat", "listed").is_err());
        assert_eq!(chosen_home(Some(" ")), None);
        let names: Vec<_> = api_jars(Path::new(&home)).into_iter().map(|l| l.path.rsplit('\\').next().unwrap().to_string()).collect();
        assert_eq!(names, ["jsp-api.jar", "servlet-api.jar"]);
    }

    #[test]
    fn war_모듈을_찾는다() {
        let t = Temp::new("wars");
        t.put("pom.xml", "<project><groupId>g</groupId><artifactId>all</artifactId><version>1</version><packaging>pom</packaging><modules><module>core</module><module>apps</module><module>../out</module></modules>\
            <dependencyManagement><dependencies><dependency><groupId>org.springframework</groupId><artifactId>spring-webmvc</artifactId><version>6.1.0</version></dependency></dependencies></dependencyManagement></project>");
        t.put("core/pom.xml", "<project><artifactId>core</artifactId></project>");
        t.put("apps/pom.xml", "<project><artifactId>apps</artifactId><packaging>pom</packaging><modules><module>web</module><module>boot</module></modules></project>");
        t.put("apps/web/pom.xml", "<project><parent><groupId>g</groupId><artifactId>all</artifactId><version>1</version><relativePath>../../pom.xml</relativePath></parent><artifactId>web</artifactId><packaging>war</packaging>\
            <dependencies><dependency><groupId>org.springframework</groupId><artifactId>spring-webmvc</artifactId></dependency></dependencies><build><finalName>shop</finalName></build></project>");
        t.put("apps/boot/pom.xml", "<project><parent><groupId>org.springframework.boot</groupId><artifactId>spring-boot-starter-parent</artifactId><version>3.2.0</version></parent><artifactId>boot</artifactId><packaging>war</packaging></project>");
        let found = war_modules(&t.0);
        assert_eq!(found.iter().map(|w| (w.module.as_str(), w.name.as_str(), w.context.as_str())).collect::<Vec<_>>(), [("apps/web", "web", "/shop")]);
        assert_eq!(war_need(&t.0, &found[0]).api, Some(Api::Jakarta));
        assert_eq!((default_context("ROOT"), default_context("a b"), default_context("")), ("/".into(), "/".into(), "/".into()));
    }

    #[test]
    fn 이클립스_웹이_바라는_것과_얹을_것() {
        let t = Temp::new("eclipse");
        t.put(".project", "<projectDescription><name>shop</name><natures><nature>org.eclipse.wst.common.modulecore.ModuleCoreNature</nature></natures></projectDescription>");
        t.put(".classpath", "<classpath><classpathentry kind=\"src\" path=\"src\"/><classpathentry kind=\"lib\" path=\"ext/x.jar\"/><classpathentry kind=\"lib\" path=\"ext/junit-4.13.jar\"/>\
            <classpathentry kind=\"con\" path=\"org.eclipse.jst.server.core.container/org.eclipse.jst.server.tomcat.runtimeTarget/Apache Tomcat v8.5\"/></classpath>");
        for jar in ["ext/x.jar", "ext/junit-4.13.jar", "WebContent/WEB-INF/lib/y.jar", "WebContent/WEB-INF/lib/servlet-api.jar", "WebContent/WEB-INF/lib/jsp-api-2.0.jar"] {
            t.put(jar, "x");
        }
        t.put("src/a/A.java", "package a;\nimport javax.servlet.http.HttpServlet;\nclass A {}");
        let plain = layout_with(&t.0, None);
        assert_eq!(layout_need(&t.0, &plain), Need { api: Some(Api::Javax), servlet: None, runtime: Some(8) });
        assert!(!plain.needs_servlet);
        assert_eq!(own_war(&t.0, &plain).iter().map(|w| w.context.as_str()).collect::<Vec<_>>(), ["/"]);

        // 톰캣을 고르면 프로젝트에 든 같은 API jar 대신 톰캣의 것을 쓴다(실행할 때도 톰캣의 것이 이긴다).
        let home = fake_tomcat(&t, "tomcat", "9.0.99");
        let with = layout_with(&t.0, Some(Path::new(&home)));
        let names: Vec<_> = with.libraries.iter().map(|l| l.path.to_lowercase()).collect();
        assert_eq!(names.iter().filter(|n| n.contains("servlet-api") || n.contains("jsp-api")).count(), 2);
        assert!(names.iter().filter(|n| n.contains("servlet-api") || n.contains("jsp-api")).all(|n| n.starts_with(&home.to_lowercase())));
        let (jars, dirs) = extra_of(&with, &t.0.join("WebContent"));
        assert_eq!((jars.len(), dirs.len()), (1, 0));
        assert!(jars[0].ends_with("ext\\x.jar"));

        // 소스가 없어진 옛 클래스만 찾는다(안쪽 클래스는 바깥 것으로 안다).
        for class in ["a/A.class", "a/A$1.class", "a/Old.class", "Gone.class"] {
            t.put(&format!("WebContent/WEB-INF/classes/{class}"), "x");
        }
        let mut orphans = orphan_classes(&with, &t.0.join("WebContent"));
        orphans.sort();
        assert_eq!(orphans, ["Gone", "a.Old"]);
    }

    #[test]
    fn 작업_폴더를_만든다() {
        let t = Temp::new("base");
        let home = PathBuf::from(fake_tomcat(&t, "tomcat", "9.0.99"));
        let base = t.0.join("run");
        t.put("run/work/old.class", "x");
        t.put("run/data/app.db", "x");
        write_base(&base, &home, &Site { port: 9476, doc_base: "C:\\x".into(), ..Default::default() }).unwrap();
        assert!(!base.join("work/old.class").exists() && base.join("data/app.db").exists() && base.join("temp").is_dir());
        assert!(!fs::read_to_string(base.join("conf/context.xml")).unwrap().contains("Resources"));
        assert!(fs::read_to_string(base.join("conf/server.xml")).unwrap().contains("address=\"127.0.0.1\""));
        assert!(base.join("conf/web.xml").is_file() && base.join("conf/logging.properties").is_file());
    }

    #[test]
    fn 쓰는_포트를_알아본다() {
        let taken = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = taken.local_addr().unwrap().port();
        assert!(port_problem(port).unwrap().contains(&format!("PID {}", std::process::id())));
        // 모든 주소로 듣는 것도 안다.
        let wide = std::net::TcpListener::bind(("0.0.0.0", 0)).unwrap();
        assert!(port_problem(wide.local_addr().unwrap().port()).is_some());
        let six = std::net::TcpListener::bind(("::1", 0));
        if let Ok(six) = six {
            assert!(port_problem(six.local_addr().unwrap().port()).is_some());
        }
        drop(taken);
        assert_eq!(port_problem(port), None);
    }
}
