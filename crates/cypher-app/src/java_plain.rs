//! Java 프로젝트 항목 가운데 Maven이 아닌 것(순수 자바, Eclipse): 종류·구성 알아보기, 분석용 프로젝트 만들기, JDK로 직접 컴파일·실행.
//!
//! - 구성(`layout_of`): 소스 폴더, 라이브러리, 인코딩, 자바 판, 웹 모듈. 읽는 규칙은 `cypher_core::java_layout`에 있다.
//! - 분석: jdtls에 사용자의 폴더를 바로 주면 Eclipse 프로젝트의 `.project`를 고쳐 쓰고(직접 확인), 웹 프로젝트의 컨테이너(WEB-INF\lib, 톰캣)를
//!   풀지 못한다. 그래서 `%LOCALAPPDATA%\cypher\jdtls-data\<열쇠>\project`에 분석용 프로젝트를 만들어 소스 폴더를 연결하고 그것을 뿌리로 준다.
//!   사용자의 폴더에는 아무것도 쓰지 않는다.
//! - 실행: `chcp … & javac @인자파일 && java 클래스`. 산출물은 `%LOCALAPPDATA%\cypher\java-run\<열쇠>`에 둔다.
//! - 웹 프로젝트면 고른 톰캣의 API jar(서블릿·JSP 등)를 라이브러리에 더한다(`layout_with`). 분석과 실행이 함께 쓴다. 톰캣에 올리는 실행은 `java_tomcat.rs`에 있다.

use crate::java_ide::{clean_data, cmd_options, cmd_safe_path, data_dir, free_work, hold_work, jdk_env, JdkEnv, new_target, read_pom_at, text_of, write_files, JavaProject, NewJavaProject};
use crate::rust_ide::{self as rust, blocking, err};
use cypher_core::java_ide as core;
use cypher_core::java_layout::{self as layout, Library, RunWhat, Shadow, SourceDir};
use cypher_core::java_tomcat::{api_kind, runtime_target};
use cypher_core::rust_ide::share_of;
use cypher_core::textfile;
use serde::Serialize;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use tauri::ipc::{Channel, InvokeResponseBody};

/// 한 프로젝트에서 보는 파일·폴더 수와 깊이의 한도.
const MAX_ENTRIES: usize = 60_000;
/// 컴파일할 소스를 모을 때 소스 폴더 하나에서 보는 항목의 한도(넘으면 일부만 컴파일하지 않고 실행을 그만둔다).
const MAX_SOURCE_ENTRIES: usize = 300_000;
/// 프로젝트 폴더 전체가 소스 폴더일 때 톰캣에 올리려고 베끼는 자원 파일의 크기 한도.
const MAX_LOOSE_RESOURCE: u64 = 16 << 20;
const MAX_DEPTH: usize = 24;
const MAX_SMALL: u64 = 8 << 20;

/// 프로젝트의 구성.
#[derive(Debug, Default, Clone, Serialize)]
pub struct Layout {
    /// `eclipse` | `plain` | `gradle` | `none`(자바 파일이 없음)
    pub kind: String,
    /// 웹 프로젝트인지, 웹 폴더(상대 경로), 컨텍스트 경로, 웹 모듈(서블릿)의 판.
    pub web: bool,
    pub web_root: Option<String>,
    pub context_root: Option<String>,
    pub web_version: Option<String>,
    /// Eclipse가 정해 둔 톰캣의 주 판.
    pub runtime: Option<u32>,
    pub sources: Vec<SourceDir>,
    pub libraries: Vec<Library>,
    /// 빌드 산출물 폴더(상대 경로, `\` 구분). 나무에서 흐리게 보인다.
    pub outputs: Vec<String>,
    /// Eclipse에 정해 둔 인코딩.
    pub encoding: Option<String>,
    /// 바라는 자바 판(JDK를 고르는 기준)과 문법의 판.
    pub java_version: Option<u32>,
    pub level: Option<u32>,
    /// 풀지 못한 것(사용자 라이브러리, 다른 프로젝트 참조, 없는 파일). 화면이 알린다.
    pub unresolved: Vec<String>,
    /// 웹인데 서블릿 API가 든 jar가 없다(톰캣을 고르면 거짓이 된다).
    pub needs_servlet: bool,
    /// 돌릴 수 있는 테스트: `junit5` | `junit4` | 빈 글.
    pub tests: String,
    #[serde(skip)]
    containers: Vec<String>,
    #[serde(skip)]
    prefs: HashMap<String, String>,
}

/// 글 파일을 읽는다(8MB까지, 인코딩은 알아본다).
pub(crate) fn read_small(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_SMALL {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    Some(textfile::decode(&bytes).map(|d| d.text).unwrap_or_else(|_| String::from_utf8_lossy(&bytes).into_owned()))
}

/// 파일 앞부분에서 package를 읽는다(긴 저작권 글을 생각해 32KB까지). 주석뿐이어서 알 수 없으면 None.
fn package_at(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    fs::File::open(path).ok()?.take(32 << 10).read_to_end(&mut bytes).ok()?;
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        // UTF-16: 자른 자리에 반쪽 글자가 남지 않게 한다.
        bytes.truncate(bytes.len() & !1);
        if bytes.len() == 32 << 10 {
            bytes.truncate(bytes.len() - 2);
        }
        return layout::package_in(&textfile::decode(&bytes).ok()?.text);
    }
    layout::package_in(&String::from_utf8_lossy(&bytes))
}

/// 폴더 나무를 훑는다: 숨은 폴더·`node_modules`·연결(심볼릭 링크)은 들어가지 않는다. `enter(상대 경로, 폴더)`가 거짓이면 그 폴더도 건너뛴다.
pub(crate) fn walk(root: &Path, enter: &mut dyn FnMut(&str, &Path) -> bool, file: &mut dyn FnMut(&str, &Path, &str)) {
    walk_up_to(root, MAX_ENTRIES, enter, file);
}

/// `walk`와 같되 항목을 `left`개까지 본다. 다 보았으면 참.
fn walk_up_to(root: &Path, mut left: usize, enter: &mut dyn FnMut(&str, &Path) -> bool, file: &mut dyn FnMut(&str, &Path, &str)) -> bool {
    let mut stack = vec![(root.to_path_buf(), String::new(), 0usize)];
    while let Some((dir, relative, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| std::cmp::Reverse(e.file_name()));
        for entry in entries {
            if left == 0 {
                return false;
            }
            left -= 1;
            let Ok(kind) = entry.file_type() else { continue };
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || kind.is_symlink() {
                continue;
            }
            let at = if relative.is_empty() { name.clone() } else { format!("{relative}\\{name}") };
            if kind.is_dir() {
                if depth < MAX_DEPTH && !name.eq_ignore_ascii_case("node_modules") && enter(&at, &entry.path()) {
                    stack.push((entry.path(), at, depth + 1));
                }
            } else {
                file(&relative, &entry.path(), &name);
            }
        }
    }
    true
}

