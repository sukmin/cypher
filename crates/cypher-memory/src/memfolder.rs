//! 메모 폴더: 메모 파일 여러 개와 그 색인 `MEMORY.md`가 있는 폴더.
//!
//! 메모 폴더 안의 파일 이름 규칙을 이 module이 정한다. "이 두 이름이 이 OS에서 같은 메모 파일인가"는
//! [`same_name`] 하나에 묻는다: Windows·macOS는 대소문자를 무시하고 Linux는 구분한다.
//! 폴더 경로 비교(보관 폴더 이름, 사용 기록, 저장 위치 역방향 조회)는 이 규칙을 쓰지 않는다.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::automem::{self, MemType, NewTopic, Topic};
use crate::memindex::{self, Index};
use crate::archive::{self, Archived};
use crate::change::{Change, Writer};
use crate::{fsutil, paths};

/// 메모 폴더의 색인 파일 이름. 같은 이름인지는 [`is_index`]에 묻는다.
pub const INDEX_FILE: &str = "MEMORY.md";

/// 두 이름이 이 OS에서 같은 메모 파일인가. 색인 링크 대상도 받는다.
/// `./`와 `\`, `<…>`만 정리하고, 하위 폴더의 같은 이름(`notes/x.md`)은 다른 파일로 본다.
pub fn same_name(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        let s = s.trim().trim_start_matches('<').trim_end_matches('>').replace('\\', "/").trim_start_matches("./").to_string();
        if cfg!(any(windows, target_os = "macos")) { s.to_lowercase() } else { s }
    };
    norm(a) == norm(b)
}

/// 색인 파일(`MEMORY.md`)의 이름인가. Windows·macOS에서는 `memory.md`도 색인 파일이다.
pub fn is_index(name: &str) -> bool {
    same_name(name, INDEX_FILE)
}

/// 폴더에 이 이름과 같은 파일(또는 폴더)이 이미 있는가 ([`same_name`] 기준).
/// 대소문자를 구분하는 볼륨(macOS 등)에서도 규칙대로 보도록 폴더 목록과 비교한다.
pub fn has_file(dir: &Path, name: &str) -> bool {
    dir.join(name).exists()
        || fs::read_dir(dir).is_ok_and(|rd| rd.flatten().any(|e| same_name(&e.file_name().to_string_lossy(), name)))
}

/// 새 메모 파일 이름으로 쓸 수 없는가: 같은 이름이 이미 있거나, 색인 파일 이름이다.
/// `memory.md`는 어느 OS에서든 피한다 (대소문자를 구분하지 않는 곳으로 옮기면 색인 파일 자체가 된다).
pub fn taken_for_new(dir: &Path, name: &str) -> bool {
    name.eq_ignore_ascii_case(INDEX_FILE) || has_file(dir, name)
}

/// 새 메모가 쓰일 경로: `<slug>.md`, 있으면 `<slug>-2.md`, `-3`… (같은 이름 판단은 [`taken_for_new`])
pub fn next_topic_path(dir: &Path, name: &str) -> PathBuf {
    let slug = automem::slugify(name);
    let mut file = format!("{slug}.md");
    let mut n = 2;
    while taken_for_new(dir, &file) {
        file = format!("{slug}-{n}.md");
        n += 1;
    }
    dir.join(file)
}

/// 메모 폴더의 메모 목록 (색인 파일 제외, 이름순).
pub fn list_topics(dir: &Path) -> Vec<Topic> {
    topic_files(dir).iter().map(|p| Topic::load(p)).collect()
}

/// 메모 폴더의 메모 파일 경로 (색인 파일 제외, 이름순). 파일은 읽지 않는다.
pub(crate) fn topic_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = match fs::read_dir(dir) {
        Ok(rd) => rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("md"))
                    && p.file_name().is_some_and(|n| !is_index(&n.to_string_lossy()))
            })
            .collect(),
        Err(_) => Vec::new(),
    };
    files.sort();
    files
}

/// 메모 폴더를 바꾸는 동작 하나의 계획. 만들 때는 디스크를 읽기만 한다.
/// 실행은 변경 transaction이 한다: [`Plan::into_change`]로 계획 하나를 변경 하나로 만들거나,
/// 더 큰 변경 안에서 [`Plan::paths`]를 그 변경의 경로에 넣고 적용 단계에서 [`Plan::apply`]를 부른다.
/// 실패 처리(되돌리기)는 transaction이 하므로 계획은 하지 않는다.
#[derive(Debug, Clone)]
pub struct Plan {
    summary: String,
    paths: Vec<PathBuf>,
    steps: Vec<Step>,
    skipped: Vec<PathBuf>,
}

/// 계획을 적용한 결과.
#[derive(Debug, Default, PartialEq)]
pub struct Done {
    /// 새로 만든 메모 파일 (메모 만들기)
    pub new_memo: Option<PathBuf>,
    /// 색인에서 통째로 지운 줄 수 (메모 지우기. 다른 링크가 섞여 링크만 글자로 바꾼 줄은 세지 않는다)
    pub removed_index_lines: usize,
    /// 계획할 때 같은 이름이 있어 건너뛴 메모 ([`Plan::skipped`]와 같다)
    pub skipped: Vec<PathBuf>,
}

/// 계획의 단계 하나. 파일은 변경의 손잡이([`Writer`])로만 바꾼다.
#[derive(Debug, Clone)]
enum Step {
    /// 새 메모 파일을 쓴다 (결과의 새 메모).
    NewMemo { memo: PathBuf, text: String },
    /// 파일을 쓴다 (보관한 메모의 옆 파일).
    Write { path: PathBuf, text: String },
    /// 색인 끝에 줄들을 한 번에 덧붙인다 (없으면 만든다).
    Append { dir: PathBuf, lines: Vec<String> },
    /// 색인에서 이 메모들의 링크를 끊고 바뀌었으면 한 번 쓴다. `count`면 통째로 지운 줄 수를 결과에 더한다.
    Unlink { dir: PathBuf, names: Vec<String>, count: bool },
    /// 파일을 다른 폴더로 옮긴다. 그사이 그 폴더에 같은 이름([`has_file`])이 생겼으면 오류.
    MoveInto { file: PathBuf, dir: PathBuf },
    /// 파일을 지운다. 없으면 오류.
    Remove { path: PathBuf },
    /// 파일이 있으면 지운다 (보관한 메모의 옆 파일).
    RemoveIfExists { path: PathBuf },
}

impl Plan {
    fn new(summary: impl Into<String>) -> Plan {
        Plan { summary: summary.into(), paths: Vec::new(), steps: Vec::new(), skipped: Vec::new() }
    }

    fn touch(&mut self, path: PathBuf) {
        if !self.paths.contains(&path) {
            self.paths.push(path);
        }
    }

    /// 적용하면 생기거나 없어지거나 내용이 바뀌는 파일 (중복 없음). 변경의 경로가 된다.
    pub fn paths(&self) -> &[PathBuf] {
        &self.paths
    }

    /// 사용자에게 보일 짧은 요약 (예: "메모 추가"). 변경의 이름(기록 탭의 동작 이름)이 된다.
    pub fn summary(&self) -> &str {
        &self.summary
    }

    /// 계획할 때 대상에 같은 이름이 있어 건너뛴 메모 (옮기기·보관). 적용 결과의 [`Done::skipped`]에도 담긴다.
    pub fn skipped(&self) -> &[PathBuf] {
        &self.skipped
    }

    /// 계획의 단계를 손잡이로 실행한다. 손잡이의 변경은 [`Plan::paths`]를 모두 알린 것이어야 한다.
    /// `Err`면 변경 전체가 원래대로 돌아간다 (일부만 적용된 결과는 없다).
    pub fn apply(&self, w: &mut Writer) -> io::Result<Done> {
        let mut done = Done { skipped: self.skipped.clone(), ..Done::default() };
        for step in &self.steps {
            match step {
                Step::NewMemo { memo, text } => {
                    w.write_text(memo, text).map_err(fsutil::at(memo))?;
                    done.new_memo = Some(memo.clone());
                }
                Step::Write { path, text } => w.write_text(path, text).map_err(fsutil::at(path))?,
                Step::Append { dir, lines } => append_lines(w, dir, lines)?,
                Step::Unlink { dir, names, count } => {
                    let removed = unlink_all(w, dir, names)?;
                    if *count {
                        done.removed_index_lines += removed;
                    }
                }
                Step::MoveInto { file, dir } => {
                    let name = required_name(file)?;
                    if has_file(dir, &name) {
                        return Err(taken(&name));
                    }
                    w.move_file(file, &dir.join(&name)).map_err(fsutil::at(file))?;
                }
                Step::Remove { path } => w.remove(path).map_err(fsutil::at(path))?,
                Step::RemoveIfExists { path } => {
                    if path.exists() {
                        w.remove(path).map_err(fsutil::at(path))?;
                    }
                }
            }
        }
        Ok(done)
    }

