//! CLAUDE.md 안의 `@경로` 가져오기(import)를 찾고 재귀적으로 해석한다.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::locations::Locations;
use crate::markdown::Doc;
use crate::{fsutil, paths};

/// `@경로`는 최대 4단계까지 재귀적으로 따라간다.
///
/// 근거 (2026-12-02 확인, https://code.claude.com/docs/en/memory):
/// "Imported files can recursively import other files, with a maximum depth of four hops."
/// 예전 문서·기억에는 5단계로 남아 있기도 하지만 지금 공식 문서는 4다. 바꾸기 전에 문서를 다시 확인할 것.
pub const MAX_IMPORT_DEPTH: usize = 4;

#[derive(Debug, Clone, PartialEq)]
pub struct ImportRef {
    /// 1부터 세는 줄 번호
    pub line: usize,
    /// `@` 뒤의 원문
    pub raw: String,
}

#[derive(Debug, Clone)]
pub struct Import {
    pub line: usize,
    pub raw: String,
    pub resolved: PathBuf,
    pub exists: bool,
    /// 1 = 원본 파일에서 직접 가져온 것
    pub depth: usize,
    pub cycle: bool,
    /// 존재하지만 최대 깊이를 넘어 더 따라가지 않은 import가 아래에 있음
    pub truncated: bool,
    pub children: Vec<Import>,
}

impl Import {
    pub fn walk<'a>(&'a self, out: &mut Vec<&'a Import>) {
        out.push(self);
        for c in &self.children {
            c.walk(out);
        }
    }
}

/// 산문 줄(코드 블록·블록 HTML 주석·frontmatter 밖)에서 인라인 코드 밖의 `@경로` 토큰을 찾는다.
/// 어느 줄과 글자를 볼지는 `markdown::Doc`이 정하고, 여기서는 `@` 토큰만 해석한다.
/// (주석 안의 import를 따라가는지는 공식 문서에 없지만, 주석은 Claude에게 가지 않으므로 import로 보지 않는다.)
pub fn find_refs(text: &str) -> Vec<ImportRef> {
    let doc = Doc::new(text);
    let mut out = Vec::new();
    for line in doc.prose() {
        let visible = line.without_code();
        let chars: Vec<char> = visible.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            if chars[i] == '@' && (i == 0 || chars[i - 1].is_whitespace() || matches!(chars[i - 1], '(' | '[')) {
                let start = i + 1;
                let mut end = start;
                while end < chars.len() && !chars[end].is_whitespace() {
                    end += 1;
                }
                let mut tok: String = chars[start..end].iter().collect();
                while tok.ends_with([',', ';', ':', ')', ']', '!', '?', '"', '\'']) || (tok.ends_with('.') && tok.len() > 1) {
                    tok.pop();
                }
                if looks_like_path(&tok) {
                    out.push(ImportRef { line: line.no, raw: tok });
                }
                i = end;
            } else {
                i += 1;
            }
        }
    }
    out
}

/// `@tanstack/react-query`, `@types/node`처럼 npm 범위 패키지 이름과 모양이 같은 토큰.
/// 실제 파일이 있으면 import로 보고, 없으면 패키지 이름을 적은 문장으로 본다.
pub fn is_package_like(tok: &str) -> bool {
    let Some((scope, name)) = tok.split_once('/') else { return false };
    let seg = |s: &str| {
        s.chars().next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
            && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.'))
    };
    seg(scope) && seg(name) && !name.contains('.') && !name.contains('/')
}

fn looks_like_path(tok: &str) -> bool {
    if tok.is_empty() || tok.contains("://") {
        return false;
    }
    tok.starts_with("~/")
        || tok.starts_with("./")
        || tok.starts_with("../")
        || tok.starts_with('/')
        || tok.contains('/')
        || tok.contains('\\')
        || tok.rsplit_once('.').is_some_and(|(stem, ext)| !stem.is_empty() && !ext.is_empty() && ext.chars().all(|c| c.is_ascii_alphanumeric()))
}

/// 가져오기 경로를 해석한다: `~/`는 `loc`의 홈, 절대 경로는 그대로, 나머지는 그 파일이 있는 폴더 기준.
pub fn resolve(loc: &Locations, base_file: &Path, raw: &str) -> PathBuf {
    if let Some(home) = loc.expand_home(raw) {
        return home;
    }
    let p = Path::new(raw);
    if p.is_absolute() {
        return p.to_path_buf();
    }
    let base = base_file.parent().unwrap_or(Path::new("."));
    normalize(&base.join(p))
}