const BUILD_DIRS: &[&str] = &["bin", "out", "build", "target", "dist"];
const WEB_DIRS: &[&str] = &["WebContent", "WebRoot", "web", "webapp", "src\\main\\webapp", ""];

fn is_java(name: &str) -> bool {
    name.to_lowercase().ends_with(".java")
}

/// 폴더가 따로 열어야 할 프로젝트인지(그 안의 자바 파일은 이 프로젝트의 것이 아니다).
fn own_project(dir: &Path) -> bool {
    ["pom.xml", ".classpath", "build.gradle", "build.gradle.kts"].iter().any(|f| dir.join(f).is_file())
}

/// 이 프로젝트의 jar들: `dirs` 아래의 모든 jar. 소스 jar는 이름으로 짝지어 붙인다.
fn jars_in(dirs: &[PathBuf]) -> Vec<Library> {
    let mut jars: Vec<(String, PathBuf)> = Vec::new();
    let mut sources: HashMap<String, PathBuf> = HashMap::new();
    for dir in dirs {
        walk(dir, &mut |_, _| true, &mut |_, path, name| {
            let lower = name.to_lowercase();
            if layout::is_source_jar(name) {
                if let Some(stem) = ["-sources.jar", "-source.jar", "-src.jar"].iter().find_map(|end| lower.strip_suffix(end)) {
                    sources.insert(stem.to_string(), path.to_path_buf());
                }
            } else if lower.ends_with(".jar") {
                jars.push((lower.trim_end_matches(".jar").to_string(), path.to_path_buf()));
            }
        });
    }
    let mut seen = std::collections::HashSet::new();
    jars.retain(|(_, path)| seen.insert(path.to_string_lossy().to_lowercase()));
    jars.sort_by(|a, b| a.1.cmp(&b.1));
    jars.into_iter().map(|(stem, path)| Library { path: text_of(&path), source: sources.get(&stem).map(|p| text_of(p)) }).collect()
}

/// 웹 폴더(`WEB-INF`가 든 폴더)의 상대 경로.
fn web_folder(root: &Path, first: &[String]) -> Option<String> {
    first.iter().map(String::as_str).chain(WEB_DIRS.iter().copied()).find(|d| layout::join_inside(root, d).is_some_and(|dir| dir.join("WEB-INF").is_dir())).map(String::from)
}

fn source_dir(root: &Path, relative: &str, test: bool) -> SourceDir {
    let path = if relative.is_empty() { root.to_path_buf() } else { root.join(relative) };
    SourceDir { path: text_of(&path), relative: relative.to_string(), test, ..Default::default() }
}

fn file_name(lib: &Library) -> &str {
    lib.path.rsplit('\\').next().unwrap_or("")
}

/// 프로젝트 폴더의 구성을 알아본다. pom.xml이 있는 폴더에는 부르지 않는다(Maven은 m2e가 안다).
pub fn layout_of(root: &Path) -> Layout {
    layout_with(root, None)
}

/// 웹 프로젝트면 `tomcat`의 API jar를 더한 구성. 프로젝트에 같은 종류의 API jar가 있으면 톰캣의 것을 쓴다: 실행할 때도 톰캣의 것이
/// 이기고(톰캣은 앱에 든 서블릿·JSP·EL API를 읽지 않는다), 둘 다 있으면 판이 다른 같은 클래스가 섞인다. `annotation`만은 앱의 것도 읽는다.
pub(crate) fn layout_with(root: &Path, tomcat: Option<&Path>) -> Layout {
    let mut found = Layout::default();
    let classpath = read_small(&root.join(".classpath")).and_then(|t| layout::read_classpath(&t).ok());
    let gradle = ["build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts"].iter().any(|f| root.join(f).is_file());
    let buildship = classpath.as_ref().is_some_and(|list| list.iter().any(|e| e.path.contains("buildship")));
    if gradle && (classpath.is_none() || buildship) {
        found.kind = "gradle".into();
        found.outputs = vec!["build".into()];
        return found;
    }
    match classpath {
        Some(entries) => eclipse(root, entries, &mut found),
        None => plain(root, &mut found),
    }
    layout::separate_sources(&mut found.sources);
    if let Some(home) = tomcat.filter(|_| found.web) {
        let api = crate::java_tomcat::api_jars(home);
        let given: Vec<_> = api.iter().filter_map(|lib| api_kind(file_name(lib))).filter(|kind| *kind != "annotations").collect();
        found.libraries.retain(|lib| api_kind(file_name(lib)).is_none_or(|kind| !given.contains(&kind)));
        found.libraries.splice(0..0, api);
    }
    let mut seen = std::collections::HashSet::new();
    found.libraries.retain(|lib| seen.insert(lib.path.to_lowercase()));
    let names: Vec<String> = found.libraries.iter().map(|lib| file_name(lib).to_string()).collect();
    found.needs_servlet = found.web && !names.iter().any(|n| layout::is_servlet_jar(n));
    found.tests = layout::junit_kind(&names).into();
    found.outputs.sort();
    found.outputs.dedup();
    found
}

/// 순수 자바: `*.iml`에 적힌 소스 폴더 → package 선언으로 짐작한 소스 뿌리 → 잘 알려진 폴더.
fn plain(root: &Path, found: &mut Layout) {
    let (mut named, mut bare): (Vec<(String, String)>, Vec<String>) = Default::default();
    let mut any = false;
    walk(
        root,
        &mut |relative, dir| !(BUILD_DIRS.contains(&relative.to_lowercase().as_str()) || own_project(dir)),
        &mut |folder, path, name| {
            if !is_java(name) {
                return;
            }
            any = true;
            // module-info.java에는 package가 없다: 짐작에 쓰지 않는다.
            if name.eq_ignore_ascii_case("module-info.java") {
                return;
            }
            match package_at(path) {
                Some(package) if package.is_empty() => bare.push(folder.to_string()),
                Some(package) => named.extend(layout::source_root(folder, &package).map(|at| (at, folder.to_string()))),
                None => {}
            }
        },
    );
    if !any {
        found.kind = "none".into();
        return;
    }
    found.kind = "plain".into();
    let iml: Vec<(String, bool)> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().to_lowercase().ends_with(".iml"))
        .filter_map(|e| read_small(&e.path()))
        .flat_map(|t| layout::read_iml(&t))
        .filter(|(dir, _)| layout::join_inside(root, dir).is_some_and(|dir| dir.is_dir()))
        .collect();
    let mut chosen = if iml.is_empty() { layout::choose_roots(&layout::gather_roots(&named, &bare)) } else { iml };
    if chosen.is_empty() {
        // package와 폴더가 하나도 맞지 않는다: 잘 알려진 폴더, 그것도 없으면 뿌리.
        let known = ["src\\main\\java", "src"].iter().find(|d| root.join(d).is_dir()).unwrap_or(&"");
        chosen.push((known.to_string(), false));
    }
    found.sources = chosen.iter().map(|(dir, test)| source_dir(root, dir, *test)).collect();
    found.web_root = web_folder(root, &[]);
    found.web = found.web_root.is_some();
    let mut dirs: Vec<PathBuf> = ["lib", "libs"].iter().map(|d| root.join(d)).filter(|d| d.is_dir()).collect();
    if let Some(web) = &found.web_root {
        dirs.push(root.join(web).join("WEB-INF").join("lib"));
        found.outputs.push(if web.is_empty() { "WEB-INF\\classes".into() } else { format!("{web}\\WEB-INF\\classes") });
    }
    found.libraries = jars_in(&dirs);
    found.outputs.extend(BUILD_DIRS.iter().filter(|d| !found.sources.iter().any(|s| s.relative.eq_ignore_ascii_case(d))).map(|d| d.to_string()));
}