    /// 이 계획 하나로 된 변경: 이름은 [`Plan::summary`], 경로는 [`Plan::paths`], 적용은 [`Plan::apply`].
    pub fn into_change<'a>(self) -> Change<'a, Done> {
        let (op, paths) = (self.summary.clone(), self.paths.clone());
        Change::new(op, paths, move |w| self.apply(w))
    }
}

fn parent(path: &Path) -> &Path {
    path.parent().unwrap_or(Path::new("."))
}

/// 메모 폴더의 색인 파일 경로: 폴더에 이미 있는 색인 파일([`is_index`], `MEMORY.md`가 먼저)이 있으면 그 파일,
/// 없으면 `MEMORY.md`. Windows·macOS에서 `memory.md`로 저장된 색인을 그 이름 그대로 읽고 쓴다.
pub fn index_file(dir: &Path) -> PathBuf {
    let names: Vec<String> = match fs::read_dir(dir) {
        Ok(rd) => rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect(),
        Err(_) => Vec::new(),
    };
    let found = names.iter().find(|n| *n == INDEX_FILE).or_else(|| names.iter().find(|n| is_index(n)));
    dir.join(found.map_or(INDEX_FILE, String::as_str))
}

fn append_lines(w: &mut Writer, dir: &Path, lines: &[String]) -> io::Result<()> {
    let idx = index_file(dir);
    let text = fsutil::read_text_for_edit(&idx).map_err(fsutil::at(&idx))?;
    w.write_text(&idx, &Index::new(&text).with_lines(lines)).map_err(fsutil::at(&idx))
}

/// 색인 본문에서 이 메모들의 링크를 모두 끊은 새 본문과 통째로 지운 줄 수.
fn unlinked<S: AsRef<str>>(text: &str, names: &[S]) -> (String, usize) {
    names.iter().fold((text.to_string(), 0), |(text, n), name| {
        let (out, removed) = Index::new(&text).unlink(name.as_ref());
        (out, n + removed)
    })
}

/// 색인에서 이 메모들의 링크를 끊고 한 번 쓴다. 바뀌는 것이 없으면 쓰지 않는다.
fn unlink_all(w: &mut Writer, dir: &Path, names: &[String]) -> io::Result<usize> {
    let idx = index_file(dir);
    let text = fsutil::read_text_for_edit(&idx).map_err(fsutil::at(&idx))?;
    let (out, removed) = unlinked(&text, names);
    if out != text {
        w.write_text(&idx, &out).map_err(fsutil::at(&idx))?;
    }
    Ok(removed)
}

/// 메모 지우기(여러 개): 메모 파일을 지우고, 그 메모를 가리키는 색인 줄을 정리한다.
/// 그 메모만 가리키는 줄은 통째로 지우고, 다른 링크가 섞인 줄은 이 링크만 글자로 바꾼다.
/// 메모마다 자기 폴더(상위 폴더)의 MEMORY.md를 고치고, 같은 MEMORY.md는 한 번만 쓴다.
/// 메모 하나라도 지우지 못하면(그사이 없어짐 등) 변경 전체가 실패한다.
pub fn plan_delete(memos: &[PathBuf]) -> Plan {
    let mut plan = Plan::new("");
    let mut groups: Vec<(PathBuf, Vec<String>)> = Vec::new();
    for memo in memos {
        let Some(name) = file_name_of(memo) else { continue };
        if add_to_group(&mut groups, parent(memo), &name) {
            plan.touch(memo.clone());
            plan.steps.push(Step::Remove { path: memo.clone() });
        }
    }
    plan.summary = memo_summary(groups.iter().map(|(_, n)| n.len()).sum(), "삭제");
    for (dir, names) in groups {
        if unlink_changes(&dir, &names) {
            plan.touch(index_file(&dir));
        }
        plan.steps.push(Step::Unlink { dir, names, count: true });
    }
    plan
}

/// 색인에 줄 덧붙이기 (점검의 "색인에 없는 메모" 빠른 수정 등): MEMORY.md를 한 번 읽고 한 번 쓴다.
/// 덧붙일 줄이 없으면 아무것도 건드리지 않는다.
pub fn plan_append_index(dir: &Path, lines: &[String]) -> Plan {
    let mut plan = Plan::new(format!("색인에 {}줄 추가", lines.len()));
    if !lines.is_empty() {
        plan.touch(index_file(dir));
        plan.steps.push(Step::Append { dir: dir.to_path_buf(), lines: lines.to_vec() });
    }
    plan
}

/// 다른 색인 본문에서 이 색인에 덧붙일 줄들. 이미 있는 링크는 [`same_name`] 기준으로 건너뛰고,
/// 한 줄에 링크가 여럿이거나 같은 대상이 두 줄에 있어도 그 줄을 한 번만 고른다.
fn new_index_lines(current: &str, incoming: &str) -> Vec<String> {
    let mut have: Vec<String> = Index::new(current).entries().iter().map(|e| e.target.clone()).collect();
    let theirs = Index::new(incoming);
    let mut lines: Vec<String> = Vec::new();
    let mut picked: Vec<usize> = Vec::new();
    for e in theirs.entries() {
        if picked.contains(&e.line) || have.iter().any(|h| same_name(h, &e.target)) {
            continue;
        }
        let Some(line) = theirs.line(e.line) else { continue };
        picked.push(e.line);
        lines.push(line.to_string());
        have.extend(theirs.entries().iter().filter(|x| x.line == e.line).map(|x| x.target.clone()));
    }
    lines
}

/// 색인 병합 (묶음 가져오기의 병합 모드): 다른 색인 본문의 링크 줄 중 이 폴더 색인에 없는 것만 덧붙인다.
/// 덧붙일 줄을 모두 정한 뒤 MEMORY.md를 한 번 쓰고, 덧붙일 줄이 없으면 아무것도 건드리지 않는다.
/// 색인을 읽을 수 없으면(UTF-8이 아님 등) 오류.
pub fn plan_merge_index(dir: &Path, incoming: &str) -> io::Result<Plan> {
    let current = fsutil::read_text_for_edit(&index_file(dir))?;
    let mut plan = plan_append_index(dir, &new_index_lines(&current, incoming));
    plan.summary = "색인 병합".into();
    Ok(plan)
}

/// 메모 만들기: `<slug>.md`(겹치면 `-2`, `-3`…)를 쓰고 색인에 한 줄을 덧붙인다.
/// 색인을 고치지 못하면 변경 전체가 실패해 메모 파일도 남지 않는다 (다시 시도할 때 -2, -3 파일이 쌓이지 않게).
pub fn plan_create(dir: &Path, t: &NewTopic) -> Plan {
    let memo = next_topic_path(dir, &t.name);
    let file_name = file_name_of(&memo).unwrap_or_default();
    let title = if t.title.trim().is_empty() { &t.name } else { &t.title };
    let line = memindex::entry_line(title, &file_name, &t.description);
    let mut plan = Plan::new("메모 추가");
    plan.touch(memo.clone());
    plan.touch(index_file(dir));
    plan.steps.push(Step::NewMemo { memo, text: automem::render_topic(t) });
    plan.steps.push(Step::Append { dir: dir.to_path_buf(), lines: vec![line] });
    plan
}

/// 메모의 frontmatter로 만든 색인 줄: 제목은 `name`(없으면 파일 이름에서 `.md`를 뺀 것), 설명은 `description`.
/// 가져갈 원래 색인 줄이 없을 때 옮기기·되살리기가, 점검의 "색인에 없는 메모" 수정이 이 줄을 쓴다.
pub fn index_line_of(t: &Topic) -> String {
    let title = t.name.clone().unwrap_or_else(|| t.file_name.trim_end_matches(".md").to_string());
    memindex::entry_line(&title, &t.file_name, t.description.as_deref().unwrap_or(""))
}

/// 폴더별로 이름을 모은다 (같은 폴더는 한 묶음). 그 폴더에 같은 이름([`same_name`])이 이미 있으면 넣지 않고 `false`.
fn add_to_group(groups: &mut Vec<(PathBuf, Vec<String>)>, dir: &Path, name: &str) -> bool {
    match groups.iter_mut().find(|(d, _)| d == dir) {
        Some((_, names)) if names.iter().any(|n| same_name(n, name)) => return false,
        Some((_, names)) => names.push(name.to_string()),
        None => groups.push((dir.to_path_buf(), vec![name.to_string()])),
    }
    true
}

