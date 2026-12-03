//! `.claude/rules/*.md` — `paths:` frontmatter가 있으면 해당 파일을 다룰 때만 적용되는 규칙.

use std::path::{Path, PathBuf};

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};

use crate::{frontmatter, fsutil};

#[derive(Debug, Clone)]
pub struct Rule {
    pub path: PathBuf,
    /// 비어 있으면 무조건(세션 시작 시) 로드되는 규칙
    pub patterns: Vec<String>,
    pub globs: Option<GlobSet>,
    pub errors: Vec<String>,
}

impl Rule {
    pub fn is_conditional(&self) -> bool {
        !self.patterns.is_empty()
    }

    /// 프로젝트 루트 기준 상대 경로가 이 규칙에 해당하는가.
    pub fn applies_to(&self, rel_path: &str) -> bool {
        if !self.is_conditional() {
            return true;
        }
        let norm = rel_path.replace('\\', "/");
        let norm = norm.trim_start_matches("./");
        self.globs.as_ref().is_some_and(|g| g.is_match(norm))
    }
}

pub fn load(path: &Path) -> Rule {
    let text = fsutil::read_text(path).map(|(t, _)| t).unwrap_or_default();
    from_text(path, &text)
}

pub fn from_text(path: &Path, text: &str) -> Rule {
    let patterns = frontmatter::parse(text)
        .and_then(|fm| fm.get_list("paths"))
        .unwrap_or_default();
    let mut errors = Vec::new();
    let globs = if patterns.is_empty() {
        None
    } else {
        let mut b = GlobSetBuilder::new();
        for p in &patterns {
            let p = p.replace('\\', "/");
            let p = p.trim_start_matches("./");
            match GlobBuilder::new(p).literal_separator(true).build() {
                Ok(g) => {
                    b.add(g);
                }
                Err(e) => errors.push(format!("`{p}`: {e}")),
            }
        }
        b.build().ok()
    };
    Rule {
        path: path.to_path_buf(),
        patterns,
        globs,
        errors,
    }
}

/// 폴더 아래 모든 `.md` 규칙 파일 (하위 폴더 포함, 이름순).
pub fn list_rule_files(rules_dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if !rules_dir.is_dir() {
        return out;
    }
    // Claude Code는 rules 안의 심볼릭 링크(폴더·파일)를 따라간다 (규칙 공유용). 순환 링크는 걷기가 알아서 끊는다.
    for entry in ignore::WalkBuilder::new(rules_dir)
        .standard_filters(false)
        .follow_links(true)
        .max_depth(Some(8))
        .build()
        .flatten()
    {
        let p = entry.path();
        if p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("md")) {
            out.push(p.to_path_buf());
        }
    }
    out.sort();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn symlinked_rule_folders_are_followed() {
        let tmp = std::env::temp_dir().join(format!("lorellin-rulelink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let (rules, shared) = (tmp.join("rules"), tmp.join("shared"));
        std::fs::create_dir_all(&rules).unwrap();
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::write(rules.join("own.md"), "x").unwrap();
        std::fs::write(shared.join("style.md"), "y").unwrap();
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&shared, rules.join("shared")).is_ok() && std::os::unix::fs::symlink(&rules, shared.join("loop")).is_ok();
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_dir(&shared, rules.join("shared")).is_ok() && std::os::windows::fs::symlink_dir(&rules, shared.join("loop")).is_ok();
        if !linked {
            eprintln!("심볼릭 링크를 만들 수 없어 건너뜀");
            let _ = std::fs::remove_dir_all(&tmp);
            return;
        }
        let names: Vec<_> = list_rule_files(&rules).iter().map(|p| p.strip_prefix(&rules).unwrap().to_string_lossy().replace('\\', "/")).collect();
        assert_eq!(names, vec!["own.md", "shared/style.md"], "순환 링크(shared/loop)는 한 번도 따라가지 않음");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn conditional_rule_matches_globs() {
        let r = from_text(
            Path::new("api.md"),
            "---\npaths:\n  - \"src/api/**/*.ts\"\n  - \"lib/{a,b}.rs\"\n---\n# API 규칙\n",
        );
        assert!(r.is_conditional());
        assert!(r.applies_to("src/api/v1/user.ts"));
        assert!(r.applies_to(r".\lib\b.rs"));
        assert!(!r.applies_to("src/web/user.ts"));
    }

    #[test]
    fn star_does_not_cross_folders() {
        let r = from_text(Path::new("ts.md"), "---\npaths:\n  - \"src/*.ts\"\n---\n");
        assert!(r.applies_to("src/main.ts"));
        assert!(!r.applies_to("src/api/v1/user.ts"));
    }

    #[test]
    fn unconditional_rule_always_applies() {
        let r = from_text(Path::new("style.md"), "# 스타일\n- 탭 대신 공백\n");
        assert!(!r.is_conditional());
        assert!(r.applies_to("anything"));
    }

    #[test]
    fn reports_bad_glob() {
        let r = from_text(Path::new("x.md"), "---\npaths: \"src/[\"\n---\n");
        assert_eq!(r.errors.len(), 1);
    }
}