/// Eclipse: `.classpath`와 `.project`·`.settings`.
fn eclipse(root: &Path, entries: Vec<layout::ClasspathEntry>, found: &mut Layout) {
    found.kind = "eclipse".into();
    let project = read_small(&root.join(".project")).and_then(|t| layout::read_eclipse_project(&t).ok()).unwrap_or_default();
    let settings = root.join(".settings");
    let prefs = |name: &str| read_small(&settings.join(name)).map(|t| layout::read_prefs(&t)).unwrap_or_default();
    found.prefs = prefs("org.eclipse.jdt.core.prefs");
    found.encoding = prefs("org.eclipse.core.resources.prefs").remove("encoding/<project>");
    let (web_folders, context) = read_small(&settings.join("org.eclipse.wst.common.component")).map(|t| layout::read_web_component(&t)).unwrap_or_default();
    let (web_version, facet_java) = read_small(&settings.join("org.eclipse.wst.common.project.facet.core.xml")).map(|t| layout::read_facets(&t)).unwrap_or_default();
    found.web_root = web_folder(root, &web_folders);
    found.web = project.web() && (web_version.is_some() || !web_folders.is_empty() || found.web_root.is_some())
        || found.web_root.is_some()
        || entries.iter().any(|e| e.path == "org.eclipse.jst.j2ee.internal.web.container");
    found.web_version = web_version;
    found.context_root = context;

    // 항목의 경로: 이 프로젝트 안(상대, `/프로젝트이름/…`, 연결한 폴더) 또는 이 컴퓨터의 전체 경로. 다른 프로젝트·공유 폴더는 None.
    let own = format!("/{}/", project.name);
    let locate = |path: &str| -> Option<PathBuf> {
        if let Some(full) = layout::drive_path(path) {
            return Some(PathBuf::from(full));
        }
        let inside = path.strip_prefix(&own).unwrap_or(path);
        if inside.starts_with(['/', '\\']) || inside.split(['/', '\\']).any(|p| p == "..") || share_of(path).is_some() {
            return None;
        }
        let (first, rest) = inside.split_once('/').unwrap_or((inside, ""));
        let base = project.links.get(first).map(PathBuf::from);
        match (base, rest) {
            (Some(base), "") => Some(base),
            (Some(base), rest) => layout::join_inside(&base, rest),
            (None, _) if inside.is_empty() => Some(root.to_path_buf()),
            (None, _) => layout::join_inside(root, inside),
        }
    };
    let relative = |path: &Path| path.strip_prefix(root).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| text_of(path));
    let mut java = None;
    let mut web_lib = false;
    for entry in entries {
        match entry.kind.as_str() {
            "src" => {
                if let Some(output) = entry.output.as_deref().and_then(&locate) {
                    found.outputs.push(relative(&output));
                }
                match locate(&entry.path).filter(|p| p.is_dir()) {
                    // 다른 프로젝트 참조(`/other`)이거나 없는 폴더.
                    None if entry.path.starts_with('/') => found.unresolved.push(format!("다른 프로젝트 {}", entry.path.trim_matches('/'))),
                    None => found.unresolved.push(format!("소스 폴더 {}", entry.path)),
                    Some(path) => {
                        let relative = relative(&path);
                        found.sources.push(SourceDir { path: text_of(&path), relative, test: entry.test, excluding: entry.excluding, including: entry.including });
                    }
                }
            }
            "output" => {
                if let Some(output) = locate(&entry.path).filter(|p| p != root) {
                    found.outputs.push(relative(&output));
                }
            }
            "lib" => match locate(&entry.path).filter(|p| p.exists()) {
                Some(path) => {
                    let source = entry.source.as_deref().and_then(&locate).filter(|p| p.exists()).map(|p| text_of(&p));
                    found.libraries.push(Library { path: text_of(&path), source });
                }
                None => found.unresolved.push(format!("라이브러리 {}", entry.path)),
            },
            "var" => {
                // `M2_REPO/junit/…`: 로컬 Maven 저장소. 다른 변수는 Eclipse 작업 공간에만 있어 알 수 없다.
                let path = entry.path.strip_prefix("M2_REPO/").and_then(|rest| layout::join_inside(&PathBuf::from(std::env::var_os("USERPROFILE")?).join(".m2").join("repository"), rest));
                match path.filter(|p| p.is_file()) {
                    Some(path) => found.libraries.push(Library { path: text_of(&path), source: None }),
                    None => found.unresolved.push(format!("라이브러리 {}", entry.path)),
                }
            }
            "con" => {
                if entry.path.starts_with("org.eclipse.jdt.launching.JRE_CONTAINER") {
                    java = layout::container_java(&entry.path);
                } else if entry.path == "org.eclipse.jst.j2ee.internal.web.container" {
                    web_lib = true;
                } else if entry.path.starts_with("org.eclipse.jdt.junit.JUNIT_CONTAINER") {
                    found.containers.push(entry.path);
                } else if let Some(major) = runtime_target(&entry.path) {
                    found.runtime = Some(major);
                } else if let Some(name) = entry.path.strip_prefix("org.eclipse.jdt.USER_LIBRARY/") {
                    found.unresolved.push(format!("사용자 라이브러리 {name}"));
                }
                // 그 밖의 것(EAR 등)은 분석에 쓰이지 않는다.
            }
            _ => {}
        }
    }
    if web_lib || found.web {
        if let Some(web) = &found.web_root {
            found.libraries.extend(jars_in(&[root.join(web).join("WEB-INF").join("lib")]));
        }
    }
    // JUnit 4 컨테이너로 테스트를 돌릴 때 쓸 jar: 분석 서버에 함께 든 것.
    if found.containers.iter().any(|c| c.ends_with("/4") || c.ends_with("/3")) {
        found.libraries.extend(crate::java_ide::bundled_junit4());
    }
    let level = |key: &str| found.prefs.get(&format!("org.eclipse.jdt.core.compiler.{key}")).and_then(|v| core::java_major(v));
    found.level = level("source").or_else(|| level("compliance"));
    found.java_version = java.or(found.level).or_else(|| facet_java.as_deref().and_then(core::java_major));
    found.level = found.level.or(found.java_version);
}

