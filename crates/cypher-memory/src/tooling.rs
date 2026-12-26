//! 저장소의 실제 도구 설정과 지시 파일을 맞대어 보는 점검.
//!
//! - 낡은 명령: `npm run X`, `make X`, `just X`, `deno task X`, `cargo run --bin/--example X`가 실제로 없음
//! - 도구 불일치: 지시는 pnpm·pip인데 저장소 잠금 파일은 npm·uv 등 ("33 checks"의 language pinning)
//! - 상충: 함께 로드되는 지시에 jest와 vitest처럼 서로 대체되는 도구가 함께 나옴 (ctxlint contradictions)
//! - 죽은 규칙: 포매터·린터 설정이 이미 강제하는 규칙 (instrlint dead rules)

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

use crate::audit::{Finding, Fix, Severity, finding};
use crate::fsutil;
use crate::markdown::{Doc, LineKind};

#[derive(Debug, Default, Clone)]
pub struct ProjectFacts {
    pub npm_scripts: Option<HashSet<String>>,
    /// package.json의 dependencies + devDependencies 이름
    pub npm_deps: HashSet<String>,
    pub make_targets: Option<HashSet<String>>,
    pub just_recipes: Option<HashSet<String>>,
    pub deno_tasks: Option<HashSet<String>>,
    /// `cargo run --bin/--example`에 쓸 수 있는 이름 (워크스페이스면 None)
    pub cargo_targets: Option<HashSet<String>>,
    /// 잠금 파일로 확인한 패키지 관리자 (`npm`, `pnpm`, `yarn`, `bun`, `uv`, `poetry`, `pipenv`)
    pub lock_managers: Vec<(&'static str, &'static str)>,
    /// 있는 포매터·린터 설정: (종류, 파일 이름)
    pub formatters: Vec<(Formatter, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Formatter {
    Prettier,
    Eslint,
    EditorConfig,
    Rustfmt,
    PyFormatter,
    Commitlint,
    TsStrict,
    Gofmt,
}

fn read(dir: &Path, name: &str) -> Option<String> {
    fsutil::read_text(&dir.join(name)).ok().map(|(t, _)| t)
}

fn exists_any(dir: &Path, names: &[&str]) -> Option<String> {
    names.iter().find(|n| dir.join(n).exists()).map(|n| n.to_string())
}

/// 이름이 `prefix`로 시작하는 파일 (예: `.prettierrc.json`).
fn exists_prefix(dir: &Path, prefixes: &[&str]) -> Option<String> {
    let rd = fs::read_dir(dir).ok()?;
    rd.flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .find(|n| prefixes.iter().any(|p| n.starts_with(p)))
}

impl ProjectFacts {
    /// 이 폴더에 확인할 도구 설정이 하나도 없는가.
    pub fn is_empty(&self) -> bool {
        self.npm_scripts.is_none()
            && self.make_targets.is_none()
            && self.just_recipes.is_none()
            && self.deno_tasks.is_none()
            && self.cargo_targets.is_none()
            && self.lock_managers.is_empty()
            && self.formatters.is_empty()
    }

    /// 모노레포의 하위 폴더 지시: `dir`에서 `root`까지 올라가며 도구 설정이 처음 나오는 폴더의 것.
    pub fn load_nearest(dir: &Path, root: &Path) -> ProjectFacts {
        for d in dir.ancestors() {
            let f = ProjectFacts::load(d);
            if !f.is_empty() || d == root || !d.starts_with(root) {
                return f;
            }
        }
        ProjectFacts::default()
    }

    pub fn load(dir: &Path) -> ProjectFacts {
        let mut f = ProjectFacts::default();

        if let Some(t) = read(dir, "package.json")
            && let Ok(v) = serde_json::from_str::<serde_json::Value>(&t)
        {
            f.npm_scripts = Some(v["scripts"].as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default());
            for k in ["dependencies", "devDependencies"] {
                if let Some(o) = v[k].as_object() {
                    f.npm_deps.extend(o.keys().cloned());
                }
            }
            if v.get("prettier").is_some() {
                f.formatters.push((Formatter::Prettier, "package.json (prettier)".into()));
            }
        }

        f.make_targets = ["GNUmakefile", "makefile", "Makefile"].iter().find_map(|n| read(dir, n)).map(|t| {
            static TARGET: LazyLock<Regex> =
                LazyLock::new(|| Regex::new(r"^([A-Za-z0-9_][A-Za-z0-9_.\-/]*(?:\s+[A-Za-z0-9_][A-Za-z0-9_.\-/]*)*)\s*::?(?:[^=]|$)").unwrap());
            t.lines()
                .filter_map(|l| TARGET.captures(l))
                .flat_map(|c| c[1].split_whitespace().map(str::to_string).collect::<Vec<_>>())
                .collect()
        });

        f.just_recipes = ["justfile", "Justfile", ".justfile"].iter().find_map(|n| read(dir, n)).map(|t| {
            static RECIPE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^@?([A-Za-z0-9_\-]+)(?:\s+[^:]*)?:(?:[^=]|$)").unwrap());
            static ALIAS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^alias\s+([A-Za-z0-9_\-]+)\s*:=").unwrap());
            t.lines()
                .filter_map(|l| RECIPE.captures(l).or_else(|| ALIAS.captures(l)))
                .map(|c| c[1].to_string())
                .collect()
        });

        f.deno_tasks = ["deno.json", "deno.jsonc"].iter().find_map(|n| read(dir, n)).and_then(|t| {
            let no_comments: String = t.lines().filter(|l| !l.trim_start().starts_with("//")).collect::<Vec<_>>().join("\n");
            let v: serde_json::Value = serde_json::from_str(&no_comments).ok()?;
            Some(v["tasks"].as_object().map(|o| o.keys().cloned().collect()).unwrap_or_default())
        });

        if let Some(toml) = read(dir, "Cargo.toml")
            && !toml.lines().any(|l| l.trim() == "[workspace]")
        {
            f.cargo_targets = Some(cargo_targets(dir, &toml));
        }

        for (file, mgr, eco) in [
            ("package-lock.json", "npm", "js"),
            ("npm-shrinkwrap.json", "npm", "js"),
            ("pnpm-lock.yaml", "pnpm", "js"),
            ("yarn.lock", "yarn", "js"),
            ("bun.lockb", "bun", "js"),
            ("bun.lock", "bun", "js"),
            ("uv.lock", "uv", "py"),
            ("poetry.lock", "poetry", "py"),
            ("Pipfile.lock", "pipenv", "py"),
        ] {
            if dir.join(file).is_file() && !f.lock_managers.iter().any(|(m, _)| *m == mgr) {
                f.lock_managers.push((mgr, eco));
            }
        }

        let mut add = |k: Formatter, name: Option<String>| {
            if let Some(n) = name {
                f.formatters.push((k, n));
            }
        };
        add(Formatter::Prettier, exists_prefix(dir, &[".prettierrc", "prettier.config."]));
        add(Formatter::Eslint, exists_prefix(dir, &[".eslintrc", "eslint.config."]));
        add(Formatter::EditorConfig, exists_any(dir, &[".editorconfig"]));
        add(Formatter::Rustfmt, exists_any(dir, &["rustfmt.toml", ".rustfmt.toml"]));
        add(Formatter::Commitlint, exists_prefix(dir, &["commitlint.config.", ".commitlintrc"]));
        add(Formatter::Gofmt, exists_any(dir, &["go.mod"]));
        let py = exists_any(dir, &["ruff.toml", ".ruff.toml"]).or_else(|| {
            read(dir, "pyproject.toml")
                .filter(|t| t.contains("[tool.ruff") || t.contains("[tool.black"))
                .map(|_| "pyproject.toml".to_string())
        });
        add(Formatter::PyFormatter, py);
        let ts = read(dir, "tsconfig.json").filter(|t| {
            static STRICT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""strict"\s*:\s*true"#).unwrap());
            STRICT.is_match(t)
        });
        add(Formatter::TsStrict, ts.map(|_| "tsconfig.json".to_string()));
        f
    }
}

fn cargo_targets(dir: &Path, toml: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    // [package] name → 기본 bin, [[bin]]/[[example]] name
    let mut section = String::new();
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^\s*name\s*=\s*"([^"]+)""#).unwrap());
    for l in toml.lines() {
        let t = l.trim();
        if t.starts_with('[') {
            section = t.to_string();
            continue;
        }
        if matches!(section.as_str(), "[package]" | "[[bin]]" | "[[example]]")
            && let Some(c) = NAME.captures(l)
        {
            out.insert(c[1].to_string());
        }
    }
    for sub in ["src/bin", "examples"] {
        if let Ok(rd) = fs::read_dir(dir.join(sub)) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().is_some_and(|x| x == "rs") {
                    if let Some(s) = p.file_stem() {
                        out.insert(s.to_string_lossy().into_owned());
                    }
                } else if p.join("main.rs").is_file()
                    && let Some(s) = p.file_name()
                {
                    out.insert(s.to_string_lossy().into_owned());
                }
            }
        }
    }
    out
}