/// 메모 여러 개를 다루는 동작의 요약: 하나면 "메모 삭제", 여럿이면 "메모 3개 삭제".
fn memo_summary(count: usize, action: &str) -> String {
    if count == 1 { format!("메모 {action}") } else { format!("메모 {count}개 {action}") }
}

/// 이 메모들의 링크를 끊으면 색인이 바뀌는가 (UTF-8이 아니어서 못 읽으면 바뀔 수 있는 것으로 본다).
fn unlink_changes(dir: &Path, names: &[String]) -> bool {
    match fsutil::read_text_for_edit(&index_file(dir)) {
        Ok(text) => unlinked(&text, names).0 != text,
        Err(_) => true,
    }
}

/// 이 메모를 옮기거나 보관할 때 가져갈 원래 색인 줄 ([`Index::carried_line`]).
fn carried_line(memo: &Path, name: &str) -> Option<String> {
    let index = fsutil::read_text(&index_file(parent(memo))).map(|(t, _)| t).unwrap_or_default();
    Index::new(&index).carried_line(name)
}

fn file_name_of(path: &Path) -> Option<String> {
    path.file_name().map(|n| n.to_string_lossy().into_owned())
}

/// 파일 이름이 꼭 있어야 하는 곳에서: 없으면 "파일 이름 없음" 오류.
fn required_name(path: &Path) -> io::Result<String> {
    file_name_of(path).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, format!("파일 이름 없음: {}", paths::display(path))))
}

fn taken(name: &str) -> io::Error {
    io::Error::new(io::ErrorKind::AlreadyExists, format!("같은 이름의 메모가 있습니다: {name}"))
}

/// 여러 메모를 한 폴더(`dest`)로 보내는 계획(옮기기·보관)에서 메모 하나를 고른다.
/// 같은 경로가 두 번이면 `None`(조용히 무시), 대상에 같은 이름이 있거나 같은 이름을 앞서 골랐으면
/// 건너뜀으로 적고 `None`, 보낼 메모면 그 파일 이름.
fn pick_for(plan: &mut Plan, seen: &mut Vec<PathBuf>, picked: &mut Vec<String>, memo: &Path, dest: &Path) -> Option<String> {
    let name = file_name_of(memo)?;
    if seen.iter().any(|p| p == memo) {
        return None;
    }
    seen.push(memo.to_path_buf());
    if has_file(dest, &name) || picked.iter().any(|n| same_name(n, &name)) {
        plan.skipped.push(memo.to_path_buf());
        return None;
    }
    picked.push(name.clone());
    Some(name)
}

/// 다른 메모 폴더로 옮기기(여러 개): 메모 파일은 바이트 그대로 옮기고, 원래 색인 줄(없으면 [`index_line_of`])을
/// 대상 색인에 덧붙이고 원래 색인에서 링크를 끊는다. 대상에 같은 이름([`has_file`])이 있는 메모와
/// 같은 이름을 앞서 옮기는 메모는 거부하지 않고 건너뛴다: 계획에서 빼고 [`Plan::skipped`](적용 결과의
/// [`Done::skipped`])로 알리며, 나머지 메모는 그대로 옮긴다. 모두 건너뛰면 아무것도 바꾸지 않는 계획이다.
/// 이미 대상 폴더에 있는 메모는 조용히 뺀다. 계획한 뒤 적용 전에 대상에 같은 이름이 생기면 그때는 변경 전체가 실패한다.
pub fn plan_move(memos: &[PathBuf], dest_dir: &Path) -> Plan {
    let dest_abs = paths::absolutize(dest_dir);
    let mut plan = Plan::new("");
    let mut groups: Vec<(PathBuf, Vec<String>)> = Vec::new();
    let (mut seen, mut moving, mut lines) = (Vec::new(), Vec::new(), Vec::new());
    for memo in memos {
        let dir = parent(memo);
        if paths::absolutize(dir) == dest_abs {
            continue;
        }
        let Some(name) = pick_for(&mut plan, &mut seen, &mut moving, memo, dest_dir) else { continue };
        lines.push(carried_line(memo, &name).unwrap_or_else(|| index_line_of(&Topic::load(memo))));
        plan.touch(memo.clone());
        plan.touch(dest_dir.join(&name));
        add_to_group(&mut groups, dir, &name);
        plan.steps.push(Step::MoveInto { file: memo.clone(), dir: dest_dir.to_path_buf() });
    }
    for (dir, names) in &groups {
        if unlink_changes(dir, names) {
            plan.touch(index_file(dir));
        }
    }
    if !moving.is_empty() {
        plan.touch(index_file(dest_dir));
        plan.steps.push(Step::Append { dir: dest_dir.to_path_buf(), lines });
    }
    plan.summary = memo_summary(moving.len(), "옮기기");
    plan.steps.extend(groups.into_iter().map(|(dir, names)| Step::Unlink { dir, names, count: false }));
    plan
}

/// 보관(여러 개): 메모를 보관함(`store`, [`archive::store_dir`])으로 옮기고, 원래 색인 줄을 옆 파일에 남기고,
/// 색인에서 링크를 끊는다 (다른 링크가 섞인 줄이면 이 메모의 링크만 남긴다).
/// 보관함에 같은 이름이 있는 메모와 같은 이름을 앞서 보관하는 메모는 건너뛰고 [`Plan::skipped`]로 알린다.
pub fn plan_archive(memos: &[PathBuf], store: &Path) -> Plan {
    let mut plan = Plan::new("");
    let mut groups: Vec<(PathBuf, Vec<String>)> = Vec::new();
    let (mut seen, mut archiving) = (Vec::new(), Vec::new());
    for memo in memos {
        let Some(name) = pick_for(&mut plan, &mut seen, &mut archiving, memo, store) else { continue };
        let dest = store.join(&name);
        plan.touch(memo.clone());
        plan.steps.push(Step::MoveInto { file: memo.clone(), dir: store.to_path_buf() });
        if let Some(line) = carried_line(memo, &name) {
            plan.touch(archive::sidecar(&dest));
            plan.steps.push(Step::Write { path: archive::sidecar(&dest), text: line });
        }
        plan.touch(dest);
        add_to_group(&mut groups, parent(memo), &name);
    }
    for (dir, names) in &groups {
        if unlink_changes(dir, names) {
            plan.touch(index_file(dir));
        }
    }
    plan.summary = memo_summary(archiving.len(), "보관");
    plan.steps.extend(groups.into_iter().map(|(dir, names)| Step::Unlink { dir, names, count: false }));
    plan
}

/// 되살리기: 보관한 메모를 메모 폴더로 되돌리고, 보관한 색인 줄(없으면 [`index_line_of`])을 색인에 다시 붙이고,
/// 옆 파일을 지운다. 메모 폴더에 같은 이름([`has_file`])이 있으면 계획하지 않고 `AlreadyExists` 오류.
pub fn plan_restore(a: &Archived, memory_dir: &Path) -> io::Result<Plan> {
    if has_file(memory_dir, &a.file_name) {
        return Err(taken(&a.file_name));
    }
    let mut plan = Plan::new("보관한 메모 되돌리기");
    plan.touch(a.path.clone());
    let side = archive::sidecar(&a.path);
    if side.exists() {
        plan.touch(side.clone());
    }
    plan.touch(memory_dir.join(&a.file_name));
    plan.touch(index_file(memory_dir));
    let line = a.index_line.clone().unwrap_or_else(|| index_line_of(&a.topic));
    plan.steps.push(Step::MoveInto { file: a.path.clone(), dir: memory_dir.to_path_buf() });
    plan.steps.push(Step::Append { dir: memory_dir.to_path_buf(), lines: vec![line] });
    if side.exists() {
        plan.steps.push(Step::RemoveIfExists { path: side });
    }
    Ok(plan)
}

/// 보관함에서 영구 삭제: 보관한 메모와 원래 색인 줄을 담은 옆 파일을 지운다.
pub fn plan_purge(a: &Archived) -> Plan {
    let mut plan = Plan::new("보관한 메모 영구 삭제");
    plan.touch(a.path.clone());
    plan.steps.push(Step::Remove { path: a.path.clone() });
    let side = archive::sidecar(&a.path);
    if side.exists() {
        plan.touch(side.clone());
        plan.steps.push(Step::RemoveIfExists { path: side });
    }
    plan
}