/// 종류와 이름표를 `info`에 채운다(`java_project_info`가 부른다).
pub fn describe(root: &Path, info: &mut JavaProject) {
    if info.pom {
        info.kind = "maven".into();
        let mut modules = vec![root.to_path_buf()];
        modules.extend(info.modules.iter().take(200).filter_map(|m| layout::join_inside(root, m)));
        let mut web = info.packaging.as_deref() == Some("war");
        for (index, dir) in modules.iter().enumerate() {
            web |= dir.join("src\\main\\webapp\\WEB-INF").is_dir();
            if index > 0 {
                if let Ok(pom) = read_pom_at(dir) {
                    info.spring |= pom.spring;
                    info.spring_module |= pom.spring_boot;
                    web |= pom.packaging.as_deref() == Some("war");
                }
            }
        }
        info.web = web;
        info.wars = crate::java_tomcat::war_modules(root);
        info.label = layout::kind_label("maven", info.spring_boot || info.spring_module, info.spring, web);
        return;
    }
    let found = layout_of(root);
    info.kind = found.kind.clone();
    info.web = found.web;
    info.wars = crate::java_tomcat::own_war(root, &found);
    info.java_version = found.java_version;
    info.spring = found.libraries.iter().any(|lib| lib.path.rsplit('\\').next().is_some_and(|n| n.to_lowercase().starts_with("spring-context") || n.to_lowercase().starts_with("spring-web")));
    info.label = layout::kind_label(&found.kind, false, info.spring, found.web);
    if found.kind == "eclipse" {
        info.name = read_small(&root.join(".project")).and_then(|t| layout::read_eclipse_project(&t).ok()).map(|p| p.name).filter(|n| !n.is_empty());
    }
    info.layout = Some(found);
}

// ───────────────────────── 소스 파일과 인코딩 ─────────────────────────

struct SourceFile {
    path: PathBuf,
    /// 소스 폴더의 자리와 그 안의 상대 경로(`/` 구분).
    dir: usize,
    relative: String,
    /// `UTF-8`·`MS949` …. ASCII만 있으면 빈 글(어느 인코딩으로 읽어도 같다).
    encoding: String,
}

/// 소스의 인코딩 이름(자바·Eclipse의 이름). 프로젝트에 정해 둔 것이 한국어·UTF-8이 아니면(`Shift_JIS` 등) UTF-8로 읽히지 않는 파일은 그것으로 본다.
fn encoding_of(bytes: &[u8], given: Option<&str>) -> String {
    if bytes.is_ascii() {
        return String::new();
    }
    let korean = |name: &str| matches!(name.to_uppercase().as_str(), "UTF-8" | "UTF8" | "MS949" | "EUC-KR" | "CP949" | "X-WINDOWS-949" | "KSC5601" | "US-ASCII");
    match textfile::decode(bytes).map(|d| d.encoding) {
        Ok(textfile::CP949) => given.filter(|g| !korean(g)).unwrap_or("MS949").to_string(),
        Ok(textfile::UTF16_LE | textfile::UTF16_BE) => "UTF-16".into(),
        Ok(textfile::UTF8_BOM) => "BOM".into(),
        _ => "UTF-8".into(),
    }
}

/// 프로젝트의 자바 파일들(차례가 늘 같다)과, 빠뜨린 것 없이 다 보았는지.
fn source_files(found: &Layout, tests: bool) -> (Vec<SourceFile>, bool) {
    let mut out = Vec::new();
    let mut complete = true;
    for (index, dir) in found.sources.iter().enumerate() {
        if dir.test && !tests {
            continue;
        }
        let base = PathBuf::from(&dir.path);
        // 소스 폴더가 뿌리 자신이면 그 안의 빌드 폴더·다른 프로젝트는 소스가 아니다.
        let whole = dir.relative.is_empty();
        complete &= walk_up_to(&base, MAX_SOURCE_ENTRIES, &mut |relative, path| !(whole && (BUILD_DIRS.contains(&relative.to_lowercase().as_str()) || own_project(path))), &mut |folder, path, name| {
            if !is_java(name) || name.eq_ignore_ascii_case("module-info.java") {
                return;
            }
            let relative = if folder.is_empty() { name.to_string() } else { format!("{}/{name}", folder.replace('\\', "/")) };
            if dir.takes(&relative) {
                let encoding = fs::read(path).map(|b| encoding_of(&b, found.encoding.as_deref())).unwrap_or_default();
                out.push(SourceFile { path: path.to_path_buf(), dir: index, relative, encoding });
            }
        });
    }
    out.sort_by(|a, b| (a.dir, &a.relative).cmp(&(b.dir, &b.relative)));
    (out, complete)
}

/// 소스 폴더가 프로젝트의 뿌리 자신일 때 그 안에 따로 된 프로젝트들(상대 경로, `/` 구분): 이 프로젝트의 소스가 아니다.
fn inner_projects(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    walk(
        root,
        &mut |relative, dir| {
            let own = own_project(dir);
            if own {
                found.push(relative.replace('\\', "/"));
            }
            !own && !BUILD_DIRS.contains(&relative.to_lowercase().as_str())
        },
        &mut |_, _, _| {},
    );
    found
}

/// 프로젝트의 기준 인코딩: 한글이 든 파일이 모두 한 인코딩이면 그것, UTF-8이 섞였으면 UTF-8, 한글이 없으면 정해 둔 것(없으면 UTF-8).
fn base_encoding(files: &[SourceFile], given: Option<&str>) -> String {
    let used: std::collections::BTreeSet<&str> = files.iter().map(|f| f.encoding.as_str()).filter(|e| !e.is_empty()).collect();
    match used.iter().collect::<Vec<_>>().as_slice() {
        [] => given.unwrap_or("UTF-8").to_string(),
        [one] if !matches!(**one, "BOM" | "UTF-16") => one.to_string(),
        _ => "UTF-8".into(),
    }
}

// ───────────────────────── 분석용 프로젝트 ─────────────────────────