/// `..`와 `.`를 정리한다 (파일이 없어도 동작).
fn normalize(p: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// 파일 하나에서 시작하는 import 트리. `~/` 경로는 `loc`의 홈 기준으로 푼다.
pub fn tree(loc: &Locations, file: &Path, text: &str) -> Vec<Import> {
    tree_with(loc, file, text, &fsutil::Texts::default())
}

/// `tree`와 같되, 가져온 파일의 본문을 `texts`에서 얻는다 (분석 한 번에 파일을 한 번만 읽도록).
pub(crate) fn tree_with(loc: &Locations, file: &Path, text: &str, texts: &fsutil::Texts) -> Vec<Import> {
    let mut stack = HashSet::new();
    stack.insert(key(file));
    build(loc, file, text, 1, &mut stack, texts)
}

fn key(p: &Path) -> PathBuf {
    paths::absolutize(p)
}

fn build(loc: &Locations, file: &Path, text: &str, depth: usize, stack: &mut HashSet<PathBuf>, texts: &fsutil::Texts) -> Vec<Import> {
    let mut out = Vec::new();
    for r in find_refs(text) {
        let resolved = resolve(loc, file, &r.raw);
        let exists = resolved.is_file();
        if !exists && is_package_like(&r.raw) {
            continue;
        }
        let k = key(&resolved);
        let cycle = stack.contains(&k);
        let mut imp = Import {
            line: r.line,
            raw: r.raw,
            resolved: paths::clean(&resolved),
            exists,
            depth,
            cycle,
            truncated: false,
            children: Vec::new(),
        };
        if exists && !cycle
            && let Some(child_text) = texts.get(&resolved) {
                if depth < MAX_IMPORT_DEPTH {
                    stack.insert(k.clone());
                    imp.children = build(loc, &resolved, &child_text, depth + 1, stack, texts);
                    stack.remove(&k);
                } else {
                    imp.truncated = !find_refs(&child_text).is_empty();
                }
            }
        out.push(imp);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn info_string_line_does_not_close_a_fence() {
        // ```js는 닫는 울타리가 아니다: 둘째 ```에서 닫히고 @docs/a.md는 본문이다
        let text = "```\n```js\n```\n@docs/a.md\n";
        let raws: Vec<_> = find_refs(text).into_iter().map(|r| r.raw).collect();
        assert_eq!(raws, vec!["docs/a.md"]);
    }

    #[test]
    fn imports_inside_nested_fences_are_ignored() {
        // 안쪽 ```는 ````md 블록을 닫지 않고, ~~~ 블록 안의 ```도 닫지 않는다
        let text = "````md\n```bash\n@docs/in.md\n```\n@docs/still-in.md\n````\n@docs/after.md\n~~~\n```\n@docs/tilde-in.md\n~~~\n@docs/end.md";
        let raws: Vec<_> = find_refs(text).into_iter().map(|r| r.raw).collect();
        assert_eq!(raws, vec!["docs/after.md", "docs/end.md"]);
    }

    #[test]
    fn imports_in_block_comments_are_ignored() {
        let text = "<!-- 예전: @docs/old.md -->\n<!--\n@docs/also-old.md\n-->\n@docs/live.md\n```\n<!-- 코드 안 -->\n```\n본문 <!-- 줄 중간 --> 끝\n";
        let raws: Vec<_> = find_refs(text).into_iter().map(|r| r.raw).collect();
        assert_eq!(raws, vec!["docs/live.md"]);
    }

    #[test]
    fn scoped_package_names_are_not_missing_imports() {
        let d = std::env::temp_dir().join(format!("lorellin-pkgref-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("docs")).unwrap();
        fs::write(d.join("docs/deploy"), "배포").unwrap();
        let text = "데이터는 @tanstack/react-query, 타입은 @types/node\n@docs/deploy\n@docs/gone.md\n";
        let t = tree(&Locations::at(&d.join("loc")), &d.join("CLAUDE.md"), text);
        let raws: Vec<_> = t.iter().map(|i| (i.raw.as_str(), i.exists)).collect();
        assert_eq!(raws, vec![("docs/deploy", true), ("docs/gone.md", false)], "파일이 있으면 같은 모양이어도 import");
        assert!(is_package_like("tanstack/react-query") && !is_package_like("docs/a.md") && !is_package_like("./x/y"));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn finds_refs_outside_code() {
        let text = "참고: @docs/guide.md 와 @~/x.md\n이메일 me@example.com 제외\n`@inline/code.md`\n```\n@fenced/file.md\n```\n(@README.md).\n@mention";
        let refs = find_refs(text);
        let raws: Vec<_> = refs.iter().map(|r| r.raw.as_str()).collect();
        assert_eq!(raws, vec!["docs/guide.md", "~/x.md", "README.md"]);
        assert_eq!(refs[2].line, 7);
    }

    #[test]
    fn builds_tree_with_depth_limit_and_cycles() {
        let tmp = std::env::temp_dir().join(format!("lorellin-imp-{}", std::process::id()));
        fs::create_dir_all(tmp.join("d")).unwrap();
        fs::write(tmp.join("CLAUDE.md"), "@a.md\n@missing.md\n").unwrap();
        fs::write(tmp.join("a.md"), "@d/b.md").unwrap();
        fs::write(tmp.join("d/b.md"), "@../c.md").unwrap();
        fs::write(tmp.join("c.md"), "@e.md\n@a.md").unwrap();
        fs::write(tmp.join("e.md"), "@f.md").unwrap();
        fs::write(tmp.join("f.md"), "end").unwrap();

        let root = tmp.join("CLAUDE.md");
        let t = tree(&Locations::at(&tmp.join("loc")), &root, &fs::read_to_string(&root).unwrap());
        assert_eq!(t.len(), 2);
        assert!(t[0].exists && !t[1].exists);
        let b = &t[0].children[0];
        let c = &b.children[0];
        assert_eq!(c.depth, 3);
        let e = &c.children[0];
        assert_eq!(e.depth, 4);
        assert!(e.children.is_empty() && e.truncated, "depth 4 stops following");
        assert!(c.children[1].cycle, "a.md is already on the stack");
        let _ = fs::remove_dir_all(&tmp);
    }
}