/// 메모 종류 바꾸기(여러 개)를 변경 하나로: 하나라도 실패하면(그사이 없어짐, UTF-8이 아님 등) 모두 원래 종류로 남는다.
pub fn type_change(memos: &[PathBuf], t: MemType) -> Change<'static, ()> {
    let memos = memos.to_vec();
    let op = format!("종류를 {}(으)로 ({}개)", t.as_str(), memos.len());
    Change::new(op, memos.clone(), move |w| {
        for memo in &memos {
            if !memo.is_file() {
                return Err(fsutil::at(memo)(io::Error::new(io::ErrorKind::NotFound, "메모가 그사이 없어졌습니다")));
            }
            let text = fsutil::read_text_for_edit(memo).map_err(fsutil::at(memo))?;
            w.write_text(memo, &automem::with_type(&text, t)).map_err(fsutil::at(memo))?;
        }
        Ok(())
    })
}

/// 메모를 CLAUDE.md로 승격: 메모 본문을 `target` 끝에 덧붙이고, `delete_memo`면 메모와 색인 줄도 지운다 —
/// 모두 변경 하나라서 메모 지우기가 실패하면 덧붙인 내용도 사라진다. 값은 덧붙인 내용의 마지막 줄 번호.
/// 메모를 읽지 못하거나 본문이 비어 있으면 변경을 만들지 않는다.
pub fn promote(memo: &Path, target: &Path, delete_memo: bool) -> io::Result<Change<'static, usize>> {
    if !memo.is_file() {
        return Err(io::Error::new(io::ErrorKind::NotFound, "메모를 읽지 못했습니다"));
    }
    let text = fsutil::read_text_for_edit(memo).map_err(|e| io::Error::new(e.kind(), format!("메모를 읽지 못했습니다: {e}")))?;
    let body = automem::body_of(&text).trim().to_string();
    if body.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "메모 본문이 비어 있습니다"));
    }
    // 메모 지우기는 메모 지우기 동작과 같은 계획 (색인 정리 규칙도 같다)
    let delete = delete_memo.then(|| plan_delete(&[memo.to_path_buf()]));
    let target = target.to_path_buf();
    let paths: Vec<PathBuf> = std::iter::once(target.clone()).chain(delete.iter().flat_map(|p| p.paths().to_vec())).collect();
    let change = Change::new("메모를 CLAUDE.md로 옮기기", paths, move |w| {
        let cur = fsutil::read_text_for_edit(&target).map_err(fsutil::at(&target))?;
        let (out, line) = fsutil::appended(&cur, &format!("\n{body}"));
        w.write_text(&target, &out).map_err(fsutil::at(&target))?;
        if let Some(plan) = &delete {
            plan.apply(w)?;
        }
        Ok(line)
    });
    // 메모는 지우지 않더라도 본문을 읽어 옮기므로, 편집기에 저장하지 않은 본문이 있으면 화면이 멈춘다
    Ok(change.reading([memo.to_path_buf()]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::change::{Outcome, run_unrecorded};
    use std::collections::{BTreeMap, BTreeSet};

    /// Windows·macOS는 파일 이름의 대소문자를 구분하지 않는다
    const CASE_INSENSITIVE: bool = cfg!(any(windows, target_os = "macos"));

    #[test]
    fn same_name_follows_the_os_case_rule() {
        let cases: [(&str, &str, bool); 10] = [
            ("x.md", "x.md", true),
            ("./x.md", "x.md", true),
            (r".\x.md", "x.md", true),
            ("<my note.md>", "my note.md", true),
            ("notes/x.md", "x.md", false),
            (r"notes\x.md", "notes/x.md", true),
            ("Deploy.MD", "deploy.md", CASE_INSENSITIVE),
            ("User_Role.md", "./user_role.md", CASE_INSENSITIVE),
            ("memory.md", "MEMORY.md", CASE_INSENSITIVE),
            ("x.md", "y.md", false),
        ];
        for (a, b, want) in cases {
            assert_eq!(same_name(a, b), want, "{a} ↔ {b}");
            assert_eq!(same_name(b, a), want, "{b} ↔ {a} (순서 무관)");
        }
    }

    #[test]
    fn index_name_follows_the_os_case_rule() {
        assert!(is_index("MEMORY.md"));
        assert_eq!(is_index("memory.md"), CASE_INSENSITIVE);
        assert_eq!(is_index("Memory.MD"), CASE_INSENSITIVE);
        assert!(!is_index("notes/MEMORY.md"), "하위 폴더의 MEMORY.md는 이 폴더의 색인이 아님");
        assert!(!is_index("memory-2.md"));
    }

    #[test]
    fn existing_and_new_names_in_a_folder() {
        let dir = std::env::temp_dir().join(format!("lorellin-memfolder-names-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Deploy.md"), "배포").unwrap();

        assert!(has_file(&dir, "Deploy.md"));
        assert_eq!(has_file(&dir, "deploy.md"), CASE_INSENSITIVE, "대소문자만 다른 이름");
        assert!(!has_file(&dir, "other.md"));
        assert!(!has_file(&dir.join("없는 폴더"), "Deploy.md"));

        assert!(taken_for_new(&dir, "Deploy.md"));
        assert_eq!(taken_for_new(&dir, "deploy.md"), CASE_INSENSITIVE);
        assert!(!taken_for_new(&dir, "other.md"));
        // 새 메모 이름은 어느 OS에서든 색인 파일 이름을 피한다
        assert!(taken_for_new(&dir, "memory.md"));
        assert!(taken_for_new(&dir, "MEMORY.md"));
        let _ = fs::remove_dir_all(&dir);
    }

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lorellin-memfolder-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 폴더 아래 모든 파일의 내용 (하위 폴더 포함)
    fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut out = BTreeMap::new();
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() { out.extend(files(&p)) } else { out.insert(p.clone(), fs::read(&p).unwrap()); }
        }
        out
    }

    /// 두 시점 사이에 생기거나 없어지거나 내용이 바뀐 파일
    fn changed(before: &BTreeMap<PathBuf, Vec<u8>>, after: &BTreeMap<PathBuf, Vec<u8>>) -> BTreeSet<PathBuf> {
        before.keys().chain(after.keys()).filter(|p| before.get(*p) != after.get(*p)).cloned().collect()
    }

    /// 계획을 변경 하나로 실행한다 (백업 기록 없이). 실패하면 원래대로 돌린 뒤의 오류.
    fn run(plan: Plan) -> io::Result<Done> {
        run_unrecorded(plan.into_change())
    }

    /// 계획을 만들어도 디스크가 그대로이고, 변경으로 실행하면 계획의 경로(중복 없음)만 정확히 바뀐다
    fn plan_matches_apply(dir: &Path, plan: &Plan) -> Done {
        let mut seen = BTreeSet::new();
        assert!(plan.paths().iter().all(|p| seen.insert(p.clone())), "계획 경로에 중복이 없어야 함: {:?}", plan.paths());
        let before = files(dir);
        let done = run(plan.clone()).unwrap();
        assert_eq!(changed(&before, &files(dir)), seen, "계획 경로 = 실제로 바뀐 파일");
        done
    }

    /// 변경이 실패하고 폴더 아래 모든 파일이 실행 직전 그대로다
    fn fails_and_changes_nothing(dir: &Path, plan: Plan) -> io::Error {
        let before = files(dir);
        let err = run(plan).expect_err("실패해야 함");
        assert_eq!(changed(&before, &files(dir)), BTreeSet::new(), "실패하면 아무것도 바뀌지 않음 ({err})");
        err
    }

    fn memo(title: &str) -> NewTopic {
        NewTopic { name: title.into(), title: title.into(), description: "설명".into(), mem_type: MemType::User, body: "본문".into() }
    }

    #[test]
    fn creating_a_memo_plans_the_memo_and_its_index() {
        let dir = tmp("create");
        fs::write(dir.join(INDEX_FILE), "# 색인\n").unwrap();
        fs::write(dir.join("deploy.md"), "있던 메모").unwrap();
        let before = files(&dir);

        let plan = plan_create(&dir, &memo("deploy"));
        assert_eq!(files(&dir), before, "계획만으로는 아무것도 바뀌지 않음");
        assert_eq!(plan.paths(), [dir.join("deploy-2.md"), dir.join(INDEX_FILE)]);
        assert_eq!(plan.summary(), "메모 추가");

        let done = plan_matches_apply(&dir, &plan);
        assert_eq!(done.new_memo, Some(dir.join("deploy-2.md")));
        assert_eq!(fs::read_to_string(dir.join(INDEX_FILE)).unwrap(), "# 색인\n- [deploy](deploy-2.md) — 설명\n");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_memo_named_memory_never_becomes_the_index_and_failure_leaves_no_file() {
        let dir = tmp("create-memory");
        let done = run(plan_create(&dir, &memo("Memory"))).unwrap();
        assert_eq!(done.new_memo, Some(dir.join("memory-2.md")), "어느 OS에서든 memory.md는 피한다");
        assert_eq!(list_topics(&dir).len(), 1);
        assert_eq!(fs::read_to_string(dir.join(INDEX_FILE)).unwrap(), "- [Memory](memory-2.md) — 설명\n");

        // 색인이 UTF-8이 아니면 색인에 넣지 못하므로 메모 파일도 남기지 않는다
        fs::write(dir.join(INDEX_FILE), b"- \xc7\xd1\n").unwrap();
        fails_and_changes_nothing(&dir, plan_create(&dir, &memo("other")));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn deleting_memos_cleans_their_index_lines_but_not_examples() {
        let dir = tmp("delete");
        let index = "# 색인\n- [엑스](x.md) — 설명\n- [에이](a.md) · [엑스](./x.md)\n- [와이](y.md)\n\n```\n- [예](x.md)\n```\n- [지](z.md)\n";
        fs::write(dir.join(INDEX_FILE), index).unwrap();
        for n in ["x.md", "y.md", "a.md", "z.md"] {
            fs::write(dir.join(n), n).unwrap();
        }
        let before = files(&dir);

        let plan = plan_delete(&[dir.join("x.md"), dir.join("y.md"), dir.join("x.md")]);
        assert_eq!(files(&dir), before, "계획만으로는 아무것도 바뀌지 않음");
        assert_eq!(plan.paths(), [dir.join("x.md"), dir.join("y.md"), dir.join(INDEX_FILE)], "MEMORY.md는 한 번만");
        assert_eq!(plan.summary(), "메모 2개 삭제");

        let done = plan_matches_apply(&dir, &plan);
        assert_eq!(done, Done { removed_index_lines: 2, ..Done::default() }, "x만 가리키는 줄과 y 줄");
        assert_eq!(
            fs::read_to_string(dir.join(INDEX_FILE)).unwrap(),
            "# 색인\n- [에이](a.md) · 엑스\n\n```\n- [예](x.md)\n```\n- [지](z.md)\n",
            "섞인 줄은 이 링크만 글자로, 코드 블록 안 예시는 그대로"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn deleting_an_unindexed_memo_leaves_the_index_alone() {
        let dir = tmp("delete-unindexed");
        fs::write(dir.join(INDEX_FILE), "- [와이](y.md)\n").unwrap();
        fs::write(dir.join("x.md"), "x").unwrap();
        let plan = plan_delete(&[dir.join("x.md")]);
        assert_eq!(plan.paths(), [dir.join("x.md")]);
        assert_eq!(plan.summary(), "메모 삭제");
        assert_eq!(plan_matches_apply(&dir, &plan), Done::default());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_memo_that_cannot_be_deleted_leaves_every_memo_and_the_index_as_they_were() {
        let dir = tmp("delete-fail");
        fs::write(dir.join(INDEX_FILE), "- [와이](y.md)\n- [엑스](x.md)\n- [지](z.md)\n").unwrap();
        fs::write(dir.join("y.md"), "y").unwrap();
        fs::write(dir.join("z.md"), "z").unwrap();
        // x.md가 그사이 없어졌다: y는 이미 지운 뒤라도 모두 처음 상태로
        let err = fails_and_changes_nothing(&dir, plan_delete(&[dir.join("y.md"), dir.join("x.md"), dir.join("z.md")]));
        assert!(err.to_string().contains("x.md"), "어느 메모가 실패했는지 알림: {err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn appending_index_lines_writes_the_index_once() {
        let dir = tmp("append");
        fs::write(dir.join(INDEX_FILE), "# 색인").unwrap();
        let lines = ["- [에이](a.md)".to_string(), "- [비](b.md) — 설명".to_string()];
        let plan = plan_append_index(&dir, &lines);
        assert_eq!(fs::read_to_string(dir.join(INDEX_FILE)).unwrap(), "# 색인", "계획만으로는 아무것도 바뀌지 않음");
        assert_eq!(plan.paths(), [dir.join(INDEX_FILE)]);
        plan_matches_apply(&dir, &plan);
        assert_eq!(fs::read_to_string(dir.join(INDEX_FILE)).unwrap(), "# 색인\n- [에이](a.md)\n- [비](b.md) — 설명\n");

        let nothing = plan_append_index(&dir, &[]);
        assert!(nothing.paths().is_empty());
        plan_matches_apply(&dir, &nothing);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_steps_compose_into_a_larger_change() {
        // 다른 파일 쓰기와 계획 단계를 변경 하나로 묶는다 (승격: CLAUDE.md 덧붙이기 + 메모 지우기 등)
        let dir = tmp("compose");
        let (mem, claude) = (dir.join("mem"), dir.join("CLAUDE.md"));
        fs::create_dir_all(&mem).unwrap();
        fs::write(mem.join(INDEX_FILE), "- [엑스](x.md)\n").unwrap();
        fs::write(mem.join("x.md"), "x").unwrap();
        fs::write(&claude, "# 지시\n").unwrap();
        let plan = plan_delete(&[mem.join("x.md"), mem.join("missing.md")]);
        let paths: Vec<PathBuf> = std::iter::once(claude.clone()).chain(plan.paths().iter().cloned()).collect();
        let target = claude.clone();
        let change = crate::change::Change::new("승격", paths, move |w| {
            w.write_text(&target, "# 지시\n- x\n")?;
            plan.apply(w)
        });
        let before = files(&dir);
        assert!(run_unrecorded(change).is_err(), "없는 메모를 지우다 실패");
        assert_eq!(files(&dir), before, "앞서 덧붙인 CLAUDE.md도 처음 상태로");
        let _ = fs::remove_dir_all(&dir);
    }

    /// 임시 백업 기록 (폴더 비교에 섞이지 않게 작업 폴더 밖에 둔다)
    fn store(name: &str) -> crate::backup::BackupStore {
        crate::backup::BackupStore::new(tmp(&format!("{name}-store")))
    }

    #[test]
    fn promote_appends_to_claude_md_and_deletes_the_memo_as_one_operation() {
        let dir = tmp("promote");
        let (mem, claude) = (dir.join("mem"), dir.join("CLAUDE.md"));
        fs::create_dir_all(&mem).unwrap();
        fs::write(mem.join(INDEX_FILE), "# 색인\n- [배포](deploy.md)\n- [다른](other.md)\n").unwrap();
        fs::write(mem.join("deploy.md"), "---\nname: 배포\ntype: feedback\n---\n\n금요일에는 배포하지 않는다\n").unwrap();
        fs::write(&claude, "# 지시\n- 한국어로 답한다").unwrap();
        let backups = store("promote");

        let change = promote(&mem.join("deploy.md"), &claude, true).unwrap();
        assert_eq!(change.op(), "메모를 CLAUDE.md로 옮기기");
        assert_eq!(change.reads(), [mem.join("deploy.md")], "본문을 읽은 메모");
        let Outcome::Done(done) = crate::change::run(Some(&backups), change) else { panic!("성공해야 함") };
        assert_eq!(fs::read_to_string(&claude).unwrap(), "# 지시\n- 한국어로 답한다\n\n금요일에는 배포하지 않는다\n");
        assert_eq!(done.value, 4, "덧붙인 내용의 마지막 줄");
        assert!(!mem.join("deploy.md").exists(), "메모 삭제");
        assert_eq!(fs::read_to_string(mem.join(INDEX_FILE)).unwrap(), "# 색인\n- [다른](other.md)\n", "색인 줄도 삭제");
        let groups = backups.groups();
        assert_eq!((groups.len(), groups[0].records.len()), (1, 3), "CLAUDE.md·메모·색인이 동작 하나");

        // 메모를 지우지 않으면 CLAUDE.md만 바꾼다
        fs::write(mem.join("keep.md"), "남길 메모\n").unwrap();
        let change = promote(&mem.join("keep.md"), &claude, false).unwrap();
        assert_eq!(change.paths(), std::slice::from_ref(&claude));
        assert_eq!(change.reads(), [mem.join("keep.md")], "메모는 읽기만 하지만 편집 중 확인에 들어간다");
        crate::change::run_unrecorded(change).unwrap();
        assert!(mem.join("keep.md").is_file());
        assert!(fs::read_to_string(&claude).unwrap().ends_with("배포하지 않는다\n\n남길 메모\n"));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(backups.dir());
    }

    #[test]
    fn promote_failing_to_delete_the_memo_leaves_claude_md_too() {
        let dir = tmp("promote-fail");
        let (mem, claude) = (dir.join("mem"), dir.join("CLAUDE.md"));
        fs::create_dir_all(&mem).unwrap();
        // UTF-8이 아닌 색인은 고쳐 쓰지 않으므로, 메모를 지운 뒤 색인 줄 지우기에서 실패한다
        fs::write(mem.join(INDEX_FILE), b"- [x](x.md)\n\xff\n").unwrap();
        fs::write(mem.join("x.md"), "본문\n").unwrap();
        fs::write(&claude, "# 지시\n").unwrap();
        let backups = store("promote-fail");

        let change = promote(&mem.join("x.md"), &claude, true).unwrap();
        let before = files(&dir);
        let Outcome::RolledBack { .. } = crate::change::run(Some(&backups), change) else { panic!("실패하고 원래대로 돌아가야 함") };
        assert_eq!(files(&dir), before, "CLAUDE.md·메모·MEMORY.md가 직전 상태");
        assert!(backups.groups().is_empty(), "기록에 남지 않음");
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(backups.dir());
    }

    #[test]
    fn promote_refuses_an_empty_memo() {
        let dir = tmp("promote-empty");
        fs::write(dir.join("x.md"), "---\nname: x\n---\n\n").unwrap();
        let err = promote(&dir.join("x.md"), &dir.join("CLAUDE.md"), true).err().expect("빈 메모는 옮기지 않음");
        assert!(err.to_string().contains("비어"), "{err}");
        assert!(promote(&dir.join("없음.md"), &dir.join("CLAUDE.md"), true).is_err(), "없는 메모");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn changing_the_type_of_several_memos_is_one_operation() {
        let dir = tmp("retype");
        fs::write(dir.join("a.md"), "---\nname: a\ntype: user\n---\na\n").unwrap();
        fs::write(dir.join("b.md"), "---\nname: b\n---\nb\n").unwrap();
        let backups = store("retype");
        let change = type_change(&[dir.join("a.md"), dir.join("b.md")], MemType::Project);
        assert_eq!(change.op(), "종류를 project(으)로 (2개)");
        let Outcome::Done(_) = crate::change::run(Some(&backups), change) else { panic!("성공해야 함") };
        for name in ["a.md", "b.md"] {
            let t = automem::Topic::load(&dir.join(name));
            assert_eq!(t.mem_type(), Some(MemType::Project), "{name}");
        }
        assert_eq!(backups.groups().len(), 1, "동작 하나");
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(backups.dir());
    }

    #[test]
    fn one_memo_failing_to_change_type_leaves_every_memo_as_it_was() {
        let dir = tmp("retype-fail");
        fs::write(dir.join("a.md"), "---\nname: a\ntype: user\n---\na\n").unwrap();
        fs::write(dir.join("b.md"), b"---\nname: b\n---\n\xff\n").unwrap();
        let before = files(&dir);
        let change = type_change(&[dir.join("a.md"), dir.join("b.md"), dir.join("c.md")], MemType::Project);
        let err = run_unrecorded(change).expect_err("UTF-8이 아닌 메모에서 실패");
        assert!(err.to_string().contains("b.md"), "어느 메모인지: {err}");
        assert_eq!(files(&dir), before, "모두 원래 종류");

        // 그사이 없어진 메모는 새로 만들지 않고 실패한다
        let err = run_unrecorded(type_change(&[dir.join("a.md"), dir.join("c.md")], MemType::Project)).expect_err("없는 메모");
        assert!(err.to_string().contains("c.md"), "{err}");
        assert_eq!(files(&dir), before);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn merging_an_index_adds_only_new_lines_in_one_write() {
        let dir = tmp("merge");
        fs::write(dir.join(INDEX_FILE), "# 색인\n- [엑스](x.md)\n").unwrap();
        let incoming = "# 다른 색인\n- [엑스](./x.md)\n- [에이](a.md) · [비](b.md)\n- [비 다시](b.md)\n\n```\n- [예](e.md)\n```\n- [씨](c.md)\n";
        let plan = plan_merge_index(&dir, incoming).unwrap();
        assert_eq!(fs::read_to_string(dir.join(INDEX_FILE)).unwrap(), "# 색인\n- [엑스](x.md)\n", "계획만으로는 아무것도 바뀌지 않음");
        assert_eq!(plan.paths(), [dir.join(INDEX_FILE)]);
        assert_eq!(plan.summary(), "색인 병합");
        plan_matches_apply(&dir, &plan);
        assert_eq!(
            fs::read_to_string(dir.join(INDEX_FILE)).unwrap(),
            "# 색인\n- [엑스](x.md)\n- [에이](a.md) · [비](b.md)\n- [씨](c.md)\n",
            "있던 링크·같은 대상의 두 번째 줄·코드 블록 안 예시는 건너뛰고 새 줄만 한 번에"
        );

        let again = plan_merge_index(&dir, incoming).unwrap();
        assert!(again.paths().is_empty(), "다시 병합하면 덧붙일 줄이 없음: {:?}", again.paths());
        plan_matches_apply(&dir, &again);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn merging_skips_links_that_differ_only_in_case_where_names_ignore_case() {
        let dir = tmp("merge-case");
        fs::write(dir.join(INDEX_FILE), "- [배포](Deploy.MD)\n").unwrap();
        run(plan_merge_index(&dir, "- [deploy](deploy.md)\n- [새](new.md)\n").unwrap()).unwrap();
        let expected = if CASE_INSENSITIVE {
            "- [배포](Deploy.MD)\n- [새](new.md)\n"
        } else {
            "- [배포](Deploy.MD)\n- [deploy](deploy.md)\n- [새](new.md)\n"
        };
        assert_eq!(fs::read_to_string(dir.join(INDEX_FILE)).unwrap(), expected, "대소문자 규칙은 OS를 따름");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn index_line_comes_from_frontmatter_name_and_description() {
        let topic = |file: &str, text: &str| Topic::from_text(Path::new(file), text);
        assert_eq!(index_line_of(&topic("deploy.md", "---\nname: 배포\ndescription: 금요일 금지\n---\n본문")), "- [배포](deploy.md) — 금요일 금지");
        assert_eq!(index_line_of(&topic("deploy.md", "---\nname: 배포\n---\n본문")), "- [배포](deploy.md)", "설명이 없으면 제목만");
        assert_eq!(index_line_of(&topic("my note.md", "frontmatter 없음")), "- [my note](<my note.md>)", "이름이 없으면 파일 이름에서 .md를 뺀 것");
    }

    #[test]
    fn moving_memos_carries_their_index_lines_and_touches_each_file_once() {
        let tmp = tmp("move");
        let (a, b) = (tmp.join("a"), tmp.join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::write(a.join(INDEX_FILE), "# 색인\n- [엑스](x.md) — 설명\n- [와이](y.md)\n- [지](z.md)\n").unwrap();
        fs::write(a.join("x.md"), "---\nname: x\n---\nbody").unwrap();
        fs::write(a.join("y.md"), "y").unwrap();
        fs::write(a.join("n.md"), "---\nname: 새 메모\ndescription: 색인에 없던 메모\n---\n").unwrap();

        let plan = plan_move(&[a.join("x.md"), a.join("y.md"), a.join("n.md"), a.join("x.md")], &b);
        assert_eq!(plan.summary(), "메모 3개 옮기기");
        let done = plan_matches_apply(&tmp, &plan);
        assert_eq!(done, Done::default());
        assert_eq!(fs::read_to_string(b.join("x.md")).unwrap(), "---\nname: x\n---\nbody", "내용 그대로");
        assert_eq!(fs::read_to_string(a.join(INDEX_FILE)).unwrap(), "# 색인\n- [지](z.md)\n");
        assert_eq!(
            fs::read_to_string(b.join(INDEX_FILE)).unwrap(),
            "- [엑스](x.md) — 설명\n- [와이](y.md)\n- [새 메모](n.md) — 색인에 없던 메모\n",
            "원래 색인 줄을 가져가고, 없으면 frontmatter로 만든다"
        );
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn moving_skips_memos_whose_name_is_taken_in_the_target() {
        let tmp = tmp("move-taken");
        let (a, b) = (tmp.join("a"), tmp.join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join(INDEX_FILE), "- [디](deploy.md)\n").unwrap();
        fs::write(a.join("deploy.md"), "a의 배포").unwrap();
        fs::write(b.join("Deploy.md"), "b의 배포").unwrap();

        let plan = plan_move(&[a.join("deploy.md")], &b);
        let before = files(&tmp);
        let done = plan_matches_apply(&tmp, &plan);
        if CASE_INSENSITIVE {
            assert!(plan.paths().is_empty(), "대소문자만 다른 이름도 같은 메모: 아무것도 바꾸지 않음");
            assert_eq!(done.skipped, [a.join("deploy.md")], "건너뛴 메모로 알림");
            assert_eq!(files(&tmp), before);
        } else {
            assert_eq!(done, Done::default());
            assert_eq!(fs::read_to_string(b.join("deploy.md")).unwrap(), "a의 배포", "Linux에서는 다른 이름");
        }
        assert!(plan_move(&[a.join("x.md")], &a).paths().is_empty(), "같은 폴더로는 옮기지 않음");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn moving_and_archiving_skip_taken_names_and_handle_the_rest() {
        let tmp = tmp("skip-rest");
        let (a, c, b, store) = (tmp.join("a"), tmp.join("c"), tmp.join("b"), tmp.join("store"));
        for d in [&a, &c, &b, &store] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(a.join(INDEX_FILE), "- [디](deploy.md)\n- [엑스](x.md)\n- [와이](y.md)\n").unwrap();
        for n in ["deploy.md", "x.md", "y.md"] {
            fs::write(a.join(n), n).unwrap();
        }
        fs::write(c.join("x.md"), "c의 x").unwrap();
        fs::write(b.join("deploy.md"), "b의 배포").unwrap();
        fs::write(store.join("y.md"), "보관한 y").unwrap();

        // 대상에 같은 이름이 있는 메모, 같은 이름을 앞서 옮기는 다른 폴더의 메모는 건너뛴다
        let plan = plan_move(&[a.join("deploy.md"), a.join("x.md"), c.join("x.md")], &b);
        assert_eq!(plan.summary(), "메모 옮기기");
        assert_eq!(plan.skipped(), [a.join("deploy.md"), c.join("x.md")]);
        let done = plan_matches_apply(&tmp, &plan);
        assert_eq!(done.skipped, [a.join("deploy.md"), c.join("x.md")], "건너뛴 메모가 결과에 나옴");
        assert_eq!(fs::read_to_string(b.join("x.md")).unwrap(), "x.md", "나머지는 옮김");
        assert_eq!(fs::read_to_string(b.join("deploy.md")).unwrap(), "b의 배포", "대상의 같은 이름은 그대로");
        assert_eq!(fs::read_to_string(a.join(INDEX_FILE)).unwrap(), "- [디](deploy.md)\n- [와이](y.md)\n");

        let plan = plan_archive(&[a.join("deploy.md"), a.join("y.md")], &store);
        assert_eq!(plan.summary(), "메모 보관");
        let done = plan_matches_apply(&tmp, &plan);
        assert_eq!(done.skipped, [a.join("y.md")], "보관함에 같은 이름이 있는 메모는 건너뜀");
        assert_eq!(fs::read_to_string(store.join("y.md")).unwrap(), "보관한 y");
        assert!(store.join("deploy.md").is_file() && a.join("y.md").is_file());
        assert_eq!(fs::read_to_string(a.join(INDEX_FILE)).unwrap(), "- [와이](y.md)\n");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn a_failed_index_update_puts_the_moved_memo_back() {
        let tmp = tmp("move-fail");
        let (a, b) = (tmp.join("a"), tmp.join("b"));
        fs::create_dir_all(&a).unwrap();
        // 대상 색인 자리에 폴더가 있어 MEMORY.md를 쓸 수 없는 상황
        fs::create_dir_all(b.join(INDEX_FILE)).unwrap();
        fs::write(a.join(INDEX_FILE), "- [x](x.md)\n").unwrap();
        fs::write(a.join("x.md"), "메모").unwrap();
        fails_and_changes_nothing(&tmp, plan_move(&[a.join("x.md")], &b));
        assert!(a.join("x.md").is_file() && !b.join("x.md").exists(), "메모는 제자리로");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn a_memo_that_fails_to_move_leaves_every_memo_and_both_indexes_as_they_were() {
        let tmp = tmp("move-fail-many");
        let (a, b) = (tmp.join("a"), tmp.join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join(INDEX_FILE), "- [엑스](x.md)\n- [와이](y.md)\n").unwrap();
        fs::write(b.join(INDEX_FILE), "# 대상\n").unwrap();
        fs::write(a.join("x.md"), "x").unwrap();
        fs::write(a.join("y.md"), "y").unwrap();
        let plan = plan_move(&[a.join("x.md"), a.join("y.md")], &b);
        // 계획 뒤에 대상에 같은 이름이 생겼다: x는 옮긴 뒤 y에서 실패
        fs::write(b.join("y.md"), "그사이 생긴 y").unwrap();
        let err = fails_and_changes_nothing(&tmp, plan);
        assert!(err.to_string().contains("y.md"), "{err}");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn archiving_memos_keeps_their_index_lines_beside_them() {
        let tmp = tmp("archive");
        let (mem, store) = (tmp.join("mem"), tmp.join("store"));
        fs::create_dir_all(&mem).unwrap();
        fs::write(mem.join(INDEX_FILE), "# 색인\n- [옛 메모](old.md) — 설명\n- [다른](b.md) · [엑스](x.md)\n").unwrap();
        for n in ["old.md", "x.md", "loose.md", "b.md"] {
            fs::write(mem.join(n), n).unwrap();
        }

        let plan = plan_archive(&[mem.join("old.md"), mem.join("x.md"), mem.join("loose.md")], &store);
        assert_eq!(plan.summary(), "메모 3개 보관");
        assert!(!plan.paths().contains(&store.join("loose.md.index")), "색인 줄이 없던 메모는 옆 파일을 만들지 않음");
        assert_eq!(plan_matches_apply(&tmp, &plan), Done::default());
        assert_eq!(fs::read_to_string(mem.join(INDEX_FILE)).unwrap(), "# 색인\n- [다른](b.md) · 엑스\n");
        let lines: Vec<_> = crate::archive::list(&store).into_iter().map(|a| (a.file_name, a.index_line)).collect();
        assert_eq!(
            lines,
            [
                ("loose.md".to_string(), None),
                ("old.md".to_string(), Some("- [옛 메모](old.md) — 설명".to_string())),
                ("x.md".to_string(), Some("- [엑스](x.md)".to_string())),
            ],
            "다른 링크가 섞인 줄은 이 메모의 링크만 보관"
        );
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn archiving_a_memo_whose_name_is_in_the_store_changes_nothing() {
        let tmp = tmp("archive-taken");
        let (mem, store) = (tmp.join("mem"), tmp.join("store"));
        fs::create_dir_all(&mem).unwrap();
        fs::create_dir_all(&store).unwrap();
        fs::write(mem.join(INDEX_FILE), "- [디](deploy.md)\n").unwrap();
        fs::write(mem.join("deploy.md"), "새 배포").unwrap();
        fs::write(store.join("Deploy.md"), "보관한 배포").unwrap();

        let plan = plan_archive(&[mem.join("deploy.md")], &store);
        let before = files(&tmp);
        let done = plan_matches_apply(&tmp, &plan);
        if CASE_INSENSITIVE {
            assert!(plan.paths().is_empty(), "{:?}", plan.paths());
            assert_eq!(done.skipped, [mem.join("deploy.md")], "같은 이름이라 건너뛰었다고 알림");
            assert_eq!(files(&tmp), before, "아무것도 바꾸지 않음");
        } else {
            assert_eq!(done, Done::default(), "Linux에서는 다른 이름");
        }
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn a_failed_archive_puts_every_memo_back() {
        let tmp = tmp("archive-fail");
        let (mem, store) = (tmp.join("mem"), tmp.join("store"));
        fs::create_dir_all(&mem).unwrap();
        fs::write(mem.join(INDEX_FILE), "- [엑스](x.md)\n- [와이](y.md)\n").unwrap();
        fs::write(mem.join("x.md"), "x").unwrap();
        fs::write(mem.join("y.md"), "y").unwrap();
        let plan = plan_archive(&[mem.join("x.md"), mem.join("y.md")], &store);
        // y의 옆 파일 자리에 폴더가 생겨 쓸 수 없다: x를 보관한 뒤라도 모두 처음 상태로
        fs::create_dir_all(crate::archive::sidecar(&store.join("y.md"))).unwrap();
        fails_and_changes_nothing(&tmp, plan);
        assert!(mem.join("x.md").is_file() && !store.join("x.md").exists());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn a_failed_archive_into_a_new_store_leaves_no_store_folder_and_keeps_the_memo_time() {
        let tmp = tmp("archive-fail-new");
        let (mem, store) = (tmp.join("mem"), tmp.join("archive/store"));
        fs::create_dir_all(&mem).unwrap();
        // UTF-8이 아닌 색인은 고쳐 쓰지 않으므로, 메모를 보관함으로 옮긴 뒤 색인 줄 끊기에서 실패한다
        fs::write(mem.join(INDEX_FILE), b"- [x](x.md)\n\xff\n").unwrap();
        fs::write(mem.join("x.md"), "x").unwrap();
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
        fs::OpenOptions::new().write(true).open(mem.join("x.md")).unwrap().set_modified(old).unwrap();

        fails_and_changes_nothing(&tmp, plan_archive(&[mem.join("x.md")], &store));
        assert!(!tmp.join("archive").exists(), "이 동작이 만든 보관함 폴더는 남지 않는다");
        assert_eq!(fs::metadata(mem.join("x.md")).unwrap().modified().unwrap(), old, "메모의 수정 시각이 그대로");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn archive_and_restore_roundtrip() {
        let tmp = tmp("restore");
        let (mem, store) = (tmp.join("mem"), tmp.join("store"));
        fs::create_dir_all(&mem).unwrap();
        fs::write(mem.join(INDEX_FILE), "# 색인\n- [옛 메모](old.md) — 설명\n- [다른](b.md)\n").unwrap();
        fs::write(mem.join("old.md"), "---\nname: old\n---\nbody\n").unwrap();
        fs::write(mem.join("loose.md"), "---\nname: 느슨한 메모\ndescription: 색인에 없던 메모\n---\n").unwrap();
        run(plan_archive(&[mem.join("old.md"), mem.join("loose.md")], &store)).unwrap();
        assert_eq!(fs::read_to_string(mem.join(INDEX_FILE)).unwrap(), "# 색인\n- [다른](b.md)\n");

        for a in crate::archive::list(&store).into_iter().rev() {
            let plan = plan_restore(&a, &mem).unwrap();
            assert_eq!(plan.summary(), "보관한 메모 되돌리기");
            plan_matches_apply(&tmp, &plan);
        }
        assert_eq!(fs::read_to_string(mem.join("old.md")).unwrap(), "---\nname: old\n---\nbody\n", "내용 그대로");
        assert_eq!(
            fs::read_to_string(mem.join(INDEX_FILE)).unwrap(),
            "# 색인\n- [다른](b.md)\n- [옛 메모](old.md) — 설명\n- [느슨한 메모](loose.md) — 색인에 없던 메모\n",
            "보관한 색인 줄을 되살리고, 없으면 frontmatter로 만든다"
        );
        assert!(crate::archive::list(&store).is_empty());
        assert!(files(&store).is_empty(), "옆 파일도 남지 않음");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn restoring_over_a_memo_with_the_same_name_stops_at_planning() {
        let tmp = tmp("restore-taken");
        let (mem, store) = (tmp.join("mem"), tmp.join("store"));
        fs::create_dir_all(&mem).unwrap();
        fs::write(mem.join(INDEX_FILE), "- [디](deploy.md)\n").unwrap();
        fs::write(mem.join("deploy.md"), "옛 배포").unwrap();
        run(plan_archive(&[mem.join("deploy.md")], &store)).unwrap();
        fs::write(mem.join("Deploy.md"), "새 배포").unwrap();

        let a = crate::archive::list(&store).remove(0);
        let before = files(&tmp);
        let plan = plan_restore(&a, &mem);
        assert_eq!(files(&tmp), before, "계획만으로는 아무것도 바뀌지 않음");
        if CASE_INSENSITIVE {
            assert_eq!(plan.unwrap_err().kind(), io::ErrorKind::AlreadyExists, "대소문자만 다른 이름도 같은 메모");
        } else {
            plan_matches_apply(&tmp, &plan.unwrap());
            assert_eq!(fs::read_to_string(mem.join("deploy.md")).unwrap(), "옛 배포", "Linux에서는 다른 이름");
        }
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn uppercase_md_is_listed_and_failed_restore_rolls_back() {
        let tmp = tmp("restore-fail");
        let (mem, store) = (tmp.join("mem"), tmp.join("store"));
        fs::create_dir_all(&mem).unwrap();
        fs::write(mem.join(INDEX_FILE), "- [d](Deploy.MD)\n").unwrap();
        fs::write(mem.join("Deploy.MD"), "배포").unwrap();
        run(plan_archive(&[mem.join("Deploy.MD")], &store)).unwrap();
        let items = crate::archive::list(&store);
        assert_eq!(items.len(), 1, "대문자 확장자도 보관함에 보인다");

        // 되살릴 때 색인을 쓸 수 없으면 메모와 옆 파일은 보관함에 그대로 남는다
        fs::remove_file(mem.join(INDEX_FILE)).unwrap();
        fs::create_dir_all(mem.join(INDEX_FILE)).unwrap();
        fails_and_changes_nothing(&tmp, plan_restore(&items[0], &mem).unwrap());
        assert!(store.join("Deploy.MD").is_file() && !mem.join("Deploy.MD").exists());
        assert_eq!(crate::archive::list(&store).len(), 1);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn operations_use_the_index_file_the_folder_already_has() {
        // Windows·macOS에서는 이미 있는 `memory.md`가 색인이므로 그 파일을 읽고 쓴다. Linux에서는 일반 메모라 `MEMORY.md`를 쓴다.
        let tmp = tmp("lower-index");
        let (a, b, store) = (tmp.join("a"), tmp.join("b"), tmp.join("store"));
        for d in [&a, &b] {
            fs::create_dir_all(d).unwrap();
            fs::write(d.join("memory.md"), "# 색인\n").unwrap();
        }
        let index = |d: &Path| d.join(if CASE_INSENSITIVE { "memory.md" } else { INDEX_FILE });
        assert_eq!(index_file(&a), index(&a));

        let append = plan_append_index(&a, &["- [엑스](x.md)".to_string()]);
        assert_eq!(append.paths(), [index(&a)]);
        plan_matches_apply(&tmp, &append);
        let merge = plan_merge_index(&a, "- [와이](y.md)\n- [지](z.md)\n").unwrap();
        assert_eq!(merge.paths(), [index(&a)]);
        plan_matches_apply(&tmp, &merge);
        for n in ["x.md", "y.md", "z.md"] {
            fs::write(a.join(n), n).unwrap();
        }
        let delete = plan_delete(&[a.join("z.md")]);
        assert_eq!(delete.paths(), [a.join("z.md"), index(&a)]);
        plan_matches_apply(&tmp, &delete);
        let moving = plan_move(&[a.join("y.md")], &b);
        assert!(moving.paths().contains(&index(&a)) && moving.paths().contains(&index(&b)), "{:?}", moving.paths());
        plan_matches_apply(&tmp, &moving);
        let archive = plan_archive(&[a.join("x.md")], &store);
        assert!(archive.paths().contains(&index(&a)), "{:?}", archive.paths());
        plan_matches_apply(&tmp, &archive);
        let restore = plan_restore(&crate::archive::list(&store).remove(0), &b).unwrap();
        assert!(restore.paths().contains(&index(&b)), "{:?}", restore.paths());
        plan_matches_apply(&tmp, &restore);

        let head = if CASE_INSENSITIVE { "# 색인\n" } else { "" };
        assert_eq!(fs::read_to_string(index(&a)).unwrap(), head);
        assert_eq!(fs::read_to_string(index(&b)).unwrap(), format!("{head}- [와이](y.md)\n- [엑스](x.md)\n"));
        let names = |d: &Path| {
            let mut v: Vec<String> = fs::read_dir(d).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            v.sort();
            v
        };
        if CASE_INSENSITIVE {
            assert_eq!(names(&a), ["memory.md"], "MEMORY.md를 따로 만들지 않고 이름도 바꾸지 않음");
            assert_eq!(names(&b), ["memory.md", "x.md", "y.md"]);
        } else {
            assert_eq!(names(&a), ["MEMORY.md", "memory.md"]);
            assert_eq!(names(&b), ["MEMORY.md", "memory.md", "x.md", "y.md"]);
            assert_eq!(fs::read_to_string(a.join("memory.md")).unwrap(), "# 색인\n", "Linux에서는 일반 메모라 그대로");
        }
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn purging_an_archived_memo_removes_it_and_its_index_line_file() {
        let tmp = tmp("purge");
        let (mem, store) = (tmp.join("mem"), tmp.join("store"));
        fs::create_dir_all(&mem).unwrap();
        fs::write(mem.join(INDEX_FILE), "- [엑스](x.md)\n").unwrap();
        fs::write(mem.join("x.md"), "x").unwrap();
        fs::write(mem.join("y.md"), "y").unwrap();
        run(plan_archive(&[mem.join("x.md"), mem.join("y.md")], &store)).unwrap();

        for a in crate::archive::list(&store) {
            let plan = plan_purge(&a);
            assert_eq!(plan.summary(), "보관한 메모 영구 삭제");
            plan_matches_apply(&tmp, &plan);
        }
        assert!(files(&store).is_empty());
        let _ = fs::remove_dir_all(&tmp);
    }
}