/// 분석용 프로젝트를 `dir`에 만든다. `major`는 프로젝트 JDK의 판(프로젝트가 판을 정하지 않았을 때 쓴다), `tomcat`은 API jar를 줄 톰캣.
/// 돌려주는 글은 구성의 서명이다: 지난번과 다르면 분석 자료를 새로 만든다.
pub fn write_shadow(root: &Path, dir: &Path, major: Option<u32>, tomcat: Option<&Path>) -> Result<String, String> {
    let found = layout_with(root, tomcat);
    if found.kind == "gradle" {
        return Err("Gradle 프로젝트는 분석하지 않습니다.".into());
    }
    let (files, _) = source_files(&found, true);
    let encoding = base_encoding(&files, found.encoding.as_deref());
    let file_encodings = files
        .iter()
        .filter(|f| !f.encoding.is_empty() && f.encoding != encoding)
        .map(|f| (f.dir, f.relative.clone(), if f.encoding == "BOM" { "UTF-8".to_string() } else { f.encoding.clone() }))
        .filter(|(_, _, e)| *e != encoding)
        .collect();
    let mut sources = found.sources.clone();
    for source in sources.iter_mut().filter(|s| s.relative.is_empty()) {
        source.excluding.extend(BUILD_DIRS.iter().map(|d| format!("{d}/")).chain(inner_projects(root).into_iter().map(|d| format!("{d}/"))));
    }
    let shadow = Shadow {
        name: root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "project".into()),
        sources,
        libraries: found.libraries,
        containers: found.containers,
        // 분석 서버의 컴파일러는 8보다 낮은 문법을 모른다.
        java: found.level.or(major).unwrap_or(17).clamp(core::MIN_PROJECT_JDK, core::MAX_KNOWN_JAVA),
        encoding,
        file_encodings,
        prefs: found.prefs,
    };
    let files = layout::shadow_files(&shadow);
    // 서명에는 파일마다의 인코딩을 넣지 않는다: 파일 하나를 저장할 때마다 분석 자료를 새로 만들지 않게(프로젝트를 열 때 prefs로 다시 읽는다).
    let mark: String = files.iter().take(3).map(|(_, text)| text.as_str()).collect();
    if dir.exists() {
        fs::remove_dir_all(dir).map_err(|e| format!("분석용 프로젝트를 새로 만들지 못했습니다: {e}"))?;
    }
    write_files(dir, files)?;
    Ok(mark)
}

// ───────────────────────── 실행 ─────────────────────────

#[derive(Serialize)]
pub struct PlainStarted {
    #[serde(flatten)]
    run: rust::RunStarted,
    /// 인코딩이 달라 UTF-8 사본으로 컴파일한 소스 폴더: (사본 폴더, 원래 폴더). 출력의 위치를 원래 파일로 돌릴 때 쓴다.
    copies: Vec<(String, String)>,
}

/// 컴파일할 준비를 마친 것.
pub(crate) struct Compiled {
    /// 명령의 조각(`javac @인자파일`). 소스가 없으면 비어 있다.
    pub argv: Vec<String>,
    /// 산출물을 두는 작업 폴더(도는 동안 잡아 둔다: `hold_work`).
    pub work: PathBuf,
    pub classes: PathBuf,
    pub copies: Vec<(String, String)>,
}

/// 모든 소스를 처음부터 컴파일할 준비: 산출물 폴더를 비우고, 인코딩이 다른 파일은 사본을 만들고, javac의 인자 파일을 쓴다.
/// `tests`면 시험 소스도 넣는다. 거짓이면(톰캣에 올릴 때) 소스 폴더의 자원 파일을 산출물 폴더로 베낀다.
pub(crate) fn compile_plan(root: &Path, java: &JdkEnv, found: &Layout, given: Option<&str>, tests: bool) -> Result<Compiled, String> {
    let base = data_dir()?.join("java-run");
    let work = base.join(core::project_key(&text_of(root)));
    let classes = work.join("classes");
    let copy = work.join("utf8");
    if text_of(root).contains(';') {
        return Err("폴더 이름에 ;(세미콜론)이 있으면 자바가 클래스패스를 잘못 읽습니다. 폴더 이름을 바꿔 주세요.".into());
    }
    free_work(&work)?;
    for dir in [&classes, &copy] {
        if dir.exists() {
            fs::remove_dir_all(dir).map_err(|e| format!("이전 컴파일 결과를 삭제하지 못했습니다({}): {e}", dir.display()))?;
        }
    }
    fs::create_dir_all(&classes).map_err(err)?;
    let _ = fs::write(work.join("last-used"), b"");
    let _ = fs::write(work.join("project.txt"), text_of(root));
    std::thread::spawn(move || clean_data(&base));

    if !tests {
        copy_resources(root, found, &classes)?;
    }
    let (files, complete) = source_files(found, tests);
    if !complete {
        return Err(format!("소스 폴더에 파일이 너무 많아 실행하지 않습니다(최대 {MAX_SOURCE_ENTRIES}개)."));
    }
    if files.is_empty() {
        return Ok(Compiled { argv: Vec::new(), work, classes, copies: Vec::new() });
    }
    let encoding = given.map(String::from).unwrap_or_else(|| base_encoding(&files, found.encoding.as_deref()));
    let mut paths = Vec::new();
    let mut copied = std::collections::BTreeSet::new();
    for file in &files {
        let differs = given.is_none() && !file.encoding.is_empty() && file.encoding != encoding;
        // javac는 인코딩을 하나만 받는다: 다른 인코딩의 파일은 UTF-8 사본으로 컴파일한다(기준이 UTF-8일 때만 섞인다).
        if differs && !matches!(file.encoding.as_str(), "UTF-8" | "BOM" | "UTF-16" | "MS949") {
            return Err(format!("{}와 UTF-8 파일이 섞여 있어 컴파일하지 않습니다(한국어 인코딩과 UTF-8만 섞어 쓸 수 있습니다). 한 인코딩으로 맞춰 주세요: {}", file.encoding, file.path.display()));
        }
        let text = if differs { fs::read(&file.path).ok().and_then(|b| textfile::decode(&b).ok()) } else { None };
        match text {
            Some(text) => {
                let target = copy.join(format!("src{}", file.dir)).join(file.relative.replace('/', "\\"));
                if let Some(dir) = target.parent() {
                    fs::create_dir_all(dir).map_err(err)?;
                }
                fs::write(&target, text.text).map_err(err)?;
                copied.insert(file.dir);
                paths.push(text_of(&target));
            }
            None => paths.push(text_of(&file.path)),
        }
    }
    let copies = copied.into_iter().map(|i| (text_of(&copy.join(format!("src{i}"))), found.sources[i].path.clone())).collect();

    let mut compile: Vec<String> = vec!["-g".into(), "-encoding".into(), encoding, "-Xmaxerrs".into(), "200".into(), "-d".into(), text_of(&classes)];
    // 클래스패스를 적지 않으면 javac가 환경 변수의 것을 쓴다: 없어도 산출물 폴더를 적는다.
    compile.extend(["-classpath".into(), std::iter::once(text_of(&classes)).chain(found.libraries.iter().map(|lib| lib.path.clone())).collect::<Vec<_>>().join(";")]);
    if let Some(level) = found.level.and_then(|level| layout::javac_level(level, java.major)) {
        compile.extend(["-source".into(), level.clone(), "-target".into(), level, "-Xlint:-options".into()]);
    }
    // 23부터는 주석 처리기(Lombok 등)를 스스로 돌리지 않는다.
    if java.major >= 23 {
        compile.push("-proc:full".into());
    }
    compile.extend(paths);
    let list = work.join("javac.txt");
    // 17까지의 javac는 인자 파일을 시스템 인코딩(949)으로, 18부터는 UTF-8로 읽는다.
    let text = layout::argfile(&compile);
    let ansi = java.code_page == 949;
    fs::write(&list, textfile::encode(&text, if ansi { textfile::CP949 } else { textfile::UTF8 }, textfile::CRLF).map_err(|_| "경로에 이 JDK가 읽지 못하는 글자가 있습니다. 자바 18 이상의 JDK를 선택하거나 폴더 이름을 바꿔 주세요.")?).map_err(err)?;
    let argv = vec![text_of(&java.bin.join("javac.exe")), format!("@{}", text_of(&list))];
    if let Some(path) = argv.iter().find(|path| !cmd_safe_path(path)) {
        return Err(format!("경로에 명령 해석기가 다르게 읽는 글자가 있어 실행하지 않습니다: {path}"));
    }
    Ok(Compiled { argv, work, classes, copies })
}