// ───────────────────────── 낡은 명령 ─────────────────────────

/// `run` 뒤의 옵션(`-s`, `--silent`, `--workspace=x`)은 건너뛰고 스크립트 이름을 잡는다.
static NPM_RUN: LazyLock<Regex> =
    // 값을 따로 받는 옵션(`--filter web`, `-C dir`)은 값까지 건너뛴다
    LazyLock::new(|| {
        Regex::new(r"\b(npm|pnpm|yarn|bun)\s+run\s+(?:(?:(?:--filter|--prefix|--dir|--workspace|--cwd|-[FC])\s+[^\s`-]\S*|--?[A-Za-z][\w-]*(?:=\S+)?)\s+)*([A-Za-z0-9:_@][A-Za-z0-9:_\-./@]*)").unwrap()
    });

/// `bun run scripts/seed.ts`처럼 스크립트가 아니라 파일을 실행하는 경우.
fn is_file_arg(name: &str) -> bool {
    name.contains('/') || [".js", ".mjs", ".cjs", ".ts", ".mts", ".cts", ".tsx", ".jsx"].iter().any(|x| name.ends_with(x))
}
// `make -j4 DEBUG=1 build`: 옵션과 변수 대입은 건너뛰고 타깃만
static MAKE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[\s`(])make\s+(?:(?:-\S+|[A-Za-z_][A-Za-z0-9_]*=\S*)\s+)*([A-Za-z0-9_][A-Za-z0-9_.\-/]*)").unwrap());
static JUST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:^|[\s`(])just\s+([A-Za-z0-9_][A-Za-z0-9_\-]*)").unwrap());
static DENO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bdeno\s+task\s+([A-Za-z0-9:_\-.]+)").unwrap());
static CARGO: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bcargo\s+(?:run|build)\b[^`\n]*?--(bin|example)[\s=]+([A-Za-z0-9_\-]+)").unwrap());

fn clean_name(s: &str) -> &str {
    s.trim_end_matches(['.', ',', ':', ')'])
}

/// 작업 폴더에 해당 설정 파일이 있을 때만, 거기 없는 스크립트·타깃을 부르는 명령을 찾는다.
pub fn check_stale_commands(path: &Path, text: &str, facts: &ProjectFacts, out: &mut Vec<Finding>) {
    let doc = Doc::new(text);
    for l in doc.prose_and_code() {
        // `make`·`just`는 영어 낱말("make sure", "just run")이기도 하므로 코드 안에서만 명령으로 본다.
        // 인라인 코드는 조각마다 따로 본다: 이어 붙이면 "`make`로, 설정은 `config/app.toml`"이 `make config/app.toml`이 된다
        let codes: Vec<&str> =
            if l.kind == LineKind::Code || l.text.trim_start().starts_with("$ ") { vec![l.text] } else { l.code_spans().iter().map(|s| s.code).collect() };
        let mut push = |msg: String| out.push(finding(Severity::Warn, "stale-command", path, Some(l.no), msg));
        if let Some(scripts) = &facts.npm_scripts {
            for c in NPM_RUN.captures_iter(l.text) {
                let name = clean_name(&c[2]);
                if !is_file_arg(name) && !scripts.contains(name) {
                    push(format!("`{} run {name}` — package.json에 `{name}` 스크립트가 없습니다", &c[1]));
                }
            }
        }
        if let Some(targets) = &facts.make_targets
            && !l.text.contains(" -C ")
            && !l.text.contains(" -f ")
        {
            for code in &codes {
                for c in MAKE.captures_iter(code) {
                    let name = clean_name(&c[1]);
                    // `make DEBUG=1`처럼 변수 대입만 있으면 타깃이 아니다
                    let assigns = code[c.get(1).unwrap().end()..].starts_with('=');
                    if !assigns && !targets.contains(name) {
                        push(format!("`make {name}` — Makefile에 `{name}` 타깃이 없습니다"));
                    }
                }
            }
        }
        if let Some(recipes) = &facts.just_recipes {
            for code in &codes {
                for c in JUST.captures_iter(code) {
                    let name = clean_name(&c[1]);
                    if !recipes.contains(name) {
                        push(format!("`just {name}` — justfile에 `{name}` 레시피가 없습니다"));
                    }
                }
            }
        }
        if let Some(tasks) = &facts.deno_tasks {
            for c in DENO.captures_iter(l.text) {
                let name = clean_name(&c[1]);
                if !tasks.contains(name) {
                    push(format!("`deno task {name}` — deno.json에 `{name}` 작업이 없습니다"));
                }
            }
        }
        if let Some(targets) = &facts.cargo_targets {
            for c in CARGO.captures_iter(l.text) {
                let name = clean_name(&c[2]);
                if !targets.contains(name) {
                    push(format!("`--{} {name}` — 이 크레이트에 `{name}` {}가 없습니다", &c[1], if &c[1] == "bin" { "바이너리" } else { "예제" }));
                }
            }
        }
    }
}

// ───────────────────────── 도구 불일치 ─────────────────────────

static PM_CMD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(npm|pnpm|yarn|bun|pip3?|uv|poetry|pipenv)\s+(install|i|add|ci|run|test|exec|sync|remove)\b").unwrap());

fn ecosystem(mgr: &str) -> &'static str {
    match mgr {
        "npm" | "pnpm" | "yarn" | "bun" => "js",
        _ => "py",
    }
}

fn lock_file_of(mgr: &str) -> &'static str {
    match mgr {
        "npm" => "package-lock.json",
        "pnpm" => "pnpm-lock.yaml",
        "yarn" => "yarn.lock",
        "bun" => "bun.lock",
        "uv" => "uv.lock",
        "poetry" => "poetry.lock",
        "pipenv" => "Pipfile.lock",
        _ => "",
    }
}

/// 지시가 말하는 패키지 관리자와 저장소 잠금 파일이 다른지.
/// 산문 줄과 코드 블록 안 줄을 본다 (frontmatter·블록 주석 제외). 줄 번호는 파일 기준이다.
pub fn check_tool_mismatch(path: &Path, text: &str, facts: &ProjectFacts, out: &mut Vec<Finding>) {
    if facts.lock_managers.is_empty() {
        return;
    }
    for l in Doc::new(text).prose_and_code() {
        if l.text.contains(" -g ") || l.text.contains("--global") || is_migration_line(l.text) {
            continue;
        }
        for c in PM_CMD.captures_iter(l.text) {
            let m = c.get(1).unwrap();
            let mut mgr = m.as_str();
            if mgr.starts_with("pip") {
                // `uv pip install`은 uv
                if l.text[..m.start()].trim_end().ends_with("uv") {
                    continue;
                }
                mgr = "pip";
            }
            let eco = ecosystem(mgr);
            let locks: Vec<&str> = facts.lock_managers.iter().filter(|(_, e)| *e == eco).map(|(m, _)| *m).collect();
            if locks.is_empty() || locks.contains(&mgr) {
                continue;
            }
            let files: Vec<String> = locks.iter().map(|m| format!("{} ({m})", lock_file_of(m))).collect();
            out.push(finding(
                Severity::Warn,
                "tool-mismatch",
                path,
                Some(l.no),
                format!("`{mgr}` 명령을 쓰라고 하지만 저장소 잠금 파일은 {}입니다 — Claude가 잘못된 도구로 설치할 수 있습니다", files.join(", ")),
            ));
            break;
        }
    }
}

fn is_migration_line(l: &str) -> bool {
    let l = l.to_lowercase();
    ["instead", "migrat", "from ", "대신", "말고", "옮기", "전환", "→", "->", "not "].iter().any(|k| l.contains(k))
}

// ───────────────────────── 상충 ─────────────────────────

const RIVALS: &[&[&str]] = &[&["jest", "vitest", "mocha", "jasmine"], &["pytest", "unittest", "nose2"], &["webpack", "vite", "parcel", "rollup"]];

/// 함께 로드되는 지시 파일들에 서로 대체되는 도구가 함께 나오는지, 또는 package.json과 다른 도구를 말하는지.
/// 산문 줄과 코드 블록 안 줄을 본다 (frontmatter·블록 주석 제외).
pub fn check_contradictions(files: &[(PathBuf, &str)], facts: &ProjectFacts, out: &mut Vec<Finding>) {
    let docs: Vec<(&PathBuf, Doc)> = files.iter().map(|(p, t)| (p, Doc::new(t))).collect();
    for group in RIVALS {
        // 도구 → (파일, 줄) 첫 언급. `files`는 로드 순서이므로 그 순번도 함께 둔다.
        let mut first: HashMap<&str, (PathBuf, usize)> = HashMap::new();
        let order = |p: &PathBuf| files.iter().position(|(f, _)| f == p).unwrap_or(usize::MAX);
        for (path, doc) in &docs {
            for l in doc.prose_and_code() {
                if is_migration_line(l.text) {
                    continue;
                }
                let lower = l.text.to_lowercase();
                for tool in *group {
                    if contains_word(&lower, tool) && !first.contains_key(tool) {
                        first.insert(tool, ((*path).clone(), l.no));
                    }
                }
            }
        }
        if first.len() >= 2 {
            let mut v: Vec<_> = first.iter().collect();
            // 나중에 읽히는 언급(로드 순서, 같은 파일이면 줄 번호)에 붙인다
            // 같은 줄이면 도구 이름순 (HashMap 순서에 따라 메시지가 바뀌면 무시 목록이 못 알아본다)
            v.sort_by_key(|(t, (p, l))| (order(p), *l, **t));
            let (_, (p, l)) = v[v.len() - 1];
            let names: Vec<String> = v.iter().map(|(t, (p, l))| format!("`{t}`({}:{l})", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())).collect();
            out.push(finding(
                Severity::Warn,
                "contradiction",
                p,
                Some(*l),
                format!("서로 대체되는 도구가 함께 나옵니다: {} — 함께 읽히므로 Claude가 어느 쪽을 쓸지 헷갈릴 수 있습니다", names.join(", ")),
            ));
        }
        // package.json과 비교 (JS 도구만)
        if !facts.npm_deps.is_empty() {
            let in_deps: Vec<&str> = group.iter().copied().filter(|t| facts.npm_deps.contains(*t)).collect();
            if !in_deps.is_empty() {
                for (tool, (p, l)) in &first {
                    if !in_deps.contains(tool) && group.iter().any(|t| facts.npm_deps.contains(*t)) && is_js_tool(tool) {
                        out.push(finding(
                            Severity::Warn,
                            "tool-mismatch",
                            p,
                            Some(*l),
                            format!("지시에는 `{tool}`이(가) 나오지만 package.json에는 {}만 있습니다", in_deps.iter().map(|t| format!("`{t}`")).collect::<Vec<_>>().join(", ")),
                        ));
                    }
                }
            }
        }
    }
}

fn is_js_tool(t: &str) -> bool {
    !matches!(t, "pytest" | "unittest" | "nose2")
}

fn contains_word(hay: &str, word: &str) -> bool {
    let mut start = 0;
    while let Some(pos) = hay[start..].find(word) {
        let s = start + pos;
        let e = s + word.len();
        let before = hay[..s].chars().next_back();
        let after = hay[e..].chars().next();
        let ok = |c: Option<char>| c.is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_' && c != '-');
        if ok(before) && ok(after) {
            return true;
        }
        start = e;
    }
    false
}

// ───────────────────────── 죽은 규칙 ─────────────────────────

struct DeadRule {
    what: &'static str,
    re: Regex,
    covered_by: &'static [Formatter],
    /// 이 말이 있으면 포매터 규칙이 아니다 (예: "커밋 제목은 50자 이내"는 줄 길이 설정이 아님)
    unless: Option<Regex>,
}

static DEAD_RULES: LazyLock<Vec<DeadRule>> = LazyLock::new(|| {
    use Formatter::*;
    let r = |p: &str| Regex::new(&format!("(?i){p}")).unwrap();
    // 코드 모양이 아니라 다른 대상(커밋·PR·문서·UI)을 말하는 줄
    let not_code = || Some(r(r"커밋|commit|제목|title|subject|메시지|message|\bPR\b|풀\s*리퀘|문서|docs?\b|README|주석|comment|로그|log|UI|화면|버튼|탭\s*(?:을|를|에서|으로\s*이동)|browser|브라우저"));
    vec![
        DeadRule {
            what: "들여쓰기",
            re: r(r"\bindent(?:ation|ing)?\b|들여쓰기|\b\d\s*spaces?\b|공백\s*\d\s*칸|\btabs?\s+(?:for|instead|over|not|width)\b|\buse\s+tabs\b|탭으로\s*들여|탭\s*대신\s*공백|공백\s*대신\s*탭"),
            covered_by: &[EditorConfig, Prettier, Rustfmt, PyFormatter, Gofmt],
            unless: not_code(),
        },
        DeadRule { what: "세미콜론", re: r(r"semicolons?|세미콜론"), covered_by: &[Prettier, Eslint], unless: None },
        DeadRule { what: "따옴표", re: r(r"(?:single|double)[ -]quotes?|작은따옴표|큰따옴표|홑따옴표|쌍따옴표"), covered_by: &[Prettier, Eslint, PyFormatter], unless: not_code() },
        DeadRule {
            what: "줄 길이",
            // "50자"만으로는 부족하다: 줄·행·line·column과 함께 나와야 코드 줄 길이 규칙으로 본다
            re: r(r"line[ -]length|max(?:imum)?[ -]line|줄\s*길이|(?:한\s*)?(?:줄|행|라인|lines?)[^.\n]{0,12}?\b\d{2,3}\s*(?:chars?|characters|columns|cols|자)|\b\d{2,3}\s*(?:columns|cols)\b"),
            covered_by: &[Prettier, Rustfmt, PyFormatter, EditorConfig],
            unless: not_code(),
        },
        DeadRule { what: "끝 쉼표", re: r(r"trailing[ -]commas?|후행\s*쉼표|끝\s*쉼표"), covered_by: &[Prettier, Eslint], unless: None },
        DeadRule { what: "import 정렬", re: r(r"(?:sort|order)(?:ed)?\s+imports?|imports?\s+(?:order|sort)|import\s*정렬|임포트\s*정렬"), covered_by: &[Eslint, PyFormatter], unless: None },
        DeadRule { what: "끝 공백·마지막 줄 바꿈", re: r(r"trailing[ -]whitespace|final[ -]newline|끝\s*공백|마지막\s*줄\s*바꿈"), covered_by: &[EditorConfig, Prettier], unless: None },
        DeadRule { what: "커밋 메시지 형식", re: r(r"conventional[ -]commits?|커밋\s*메시지\s*(?:형식|규칙)"), covered_by: &[Commitlint], unless: None },
        DeadRule { what: "엄격 모드", re: r(r"strict[ -]?mode|strict\s*모드|strict\s*:\s*true"), covered_by: &[TsStrict], unless: None },
    ]
});

/// 포매터·린터 설정이 이미 강제하는 규칙을 지시로도 쓰고 있으면 매 세션 토큰만 쓴다.
pub fn check_dead_rules(path: &Path, text: &str, facts: &ProjectFacts, out: &mut Vec<Finding>) {
    if facts.formatters.is_empty() {
        return;
    }
    let doc = Doc::new(text);
    for l in doc.prose() {
        let t = l.text.trim_start();
        // 규칙 모양의 줄(목록 항목)만
        let is_item = t.starts_with("- ") || t.starts_with("* ") || t.chars().next().is_some_and(|c| c.is_ascii_digit()) && t.contains(". ");
        if !is_item {
            continue;
        }
        for rule in DEAD_RULES.iter() {
            if !rule.re.is_match(l.text) || rule.unless.as_ref().is_some_and(|u| u.is_match(l.text)) {
                continue;
            }
            // 규칙별로 가장 직접적인 설정을 먼저 (covered_by 순서)
            let hit = rule.covered_by.iter().find_map(|k| facts.formatters.iter().find(|(f, _)| f == k));
            if let Some((_, file)) = hit {
                out.push(
                    finding(
                        Severity::Info,
                        "dead-rule",
                        path,
                        Some(l.no),
                        format!("{} 규칙 — `{file}`이(가) 이미 강제할 수 있습니다. 설정이 같다면 지시에서 제거해 매 세션 토큰을 절약하세요", rule.what),
                    )
                    .with_fix(Fix::DeleteLine { path: path.to_path_buf(), line: l.no, expect: l.text.to_string() }),
                );
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let t = std::env::temp_dir().join(format!("lorellin-tool-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&t);
        fs::create_dir_all(&t).unwrap();
        t
    }

    #[test]
    fn npm_flags_and_file_args() {
        let d = tmp("npmflags");
        fs::write(d.join("package.json"), r#"{"scripts":{"build":"x"}}"#).unwrap();
        let facts = ProjectFacts::load(&d);
        let text = "- `npm run -s build`, `npm run --workspace=web build`, `pnpm run --filter web build`, `pnpm run -C apps/web build`\n- `bun run scripts/seed.ts`, `bun run gen.ts`\n- `npm run --silent nope`\n";
        let mut out = Vec::new();
        check_stale_commands(Path::new("CLAUDE.md"), text, &facts, &mut out);
        let msgs: Vec<_> = out.iter().map(|f| f.message.as_str()).collect();
        assert_eq!(msgs.len(), 1, "{msgs:?}");
        assert!(msgs[0].contains("`nope`"));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn commands_inside_block_comments_are_not_checked() {
        let d = tmp("comment");
        fs::write(d.join("package.json"), r#"{"scripts":{"build":"x"}}"#).unwrap();
        let facts = ProjectFacts::load(&d);
        let text = "<!--\n- `npm run missing`\n-->\n<!-- `npm run oneline` -->\n- `npm run missing`\n";
        let mut out = Vec::new();
        check_stale_commands(Path::new("CLAUDE.md"), text, &facts, &mut out);
        let got: Vec<_> = out.iter().map(|f| (f.line.unwrap(), f.message.as_str())).collect();
        assert_eq!(got.len(), 1, "주석 밖 줄만: {got:?}");
        assert_eq!(got[0].0, 5, "{got:?}");
        assert!(got[0].1.contains("`missing`"), "{got:?}");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn separate_code_spans_are_not_joined() {
        let d = tmp("spans");
        fs::write(d.join("Makefile"), "build:\n\techo\n").unwrap();
        fs::write(d.join("justfile"), "test:\n    echo\n").unwrap();
        let facts = ProjectFacts::load(&d);
        let text = "- 빌드는 `make`로, 설정은 `config/app.toml`\n- run `just` then `format`\n";
        let mut out = Vec::new();
        check_stale_commands(Path::new("CLAUDE.md"), text, &facts, &mut out);
        assert!(out.is_empty(), "{:?}", out.iter().map(|f| &f.message).collect::<Vec<_>>());

        // 이중 백틱 인라인 코드도 한 조각이다. 조각끼리는 여전히 이어 붙이지 않는다
        let text = "- 배포는 ``make nope`` 로\n- 빌드는 ``make``로, 설정은 ``config/app.toml``\n- ``just `x` `` 와 `just gone`\n";
        let mut out = Vec::new();
        check_stale_commands(Path::new("CLAUDE.md"), text, &facts, &mut out);
        let got: Vec<_> = out.iter().map(|f| (f.line.unwrap(), f.message.as_str())).collect();
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(got[0].0 == 1 && got[0].1.contains("`make nope`"), "{got:?}");
        assert!(got[1].0 == 3 && got[1].1.contains("`just gone`"), "{got:?}");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn make_variables_and_flags_are_not_targets() {
        let d = tmp("makevars");
        fs::write(d.join("Makefile"), "build:\n\techo\n").unwrap();
        let facts = ProjectFacts::load(&d);
        let text = "- `make DEBUG=1 build`, `make -j4 build`, `make V=1`\n- `make nope`\n";
        let mut out = Vec::new();
        check_stale_commands(Path::new("CLAUDE.md"), text, &facts, &mut out);
        let msgs: Vec<_> = out.iter().map(|f| f.message.as_str()).collect();
        assert_eq!(msgs.len(), 1, "{msgs:?}");
        assert!(msgs[0].contains("`nope`"));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn nearest_facts_for_subfolders() {
        let d = tmp("mono");
        fs::create_dir_all(d.join("packages/web/src")).unwrap();
        fs::write(d.join("package.json"), r#"{"scripts":{"lint":"x"}}"#).unwrap();
        fs::write(d.join("packages/web/package.json"), r#"{"scripts":{"dev":"x"}}"#).unwrap();
        let web = ProjectFacts::load_nearest(&d.join("packages/web/src"), &d);
        assert!(web.npm_scripts.as_ref().unwrap().contains("dev"));
        let other = ProjectFacts::load_nearest(&d.join("packages"), &d);
        assert!(other.npm_scripts.as_ref().unwrap().contains("lint"));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn make_and_just_only_in_code() {
        let d = tmp("prose");
        fs::write(d.join("Makefile"), "build:\n\tcargo build\n").unwrap();
        fs::write(d.join("justfile"), "build:\n  cargo build\n").unwrap();
        let facts = ProjectFacts::load(&d);
        let text = "- always make sure tests pass\n- just run the linter\n- `make deploy`\n```sh\njust ship\n```\n$ make lint\n";
        let mut out = Vec::new();
        check_stale_commands(Path::new("CLAUDE.md"), text, &facts, &mut out);
        let msgs: Vec<_> = out.iter().map(|f| f.message.as_str()).collect();
        assert_eq!(msgs.len(), 3, "{msgs:?}");
        assert!(msgs.iter().all(|m| !m.contains("sure") && !m.contains("`just run`")));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn stale_commands_across_ecosystems() {
        let d = tmp("cmd");
        fs::write(d.join("justfile"), "build:\n  cargo build\n@test filter='':\n  cargo test\nalias b := build\nX := '1'\n").unwrap();
        fs::write(d.join("deno.jsonc"), "{\n  // tasks\n  \"tasks\": {\"dev\": \"deno run main.ts\"}\n}").unwrap();
        fs::write(d.join("Cargo.toml"), "[package]\nname = \"app\"\n\n[[bin]]\nname = \"tool\"\npath = \"x.rs\"\n").unwrap();
        fs::create_dir_all(d.join("src/bin/gen")).unwrap();
        fs::write(d.join("src/bin/gen/main.rs"), "").unwrap();
        fs::create_dir_all(d.join("examples")).unwrap();
        fs::write(d.join("examples/demo.rs"), "").unwrap();
        let facts = ProjectFacts::load(&d);
        let text = "- `just build`, `just test`, `just b`, `just deploy`\n- `deno task dev`, `deno task lint`\n- `cargo run --bin app`, `cargo run --bin tool`, `cargo run --bin gen`, `cargo run --example demo`\n- `cargo run --release --bin old`, `cargo run --example=gone`\n";
        let mut out = Vec::new();
        check_stale_commands(Path::new("C.md"), text, &facts, &mut out);
        let msgs: Vec<_> = out.iter().map(|f| f.message.clone()).collect();
        assert_eq!(msgs.len(), 4, "{msgs:?}");
        for needle in ["`just deploy`", "`deno task lint`", "`--bin old`", "`--example gone`"] {
            assert!(msgs.iter().any(|m| m.contains(needle)), "{needle} in {msgs:?}");
        }
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn workspace_skips_cargo_check() {
        let d = tmp("ws");
        fs::write(d.join("Cargo.toml"), "[workspace]\nmembers = [\"a\"]\n").unwrap();
        assert!(ProjectFacts::load(&d).cargo_targets.is_none());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn package_manager_and_python_mismatch() {
        let d = tmp("pm");
        fs::write(d.join("package-lock.json"), "{}").unwrap();
        fs::write(d.join("uv.lock"), "").unwrap();
        let facts = ProjectFacts::load(&d);
        let text = "- 설치: `pnpm install`\n- `npm install -g pnpm`\n- `npm ci`\n- `pip install -r req.txt`\n- `uv pip install x`\n- yarn 대신 npm을 쓴다: `yarn add x`\n";
        let mut out = Vec::new();
        check_tool_mismatch(Path::new("C.md"), text, &facts, &mut out);
        let lines: Vec<_> = out.iter().map(|f| f.line.unwrap()).collect();
        assert_eq!(lines, vec![1, 4], "{:?}", out.iter().map(|f| &f.message).collect::<Vec<_>>());
        assert!(out[0].message.contains("package-lock.json (npm)"));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn rival_tools_and_package_json() {
        let d = tmp("rival");
        fs::write(d.join("package.json"), r#"{"devDependencies":{"vitest":"1"}}"#).unwrap();
        let facts = ProjectFacts::load(&d);
        let a = (PathBuf::from("/u/CLAUDE.md"), "- 테스트는 Jest로 작성한다\n");
        let b = (PathBuf::from("/p/CLAUDE.md"), "- 테스트: `vitest run`\n- jest-dom 매처 사용\n- jest에서 vitest로 옮기는 중\n");
        let mut out = Vec::new();
        check_contradictions(&[a, b], &facts, &mut out);
        let c: Vec<_> = out.iter().filter(|f| f.code == "contradiction").collect();
        assert_eq!(c.len(), 1);
        assert!(c[0].message.contains("`jest`") && c[0].message.contains("`vitest`"));
        // 경로 이름순(/p < /u)이 아니라 나중에 읽히는 파일(/p)에 붙는다
        assert_eq!(c[0].path, Path::new("/p/CLAUDE.md"));

        // 한 줄에 둘 다 나와도 메시지가 늘 같다
        let one = (PathBuf::from("/p/CLAUDE.md"), "- 테스트: vitest, jest 둘 다 가능\n");
        let msgs: Vec<String> = (0..8)
            .map(|_| {
                let mut o = Vec::new();
                check_contradictions(std::slice::from_ref(&one), &ProjectFacts::default(), &mut o);
                o.iter().find(|f| f.code == "contradiction").unwrap().message.clone()
            })
            .collect();
        assert!(msgs.iter().all(|m| m == &msgs[0]) && msgs[0].find("`jest`") < msgs[0].find("`vitest`"));
        let m: Vec<_> = out.iter().filter(|f| f.code == "tool-mismatch").collect();
        assert_eq!(m.len(), 1);
        assert!(m[0].message.contains("`jest`") && m[0].path == Path::new("/u/CLAUDE.md"));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn dead_rules_only_with_config_and_only_list_items() {
        let d = tmp("dead");
        let text = "- 들여쓰기는 공백 2칸\n- 세미콜론은 항상 붙인다\n- 커밋 메시지는 Conventional Commits\n들여쓰기 설명 문단은 무시\n```\n- indent 4 spaces\n```\n- 함수는 50줄 이내\n";
        let mut out = Vec::new();
        check_dead_rules(Path::new("C.md"), text, &ProjectFacts::load(&d), &mut out);
        assert!(out.is_empty(), "no configs → nothing");

        fs::write(d.join(".editorconfig"), "root = true").unwrap();
        fs::write(d.join(".prettierrc.json"), "{}").unwrap();
        check_dead_rules(Path::new("C.md"), text, &ProjectFacts::load(&d), &mut out);
        let lines: Vec<_> = out.iter().map(|f| f.line.unwrap()).collect();
        assert_eq!(lines, vec![1, 2], "commitlint absent, prose & fenced lines skipped");
        assert!(out[0].message.contains(".editorconfig") && out[0].fix.is_some());

        // 포매터 규칙처럼 보이지만 다른 것을 말하는 줄
        let other = "- 커밋 제목은 50자 이내\n- PR 설명은 80자 요약으로 시작\n- 브라우저 탭을 새로 열지 않는다\n- indentation of YAML in docs follows README\n- 한 줄은 100자 이내\n- use tabs for indentation\n";
        let mut out = Vec::new();
        check_dead_rules(Path::new("C.md"), other, &ProjectFacts::load(&d), &mut out);
        let lines: Vec<_> = out.iter().map(|f| f.line.unwrap()).collect();
        assert_eq!(lines, vec![5, 6], "{:?}", out.iter().map(|f| &f.message).collect::<Vec<_>>());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn dead_rules_inside_block_comments_get_no_note_or_fix() {
        let d = tmp("deadcomment");
        fs::write(d.join(".editorconfig"), "root = true").unwrap();
        let text = "<!--\n- 들여쓰기는 공백 2칸\n-->\n<!-- - 들여쓰기는 공백 4칸 -->\n- 들여쓰기는 공백 2칸\n";
        let mut out = Vec::new();
        check_dead_rules(Path::new("C.md"), text, &ProjectFacts::load(&d), &mut out);
        let lines: Vec<_> = out.iter().map(|f| f.line.unwrap()).collect();
        assert_eq!(lines, vec![5], "주석 밖 목록 항목만: {:?}", out.iter().map(|f| &f.message).collect::<Vec<_>>());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn word_boundaries() {
        assert!(contains_word("use jest.", "jest"));
        assert!(!contains_word("jest-dom", "jest"));
        assert!(!contains_word("majestic", "jest"));
    }
}