/// 소스 폴더의 자원 파일(.properties, .xml 등)을 산출물 폴더로 베낀다(Eclipse의 빌드와 같다. 시험 소스의 것은 빼고).
fn copy_resources(root: &Path, found: &Layout, classes: &Path) -> Result<(), String> {
    let web = found.web_root.as_ref().map(|web| root.join(web));
    for source in found.sources.iter().filter(|s| !s.test) {
        // 소스 폴더가 뿌리 자신이면 라이브러리·빌드·웹 폴더는 자원이 아니다.
        let whole = source.relative.is_empty();
        let skip = |relative: &str, path: &Path| {
            let name = relative.to_lowercase();
            whole && (BUILD_DIRS.contains(&name.as_str()) || matches!(name.as_str(), "lib" | "libs" | "web-inf") || own_project(path)) || web.as_deref() == Some(path)
        };
        let mut failed = None;
        walk(Path::new(&source.path), &mut |relative, path| !skip(relative, path), &mut |folder, path, name| {
            let relative = if folder.is_empty() { name.to_string() } else { format!("{}/{name}", folder.replace('\\', "/")) };
            if failed.is_some() || is_java(name) || !source.takes(&relative) {
                return;
            }
            // 프로젝트 폴더 전체가 소스 폴더면 큰 자료 파일까지 실행할 때마다 베끼게 된다.
            if whole && fs::metadata(path).is_ok_and(|m| m.len() > MAX_LOOSE_RESOURCE) {
                return;
            }
            let target = classes.join(relative.replace('/', "\\"));
            // 소스 폴더 여럿에 같은 자원이 있으면 앞 폴더의 것을 쓴다(Eclipse와 같다. 산출물 폴더는 실행마다 비우므로 옛 것이 아니다).
            if target.exists() {
                return;
            }
            let done = target.parent().map_or(Ok(()), fs::create_dir_all).and_then(|()| fs::copy(path, &target));
            failed = done.err().map(|e| format!("리소스 파일을 복사하지 못했습니다({}): {e}", path.display()));
        });
        if let Some(problem) = failed {
            return Err(problem);
        }
    }
    Ok(())
}

/// JDK로 바로 컴파일하고(늘 처음부터) 실행한다. `args`는 `--compile` | `--test 클래스[#메서드]` | `main클래스 인자…`(앞에 `-encoding 이름`, 자바 선택 사항).
/// `tomcat`은 서블릿 API jar를 줄 톰캣 폴더(웹 프로젝트). JDK가 없으면 `no-jdk`로 시작하는 오류. 멈춤·되살리기는 `rust_run_stop`·`rust_run_reset`.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn java_direct_start(app: tauri::AppHandle, root: String, jdk: Option<String>, tomcat: Option<String>, args: Vec<String>, cols: u16, rows: u16, on_output: Channel<InvokeResponseBody>) -> Result<PlainStarted, String> {
    let request = layout::parse_run(&args)?;
    let generation = rust::run_generation();
    blocking(move || {
        if share_of(&root).is_some() {
            return Err("공유 폴더(네트워크)의 프로젝트는 실행하지 않습니다.".into());
        }
        let root = PathBuf::from(text_of(&rust::canonical_root(&root)?));
        let home = jdk.as_deref().map(str::trim).filter(|s| !s.is_empty()).ok_or("no-jdk: JDK를 찾지 못했습니다.")?;
        let java = jdk_env(home)?;
        let found = layout_with(&root, crate::java_tomcat::chosen_home(tomcat.as_deref()).as_deref());
        if !matches!(found.kind.as_str(), "plain" | "eclipse") {
            return Err("이 종류의 프로젝트는 JDK로 바로 실행하지 않습니다.".into());
        }
        // 시험 소스는 JUnit이 있을 때만 함께 컴파일한다(없으면 그 오류 때문에 main도 못 돌린다).
        let compiled = compile_plan(&root, &java, &found, request.encoding.as_deref(), !found.tests.is_empty() || !found.containers.is_empty())?;
        if compiled.argv.is_empty() {
            return Err("컴파일할 .java 파일이 없습니다.".into());
        }
        let runner = text_of(&java.bin.join("java.exe"));
        if !cmd_safe_path(&runner) {
            return Err(format!("경로에 명령 해석기가 다르게 읽는 글자가 있어 실행하지 않습니다: {runner}"));
        }
        let mut argv: Vec<String> = ["/d", "/c", "chcp", &format!("{}>nul", java.code_page), "&"].iter().map(|s| s.to_string()).collect();
        argv.extend(compiled.argv);
        let mut run = request.java.clone();
        let started = match request.what {
            RunWhat::Compile => false,
            RunWhat::Main(class, args) => {
                run.push(class);
                run.extend(args);
                true
            }
            RunWhat::Test(class, method) => {
                match found.tests.as_str() {
                    "junit5" => {
                        run.push("org.junit.platform.console.ConsoleLauncher".into());
                        let name = found.libraries.iter().filter_map(|l| l.path.rsplit('\\').next()).find(|n| n.to_lowercase().starts_with("junit-platform-console-standalone")).unwrap_or("");
                        if layout::console_execute(name) {
                            run.push("execute".into());
                        }
                        run.push("--disable-banner".into());
                        run.push(match method {
                            Some(method) => format!("--select-method={class}#{method}"),
                            None => format!("--select-class={class}"),
                        });
                    }
                    "junit4" => run.extend(["org.junit.runner.JUnitCore".into(), class]),
                    _ => return Err("JUnit을 찾지 못했습니다. lib 폴더에 junit 4와 hamcrest, 또는 junit-platform-console-standalone jar를 넣어 주세요.".into()),
                }
                true
            }
        };
        if started {
            argv.extend(["&&".into(), runner]);
            argv.extend(run);
        }
        // 클래스 → 소스 폴더(자원 파일) → 라이브러리. 경로의 글자가 명령줄에서 다르게 읽히지 않게 환경 변수로 준다.
        let classpath: Vec<String> = std::iter::once(text_of(&compiled.classes)).chain(found.sources.iter().map(|s| s.path.clone())).chain(found.libraries.iter().map(|lib| lib.path.clone())).collect();
        let mut vars = java.vars;
        vars.push(("CLASSPATH".into(), layout::classpath_text(&classpath)));
        let (id, pid) = rust::spawn_run(&app, cmd_options(argv, &root, vars, java.bin, cols, rows)?, generation, "Java", on_output)?;
        hold_work(compiled.work, id);
        Ok(PlainStarted { run: rust::RunStarted::new(id, pid, home.to_string(), text_of(&root)), copies: compiled.copies })
    })
    .await
}

/// 새 "순수 자바" 프로젝트(`src\Main.java`)를 만든다.
#[tauri::command]
pub async fn java_new_plain(parent: String, name: String, vcs: bool) -> Result<NewJavaProject, String> {
    blocking(move || {
        let name = name.trim().to_string();
        if let Some(problem) = core::artifact_problem(&name) {
            return Err(problem);
        }
        let target = new_target(&parent, &name)?;
        if let Err(e) = write_files(&target, layout::plain_template(&name)) {
            let _ = fs::remove_dir_all(&target);
            return Err(e);
        }
        let note = if vcs { crate::java_ide::git_init(&target) } else { None };
        Ok(NewJavaProject { path: text_of(&target), note })
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);
    impl Temp {
        fn new(name: &str) -> Temp {
            let dir = std::env::temp_dir().join(format!("cypher-java-plain-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Temp(dir)
        }
        fn put(&self, relative: &str, bytes: &[u8]) {
            let path = self.0.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn roots(found: &Layout) -> Vec<&str> {
        found.sources.iter().map(|s| s.relative.as_str()).collect()
    }

    #[test]
    fn 순수_자바의_구성() {
        let t = Temp::new("plain");
        t.put("src/com/a/Main.java", b"package com.a;\nclass Main {}");
        t.put("backup/src/com/a/Main.java", b"package com.a;\nclass Main {}");
        t.put("sub/pom.xml", b"<project/>");
        t.put("sub/src/X.java", b"class X {}");
        t.put("lib/a-1.jar", b"x");
        t.put("lib/src/a-1-sources.jar", b"x");
        t.put("WebContent/WEB-INF/lib/b.jar", b"x");
        let found = layout_of(&t.0);
        assert_eq!((found.kind.as_str(), found.web, found.needs_servlet), ("plain", true, true));
        assert_eq!(roots(&found), ["src"]);
        assert_eq!(found.libraries.len(), 2);
        assert!(found.libraries.iter().any(|l| l.path.ends_with("a-1.jar") && l.source.is_some()));
        assert_eq!(found.outputs, ["WebContent\\WEB-INF\\classes", "bin", "build", "dist", "out", "target"]);
    }

    #[test]
    fn package를_알_수_없는_파일이_소스_뿌리를_늘리지_않는다() {
        let t = Temp::new("odd");
        t.put("src/com/a/Main.java", b"package com.a;\nclass Main {}");
        t.put("src/com/b/Other.java", b"package com.b;\nclass Other {}");
        t.put("src/com/a/Old.java", b"// class Old {}\n");
        t.put("src/com/a/Long.java", format!("/*{}*/\npackage com.a;\nclass Long {{}}", "x".repeat(40 << 10)).as_bytes());
        t.put("src/com/a/Broken.java", b"class Broken {}");
        let utf16: Vec<u8> = "\u{feff}package com.a;\nclass Wide {}".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        t.put("src/com/a/Wide.java", &utf16);
        t.put("src/tools/Tool.java", b"class Tool {}");
        assert_eq!(roots(&layout_of(&t.0)), ["src", "src\\tools"]);
    }

    #[test]
    fn 뿌리가_소스_폴더일_때_안의_다른_프로젝트는_분석에서도_뺀다() {
        let t = Temp::new("inner");
        t.put("Hello.java", b"class Hello {}");
        t.put("sub/one/pom.xml", b"<project/>");
        t.put("sub/one/src/X.java", b"class X {}");
        let shadow = Temp::new("inner-shadow");
        write_shadow(&t.0, &shadow.0.join("project"), Some(17), None).unwrap();
        let text = fs::read_to_string(shadow.0.join("project/.classpath")).unwrap();
        assert!(text.contains("sub/one/"), "{text}");
    }

    #[test]
    fn 폴더에_파일만_있는_것과_없는_것() {
        let t = Temp::new("flat");
        t.put("sub/pom.xml", b"<project/>");
        t.put("sub/src/X.java", b"class X {}");
        assert_eq!(layout_of(&t.0).kind, "none");
        t.put("Hello.java", b"class Hello {}");
        t.put("bin/Old.java", b"class Old {}");
        let found = layout_of(&t.0);
        assert_eq!((found.kind.as_str(), roots(&found)), ("plain", vec![""]));
        assert_eq!(source_files(&found, true).0.iter().map(|f| f.relative.as_str()).collect::<Vec<_>>(), ["Hello.java"]);
        t.put("build.gradle", b"");
        assert_eq!(layout_of(&t.0).kind, "gradle");
    }

    #[test]
    fn 프로젝트가_적은_공유_폴더에_접속하지_않는다() {
        // 이 컴퓨터의 관리 공유로 정말 있는 폴더를 가리킨다: 걸러지지 않으면 찾아낸다(관리자가 아니면 못 찾지만 그때도 시험은 통과한다).
        let t = Temp::new("share");
        t.put("real/WEB-INF/lib/x.jar", b"x");
        t.put("real/src/A.java", b"class A {}");
        t.put("real/pom.xml", b"<project><packaging>war</packaging><properties><java.version>21</java.version></properties></project>");
        let real = text_of(&fs::canonicalize(t.0.join("real")).unwrap());
        let share = format!("//localhost/{}$/{}", &real[..1], real[3..].replace('\\', "/"));
        t.put("e/.project", format!("<projectDescription><name>e</name><linkedResources><link><name>k</name><type>2</type><location>{}</location></link></linkedResources></projectDescription>", real.replace('\\', "/")).as_bytes());
        t.put(
            "e/.classpath",
            format!(r#"<classpath><classpathentry kind="src" path="k/{share}/src"/><classpathentry kind="lib" path="k/{share}/WEB-INF/lib/x.jar"/><classpathentry kind="var" path="M2_REPO/{share}/WEB-INF/lib/x.jar"/><classpathentry kind="lib" path="k/WEB-INF/lib/x.jar"/></classpath>"#).as_bytes(),
        );
        t.put("e/.settings/org.eclipse.wst.common.component", format!(r#"<project-modules><wb-module><wb-resource deploy-path="/" source-path="{}"/></wb-module></project-modules>"#, share.replace('/', "\\")).as_bytes());
        let found = layout_of(&t.0.join("e"));
        assert_eq!((found.sources.len(), found.web_root.clone(), found.unresolved.len()), (0, None, 3), "{found:?}");
        assert_eq!(found.libraries.iter().map(|l| l.path.to_lowercase()).collect::<Vec<_>>(), [format!("{real}\\WEB-INF\\lib\\x.jar").to_lowercase()]);

        t.put("i/a/Main.java", b"package a; class Main {}");
        t.put("i/i.iml", format!(r#"<module><component><content><sourceFolder url="file://$MODULE_DIR$/{}" isTestSource="false"/></content></component></module>"#, share.replace('/', "\\")).as_bytes());
        assert_eq!(roots(&layout_of(&t.0.join("i"))), [""]);

        t.put("m/pom.xml", format!("<project><modules><module>{share}</module></modules></project>").as_bytes());
        let mut info = JavaProject::default();
        info.pom = true;
        info.modules = vec![share.clone(), share.replace('/', "\\")];
        describe(&t.0.join("m"), &mut info);
        assert!(!info.web && info.wars.is_empty());
    }

    #[test]
    fn 자원_파일을_베낀다() {
        let t = Temp::new("resources");
        t.put("src/com/a/Main.java", b"package com.a;\nclass Main {}");
        t.put("src/com/a/m.properties", b"a=1");
        t.put("src/log.xml", b"<x/>");
        t.put("lib/readme.txt", b"x");
        let out = t.0.join("out");
        copy_resources(&t.0, &layout_of(&t.0), &out).unwrap();
        assert!(out.join("com/a/m.properties").is_file() && out.join("log.xml").is_file());
        assert!(!out.join("com/a/Main.java").exists() && !out.join("readme.txt").exists());

        // 소스 폴더가 뿌리 자신이면 라이브러리·웹 폴더·빌드 폴더의 것은 베끼지 않는다.
        let t = Temp::new("resources-flat");
        for (path, text) in [("Hello.java", "class Hello {}"), ("hello.properties", "a=1"), ("lib/x.txt", "x"), ("web/WEB-INF/web.xml", "<web-app/>"), ("web/a.html", "x"), ("bin/old.txt", "x")] {
            t.put(path, text.as_bytes());
        }
        let out = Temp::new("resources-out");
        copy_resources(&t.0, &layout_of(&t.0), &out.0).unwrap();
        assert_eq!(fs::read_dir(&out.0).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect::<Vec<_>>(), ["hello.properties"]);
    }

    #[test]
    fn 같은_자원이_둘이면_앞_소스_폴더의_것을_쓴다() {
        let t = Temp::new("resources-twice");
        t.put(".project", b"<projectDescription><name>two</name></projectDescription>");
        t.put(".classpath", br#"<classpath><classpathentry kind="src" path="src"/><classpathentry kind="src" path="conf"/></classpath>"#);
        t.put("src/Main.java", b"class Main {}");
        t.put("src/db.properties", b"first");
        t.put("conf/db.properties", b"second");
        t.put("conf/only.properties", b"x");
        // 읽기 전용 속성까지 베껴지므로, 덮어쓰려 하면 실행이 실패하기도 한다.
        let first = t.0.join("src/db.properties");
        let mut mode = fs::metadata(&first).unwrap().permissions();
        mode.set_readonly(true);
        fs::set_permissions(&first, mode.clone()).unwrap();
        let out = t.0.join("out");
        copy_resources(&t.0, &layout_of(&t.0), &out).unwrap();
        assert_eq!(fs::read(out.join("db.properties")).unwrap(), b"first");
        assert!(out.join("only.properties").is_file());
        #[allow(clippy::permissions_set_readonly_false)]
        mode.set_readonly(false);
        for path in [first, out.join("db.properties")] {
            fs::set_permissions(path, mode.clone()).unwrap();
        }
    }

    #[test]
    fn 이클립스_웹의_구성과_인코딩() {
        let t = Temp::new("eclipse");
        t.put(".project", b"<projectDescription><name>shop</name><natures><nature>org.eclipse.wst.common.modulecore.ModuleCoreNature</nature></natures></projectDescription>");
        t.put(
            ".classpath",
            br#"<classpath><classpathentry kind="src" path="src"/><classpathentry kind="src" path="/common"/><classpathentry kind="lib" path="/shop/ext/x.jar"/><classpathentry kind="lib" path="ext/none.jar"/>
            <classpathentry kind="con" path="org.eclipse.jdt.launching.JRE_CONTAINER/x.StandardVMType/JavaSE-1.8"/><classpathentry kind="con" path="org.eclipse.jst.j2ee.internal.web.container"/>
            <classpathentry kind="con" path="org.eclipse.jdt.USER_LIBRARY/MyLib"/><classpathentry kind="output" path="build/classes"/></classpath>"#,
        );
        t.put(".settings/org.eclipse.core.resources.prefs", b"encoding/<project>=EUC-KR\n");
        t.put("ext/x.jar", b"x");
        t.put("WebContent/WEB-INF/lib/servlet-api.jar", b"x");
        t.put("src/a/A.java", b"package a; class A { String s = \"\xb0\xa1\"; }");
        t.put("src/a/B.java", b"package a; class B {}");
        let found = layout_of(&t.0);
        assert_eq!((found.kind.as_str(), found.web, found.needs_servlet, found.java_version), ("eclipse", true, false, Some(8)));
        assert_eq!(found.libraries.len(), 2);
        assert_eq!(found.unresolved, ["다른 프로젝트 common", "라이브러리 ext/none.jar", "사용자 라이브러리 MyLib"]);
        assert_eq!(found.outputs, ["build\\classes"]);
        let (files, _) = source_files(&found, true);
        assert_eq!(files.iter().map(|f| f.encoding.as_str()).collect::<Vec<_>>(), ["MS949", ""]);
        assert_eq!(base_encoding(&files, None), "MS949");

        // UTF-8 파일이 섞이면 기준은 UTF-8이고, MS949 파일만 따로 적는다. 사용자의 폴더는 그대로다.
        t.put("src/a/C.java", "package a; class C { String s = \"가\"; }".as_bytes());
        let before = fs::read(t.0.join(".project")).unwrap();
        let shadow = Temp::new("shadow");
        write_shadow(&t.0, &shadow.0.join("project"), Some(17), None).unwrap();
        let prefs = fs::read_to_string(shadow.0.join("project/.settings/org.eclipse.core.resources.prefs")).unwrap();
        assert!(prefs.contains("encoding/<project>=UTF-8") && prefs.contains("encoding//src0/a/A.java=MS949") && !prefs.contains("C.java"), "{prefs}");
        assert_eq!(fs::read(t.0.join(".project")).unwrap(), before);
    }
}
