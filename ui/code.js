// 코드 보기 항목: 프로젝트의 코드를 읽는다(고치지는 않는다). 왼쪽에 프로젝트 나무, 오른쪽에 코드.
//
// Claude 세션이 작업한 내용을 편집기를 따로 띄우지 않고 그 자리에서 살펴보려는 것이다:
// - 문법 강조(code-lex.js), 줄 번호, 바뀐 줄 표시(git 기준: 더한 줄·고친 줄·지운 자리)
// - 바뀐 파일 모아 보기: 고친 파일·추가한 파일·삭제한 파일로 나눠 보이고, 파일을 열면 한 화면에서 차이(diff)로 보인다
//   (지운 줄은 빨강, 더한 줄은 초록. [차이] 단추·F8로 코드 그대로 보기와 오간다)
// - 정의로 가기(Ctrl+클릭, F12), 구현으로 가기(Ctrl+Alt+B), 쓰는 곳 찾기(Alt+F7), 뒤로·앞으로(Alt+←/→, 마우스의 뒤로·앞으로 단추)
// - 파일 찾기(Ctrl+P), 기호 찾기(Ctrl+T), 이 파일의 구조(Ctrl+F12), 줄로 가기(Ctrl+G)
// - 이 파일에서 찾기(Ctrl+F), 프로젝트 전체에서 찾기(Ctrl+Shift+F)
// - 파일이 바뀌면 스스로 다시 읽는다(보던 자리는 지킨다).
// - 위쪽의 글꼴 칸에서 코드의 글꼴과 글자 크기를 앱의 글꼴과 따로 정한다(Ctrl+휠, Ctrl+더하기/빼기/0).
//
// 정의와 쓰는 곳은 언어 서버 없이 글자의 모양으로 찾는다(앱의 code.rs). 정의로 가기는 받는 쪽의 자료형을 선언·필드·반환형에서
// 따라가 그 자료형의 것을 고른다(code-nav.js). 자료형을 알 수 없을 때만 이름이 같은 정의를 가까운 순서로 늘어놓아 고르게 한다.
// 파일 내용은 신뢰할 수 없는 입력이다: 글자는 모두 textContent로만 넣는다.

import { tokenize, langOf, fileBadge, LANG_NAMES, wordPattern } from './code-lex.js';
import { createNav } from './code-nav.js';

let api = null; // { invoke, make, setStatus, showMenu, baseName, toClaude(item, text, ev), openRust(item, root), openJava(item, root) }

export function initCode(given) {
  api = given;
}

const CHUNK = 150;              // 한 덩이의 줄 수(덩이는 화면 가까이 왔을 때 강조해 그린다)
const MAX_HIGHLIGHT_LINES = 40000; // 이보다 긴 파일은 강조하지 않는다
const MAX_TABS = 14;            // 열어 두는 파일 수(넘으면 가장 오래 안 본 것을 닫는다)
const MAX_HISTORY = 60;         // 뒤로 가기 기록 수
const MAX_PICK = 80;            // 고르기 창에 보이는 줄 수
const MAX_FIND = 5000;          // 이 파일에서 찾기가 세는 자리 수
const MAX_MARK_LINE = 5000;     // 이보다 긴 줄에는 찾은 곳·같은 이름 표시를 걸지 않는다(지금 자리 하나만 표시)
const MAX_FILE_HUNKS = 12;      // 바뀐 곳 목록에서 파일 하나에 처음 보이는 수(더 있으면 "더 보기")
const DIFF_CONTEXT = 3;         // 차이 보기에서 바뀐 곳의 앞뒤로 보이는 바뀌지 않은 줄 수(나머지는 접는다)
const DIFF_FOLD_MIN = 4;        // 바뀌지 않은 줄이 이만큼 이어져야 접는다
const MAX_DIFF_ROWS = 20000;    // 차이 보기에 그리는 줄 수(넘으면 앞부분만)
const MAX_DIFF_DRESSED = 4000;  // 차이 보기에서 문법 강조까지 하는 줄 수(넘는 줄은 글자만)
/** 바뀐 파일의 종류: 고친 파일(mod), 추가한 파일(new), 삭제한 파일(gone). 목록의 차례이기도 하다. */
const CHANGE_KINDS = ['mod', 'new', 'gone'];
const CHANGE_NAMES = { mod: '수정한 파일', new: '추가한 파일', gone: '삭제한 파일' };
const WATCH_MS = 2000;          // 보고 있는 파일이 바뀌었는지 살피는 간격
const INDEX_MS = 30000;         // 색인을 파일들과 다시 맞춰 보는 가장 짧은 간격(바뀐 것이 보이면 바로 맞춘다)
const GIT_MS = 6000;            // 바뀐 파일(git)과 나무를 다시 읽는 간격
const KIND_ICONS = {
  function: 'ƒ', method: 'ƒ', constructor: 'ƒ', class: 'C', interface: 'I', enum: 'E', struct: 'S', trait: 'T', type: 'T', module: 'M',
  constant: 'c', variable: 'v', field: 'f', variant: 'e', macro: '!', id: '#', selector: '.', heading: '§', section: '§',
};
const KIND_NAMES = {
  function: '함수', method: '메서드', constructor: '생성자', class: '클래스', interface: '인터페이스', enum: '열거형', struct: '구조체', trait: '트레이트',
  type: '타입', module: '모듈', constant: '상수', variable: '변수', field: '필드', variant: '열거형 멤버', macro: '매크로', id: 'id', selector: '선택자',
  heading: '제목', section: '섹션',
};
const ROLE_NAMES = { def: '정의', use: '사용처', comment: '주석 안', string: '문자열 안', text: '찾은 곳' };

// 코드의 글꼴: 앱의 글꼴(설정 → 모양)과 따로 정한다. 이 컴퓨터에 기억하고 모든 코드 보기 항목이 함께 쓴다.
const FONT_KEY = 'cypher.code.font';
const FONT_SIZE = 13, FONT_MIN = 9, FONT_MAX = 28;
const CODE_FONTS = ['Cascadia Mono', 'Cascadia Code', 'D2Coding', 'Consolas', 'JetBrains Mono', 'Fira Code', '나눔고딕코딩', '굴림체', 'Lucida Console', 'Courier New'];
let codeFont = { family: '', size: FONT_SIZE };
try {
  const stored = JSON.parse(localStorage.getItem(FONT_KEY) || '{}');
  if (typeof stored?.family === 'string') codeFont.family = stored.family.slice(0, 80);
  if (Number.isFinite(stored?.size)) codeFont.size = Math.min(FONT_MAX, Math.max(FONT_MIN, Math.round(stored.size)));
} catch { /* 깨진 기록은 버린다 */ }
const fontViews = new Set(); // 글꼴이 바뀌면 다시 맞출 코드 보기 화면들(그 화면의 적용 함수)
// CSS에 적을 글꼴 이름. 식별자 꼴일 때만 그대로 적고 나머지는 따옴표로 감싼다(숫자로 시작하는 이름은 그대로 적으면 무효가 된다).
const quotedFont = (name) => (/^[A-Za-z_][\w-]*$/.test(name) ? name : `"${name.replace(/["\\]/g, '')}"`);
/**
 * 이 컴퓨터에 그 글꼴이 있는지. 같은 글을 "그 글꼴, 기본 글꼴"과 "기본 글꼴"로 재서 너비가 다르면 그 글꼴이 쓰인 것이다
 * (브라우저의 글꼴 확인 기능은 없는 글꼴에도 참을 돌려주는 경우가 있다). 알아볼 수 없으면 있는 것으로 친다.
 */
let fontProbe = null;
function hasFont(name) {
  try {
    fontProbe ??= document.createElement('canvas').getContext('2d');
    const sample = 'mmmmmmmmmmlliWW@#0123456789 한글 가나다';
    const width = (family) => { fontProbe.font = `40px ${family}`; return fontProbe.measureText(sample).width; };
    return ['monospace', 'serif', 'sans-serif'].some((base) => width(`${quotedFont(name)}, ${base}`) !== width(base));
  } catch {
    return true;
  }
}
/** 코드의 글꼴을 바꾸고 기억한다. 열려 있는 모든 코드 보기에 바로 적용한다. */
function setCodeFont(change) {
  codeFont = { ...codeFont, ...change };
  codeFont.family = String(codeFont.family || '').trim().slice(0, 80);
  codeFont.size = Math.min(FONT_MAX, Math.max(FONT_MIN, Math.round(Number(codeFont.size) || FONT_SIZE)));
  try { localStorage.setItem(FONT_KEY, JSON.stringify(codeFont)); } catch { /* 저장 공간 문제는 무시 */ }
  for (const apply of fontViews) apply();
}
/**
 * 다른 코드 화면(Rust 프로젝트)도 같은 글꼴을 쓴다: 지금 글꼴의 CSS 값을 apply({ family, size })로 바로 한 번, 바뀔 때마다 다시 알린다.
 * family는 CSS에 그대로 적을 글꼴 목록이다. 그만 들을 때 부를 함수를 돌려준다.
 */
export function watchCodeFont(apply) {
  const run = () => apply({ family: codeFont.family ? `${quotedFont(codeFont.family)}, var(--mono-font)` : 'var(--mono-font)', size: codeFont.size });
  run();
  fontViews.add(run);
  return () => fontViews.delete(run);
}
/** 코드의 글꼴 크기를 한 단계 바꾼다(Ctrl+휠 등). 모든 코드 화면에 함께 적용한다. */
export const stepCodeFont = (delta) => setCodeFont({ size: codeFont.size + delta });

// 강조 표시(찾은 곳, 같은 이름, 정의로 갈 수 있는 이름)는 화면의 글자를 고치지 않고 브라우저의 강조 기능으로 칠한다.
// 코드 항목이 여럿이면 모두의 것을 모아 한 번에 등록한다.
const painted = new Map(); // 화면(view) → { hit: Range[], cur: Range[], same: Range[], link: Range[] }
function paint() {
  const registry = globalThis.CSS?.highlights;
  if (!registry || typeof Highlight === 'undefined') return;
  for (const kind of ['hit', 'cur', 'same', 'link']) {
    const all = [...painted.values()].flatMap((marks) => marks[kind] || []);
    if (all.length) registry.set(`code-${kind}`, new Highlight(...all)); else registry.delete(`code-${kind}`);
  }
}

/** 경로를 견줄 수 있는 한 가지 모양으로: 구분자는 역슬래시, 겹친 구분자는 하나로(맨 앞의 `\\서버`는 그대로). */
const norm = (path) => String(path).replace(/\//g, '\\').replace(/(?<!^)\\{2,}/g, '\\');
const slash = (path) => String(path).replace(/\\/g, '/');
const lower = (path) => norm(path).toLowerCase();
const dirOf = (path) => { const at = norm(path).lastIndexOf('\\'); return at < 0 ? '' : norm(path).slice(0, at); };
const nameOf = (path) => norm(path).split('\\').pop();
/** 탭마다 보일 이름: 파일 이름. 이름이 같은 파일이 여럿이면 서로 달라질 때까지 위 폴더를 붙인다. Rust·Java 프로젝트도 쓴다. */
export function tabNames(paths) {
  const parts = paths.map((path) => norm(path).split('\\'));
  const shown = (at, depth) => parts[at].slice(-depth).join('/');
  return parts.map((own, at) => {
    let depth = 1;
    while (depth < own.length && parts.some((_, i) => i !== at && shown(i, depth).toLowerCase() === shown(at, depth).toLowerCase())) depth += 1;
    return shown(at, depth);
  });
}

/** 적은 글이 이름과 얼마나 잘 맞는지(작을수록 잘 맞는다. 맞지 않으면 -1): 똑같음 → 앞부분 → 낱말 머리글자 → 안에 들어 있음 → 글자가 차례로. */
function matchRank(query, name) {
  const q = query.toLowerCase(), n = name.toLowerCase();
  if (!q) return 9;
  if (q === n) return 0;
  if (n.startsWith(q)) return 1;
  const heads = [...name].filter((ch, i) => i === 0 || /[A-Z]/.test(ch) || /[_\-. ]/.test(name[i - 1])).join('').toLowerCase();
  if (heads.startsWith(q)) return 2;
  if (n.includes(q)) return 3;
  let at = 0;
  for (const ch of n) if (ch === q[at]) at += 1;
  return at === q.length ? 4 : -1;
}

export function createCode(item, host, saved = {}, onChange = () => {}) {
  const { invoke, make, setStatus, showMenu } = api;
  let root = norm(saved.root || item.cwd || '');
  let disposed = false, shown = false;
  /** 열어 둔 파일들: { path, lines, tokens, lang, modified, top(보던 맨 윗줄), outline, marks(바뀐 줄), usedAt, missing } */
  let tabs = [];
  let current = null;
  let caret = null;               // 마지막으로 누른 자리 { line, col, word, from, to }
  const expanded = new Set((Array.isArray(saved.expanded) ? saved.expanded : []).map(lower));
  const listed = new Map();       // 폴더(소문자 경로) → 그 안의 항목들
  let git = { root: '', branch: '', files: new Map() }; // 바뀐 파일: 소문자 전체 경로 → { status, untracked, rel }
  /** 바뀐 곳(git 기준): 소문자 전체 경로 → { path, deleted, hunks: [{ line, added, removed, old, old_cut, text }] }. `stamp`는 달라졌는지 견줄 값. */
  let diffs = { stamp: '', files: new Map(), cut: false };
  let peek = null;                // 보고 있는 바뀐 곳 { path, line }(이전 내용 창과 목록의 표시)
  const allHunks = new Set();     // 바뀐 곳 목록에서 "더 보기"를 누른 파일(소문자 경로)
  const touched = new Map();      // Claude 세션이 이번에 쓴 파일: 소문자 전체 경로 → 쓴 때
  let changedOnly = !!saved.changedOnly;
  /** 바뀐 파일을 차이(diff)로 볼지. [바뀐 파일] 보기를 켜면 함께 켜지고, [차이] 단추·F8로 따로 켜고 끈다. */
  let diffOn = typeof saved.diff === 'boolean' ? saved.diff : changedOnly;
  let diffModel = null;           // 지금 그려 둔 차이의 줄들(접힌 곳을 펼 때 쓴다)
  let back = [], forward = [];
  let fileList = null;            // 프로젝트의 파일 목록(파일 찾기용). 필요할 때 읽는다.
  let filesStale = false;         // 파일이 생기거나 없어졌을 수 있다(목록을 다음에 쓸 때 다시 읽는다)
  let filesLoading = null;        // 목록을 읽고 있는 중이면 그 약속
  let panel = null;               // 아래 결과 창에 보이는 것 { title, hits, truncated, query? }
  let sideWidth = Math.min(600, Math.max(140, Number(saved.side) || 250));
  let findOpen = false, findHits = [], findAt = 0;
  let restUntil = 0;              // 바뀌었는지 살피는 주기적인 확인을 이때까지 쉰다(check)
  let lastScroll = 0;             // 마지막으로 보던 스크롤 자리(숨기면 브라우저가 맨 위로 되돌린다)
  let heldScroll = null;          // 화면 배치를 다시 짓는 동안 지켜 둔 스크롤 자리(창을 떼었다 붙이면 맨 위로 돌아간다)
  let focusedPath = '';           // 나무에서 키보드로 고른 줄(나무를 다시 그려도 지킨다)
  /** 색인: 프로젝트의 파일마다 정의와 낱말을 적어 둔 것(앱이 디스크에 두고, 다시 켜도 그대로 쓴다). 정의로 가기·쓰는 곳·기호 찾기가 이것으로 금방 답한다. */
  let indexRoot = '';             // 색인을 열어 둔 폴더(닫을 때 쓴다)
  let indexing = null;            // 색인을 만들거나 맞추는 중이면 그 일(끝나면 null)
  let indexInfo = null;           // 마지막으로 맞춘 결과 { files, defs, parsed, cached, bytes, ms }
  let touching = Promise.resolve(); // Claude 세션이 쓴 파일을 색인에 다시 넣는 일(차례대로)
  let indexedAt = 0;              // 마지막으로 맞춘 때
  let indexMs = 0;                // 마지막으로 "모두 맞추기"에 걸린 시간(다음에 얼마나 쉴지 정한다)
  let indexLater = 0;             // 쉬는 중에 바뀐 것이 보였을 때, 쉬는 시간이 끝나면 맞추려고 걸어 둔 타이머
  let indexFailed = false;        // 색인을 디스크에 쓰지 못했다(찾을 때마다 파일을 모두 읽는다)
  let gitSeq = 0;                 // 바뀐 파일 읽기의 차례(겹쳐 돈 읽기는 나중에 시작한 것만 쓴다)
  let epoch = 0;                  // 프로젝트 폴더를 바꿀 때마다 오른다(옛 폴더의 늦은 결과를 가려낸다)
  let openSeq = 0;                // 파일 열기의 차례(먼저 연 느린 파일이 나중에 연 파일을 덮지 않게)
  let panelSeq = 0;               // 아래 결과 창에 넣을 찾기의 차례
  const opening = new Map();      // 읽고 있는 파일(소문자 경로 → 읽기). 같은 파일을 두 번 읽어 탭이 둘 생기지 않게 한다

  const button = (text, tip, action) => {
    const b = make('button', '', text);
    b.title = tip;
    b.onclick = action;
    return b;
  };

  // ── 틀 ──
  const $title = make('span', 'doc-title');
  const $changed = button('바뀐 파일', '바뀐 파일만 보기 (F7·Shift+F7: 다음·이전 바뀐 곳)', () => { changedOnly = !changedOnly; diffOn = changedOnly; renderTree(); changedState(); syncView(); if (!changedOnly && current) revealInTree(current.path); });
  const $diffBtn = button('비교', '바뀐 파일을 비교해 보기 (F8)', () => setDiff(!diffOn));
  const $back = button('←', '뒤로 (Alt+←)', () => travel(-1));
  const $forward = button('→', '앞으로 (Alt+→)', () => travel(1));
  // 글꼴: 이름(비우면 앱의 고정폭 글꼴)과 크기. 여기서 바꾼 것은 코드 보기에만 적용된다.
  const $font = make('input', 'code-font');
  Object.assign($font, { placeholder: '글꼴 (기본)', spellcheck: false, autocomplete: 'off', title: '코드 글꼴 (비우면 기본 글꼴)' });
  const fontList = make('datalist');
  fontList.id = `code-fonts-${item.key}`;
  for (const name of CODE_FONTS) { const option = make('option'); option.value = name; fontList.append(option); }
  $font.setAttribute('list', fontList.id);
  $font.onchange = () => {
    const name = $font.value.trim();
    setCodeFont({ family: name });
    setStatus(!name ? '코드 글꼴: 기본 글꼴' : hasFont(name) ? `코드 글꼴: ${name}` : `"${name}" 글꼴이 없어 기본 글꼴로 표시됩니다.`);
  };
  $font.addEventListener('keydown', (ev) => { if (ev.key === 'Enter') { ev.preventDefault(); $font.blur(); $scroll.focus({ preventScroll: true }); } });
  const $size = make('span', 'code-size');
  $size.title = '글자 크기 (Ctrl+휠 · Ctrl+0: 기본 크기)';
  const fontBox = make('span', 'code-fontbox');
  fontBox.append(
    $font, fontList,
    button('−', '글자 작게 (Ctrl+−)', () => setCodeFont({ size: codeFont.size - 1 })),
    $size,
    button('+', '글자 크게 (Ctrl++)', () => setCodeFont({ size: codeFont.size + 1 })),
  );
  const $index = make('span', 'code-index');
  $index.hidden = true;
  // 연 폴더에 Cargo.toml이 있으면 보인다: 같은 워크스페이스에 Rust 프로젝트 항목으로 연다(이미 연 항목이 있으면 그것).
  const $rust = button('Rust 프로젝트로 열기', '이 폴더를 Rust 프로젝트 항목으로 엽니다(편집·분석·실행)', () => api.openRust?.(item, root));
  $rust.hidden = true;
  // 연 폴더에 pom.xml이나 .classpath(Eclipse)가 있으면 보인다: 같은 워크스페이스에 Java 프로젝트 항목으로 연다(이미 연 항목이 있으면 그것).
  const $java = button('Java 프로젝트로 열기', '이 폴더를 Java 프로젝트 항목으로 엽니다(편집·분석·실행)', () => api.openJava?.(item, root));
  $java.hidden = true;
  const bar = make('div', 'doc-bar');
  bar.append(
    $title,
    $index,
    fontBox,
    $rust,
    $java,
    button('폴더…', '프로젝트 폴더 바꾸기', () => pickRoot()),
    button('다시 인덱싱', '인덱스를 처음부터 다시 만들기', () => rebuildIndex()),
    $changed, $diffBtn, $back, $forward,
    button('파일 찾기', 'Ctrl+P', () => pickFile()),
    button('심벌 찾기', '함수·클래스 이름으로 찾기 (Ctrl+T)', () => pickSymbol()),
    button('전체에서 찾기', '프로젝트 전체에서 텍스트 찾기 (Ctrl+Shift+F)', () => openSearch()),
    button('구조', '이 파일의 구조 (Ctrl+F12)', () => pickOutline()),
  );

  const $tree = make('div', 'code-tree');
  $tree.tabIndex = 0;
  const $outlineHead = make('div', 'code-side-head', '구조');
  const $outline = make('div', 'code-outline');
  const side = make('div', 'code-side');
  side.append($tree, $outlineHead, $outline);
  const grip = make('div', 'code-grip');
  grip.title = '드래그: 너비 조절';

  const $tabs = make('div', 'code-tabs');
  // 탭은 초점을 받지 못하는 요소라, 그대로 두면 누른 뒤 초점이 창 밖으로 나가 단축키(Alt+←, Ctrl+F4 …)가 듣지 않는다.
  $tabs.addEventListener('mousedown', (ev) => { ev.preventDefault(); (current ? $scroll : $tree).focus({ preventScroll: true }); });
  const $crumbs = make('div', 'code-crumbs');
  const $query = make('input');
  Object.assign($query, { placeholder: '이 파일에서 찾기', spellcheck: false, autocomplete: 'off' });
  const $count = make('span', 'find-count');
  const $find = make('div', 'code-find');
  $find.hidden = true;
  const $findClose = button('×', '닫기 (Esc)', () => closeFind());
  $findClose.className = 'close';
  $find.append($query, $count, button('↑', '이전 (Shift+Enter)', () => stepFind(-1)), button('↓', '다음 (Enter)', () => stepFind(1)), $findClose);
  const $code = make('div', 'code-lines');
  const $empty = make('div', 'code-empty');
  const $scroll = make('div', 'code-scroll');
  $scroll.tabIndex = 0;
  // 이전 내용 창: 바뀐 곳의 지운 줄을 그 자리 아래에 띄운다. 줄 목록($code)의 자식이 아니다(줄 번호 셈을 흩뜨리지 않게).
  const $peek = make('div', 'code-peek');
  $peek.hidden = true;
  // 차이 보기: 바뀐 파일을 한 화면에서 차이(diff)로 보인다. 줄 목록($code)과 같은 스크롤 칸을 쓰고, 둘 중 하나만 보인다.
  const $diff = make('div', 'code-diff');
  $diff.hidden = true;
  const $diffHead = make('div', 'code-diff-head');
  $diffHead.hidden = true;
  $scroll.append($empty, $code, $diff, $peek);
  const $panelHead = make('div', 'code-panel-head');
  const $panelBody = make('div', 'code-panel-body');
  $panelBody.tabIndex = 0;
  const $panel = make('div', 'code-panel');
  $panel.hidden = true;
  $panel.append($panelHead, $panelBody);
  const $pick = make('div', 'code-pick');
  $pick.hidden = true;
  const main = make('div', 'code-main');
  main.append($tabs, $crumbs, $find, $diffHead, $scroll, $panel, $pick);
  const body = make('div', 'code-body');
  body.append(side, grip, main);
  const rootEl = make('div', 'doc code');
  rootEl.append(bar, body);
  host.append(rootEl);
  side.style.width = `${sideWidth}px`;

  /** 정해 둔 글꼴을 이 화면에 적용한다. 줄 높이가 바뀌므로 보던 줄을 지킨 채 코드를 다시 그린다. */
  function applyFont() {
    const top = current?.lines ? topLine() : 1;
    rootEl.style.setProperty('--code-font', codeFont.family ? `${quotedFont(codeFont.family)}, var(--mono-font)` : 'var(--mono-font)');
    rootEl.style.setProperty('--code-size', `${codeFont.size}px`);
    rootEl.style.setProperty('--code-lh', `${Math.round(codeFont.size * 1.46)}px`);
    if (document.activeElement !== $font) $font.value = codeFont.family;
    $size.textContent = String(codeFont.size);
    if (!current?.lines) return;
    renderCode(current);
    scrollToLine(top, false);
    repaint();
  }
  fontViews.add(applyFont);

  /** 프로젝트 폴더 안의 경로가 시작하는 글(소문자, 구분자로 끝남). 프로젝트 폴더가 드라이브 맨 위(`C:\`)여도 맞는다. */
  const rootPrefix = () => (lower(root).endsWith('\\') ? lower(root) : `${lower(root)}\\`);
  /** 프로젝트 기준 경로를 전체 경로로. 이미 전체 경로면 그대로. */
  const full = (relative) => (/^(?:[A-Za-z]:[\\/]|[\\/]{2})/.test(relative) ? norm(relative) : norm(`${root}\\${relative}`));
  /** 프로젝트 폴더 기준 경로(`/`로 구분). 프로젝트 밖의 파일은 전체 경로. */
  const relative = (path) => (lower(path).startsWith(rootPrefix()) ? slash(norm(path).slice(rootPrefix().length)) : norm(path));
  const title = () => `코드 · ${api.baseName(root) || '폴더 없음'}`;
  const changedState = () => { $changed.classList.toggle('on', changedOnly); onChange(); };

  function refreshBar() {
    $title.textContent = `${root}${git.branch ? `  ⎇ ${git.branch}` : ''}`;
    $title.title = `프로젝트 폴더: ${root}${indexInfo ? `\n인덱스: 파일 ${indexInfo.files.toLocaleString('ko-KR')}개 · 정의 ${indexInfo.defs.toLocaleString('ko-KR')}개 · ${megabytes(indexInfo.bytes)}` : ''}`;
    $changed.textContent = git.files.size ? `바뀐 파일 ${git.files.size}` : '바뀐 파일';
    $changed.classList.toggle('on', changedOnly);
    $diffBtn.classList.toggle('on', diffOn);
    $back.disabled = !back.length;
    $forward.disabled = !forward.length;
  }

  // ── 색인 ──

  const megabytes = (bytes) => (bytes >= 1 << 20 ? `${(bytes / (1 << 20)).toFixed(bytes >= 10 << 20 ? 0 : 1)}MB` : `${Math.max(1, Math.round(bytes / 1024))}KB`);

  /**
   * 프로젝트 폴더의 색인을 만든다(처음 열 때·폴더를 바꿀 때) 또는 지금의 파일들과 맞춘다. 만드는 동안 위쪽 줄에 진행을 보여 준다.
   * 색인이 있으면 정의로 가기·쓰는 곳 찾기·기호 찾기가 프로젝트를 다시 훑지 않고 답한다. 만드는 중에 찾으면 앱이 다 만들 때까지 기다린다.
   */
  function loadIndex(open, rebuild = false) {
    if (!root || disposed) return Promise.resolve(null);
    if (indexing && !open && !rebuild) return indexing; // 맞추는 중이면 그 일을 함께 기다린다
    const mine = epoch, at = root;
    if (open) indexRoot = root;
    clearTimeout(indexLater);
    indexLater = 0;
    const first = open || rebuild || !indexInfo;
    // 처음 만들 때는 오래 걸릴 수 있다: 얼마나 읽었는지 보여 준다.
    const tick = first ? setInterval(async () => {
      const state = await invoke('code_index_state', { root: at }).catch(() => null);
      if (!state || mine !== epoch || disposed || indexing !== work) return;
      // 전에 만들어 둔 색인을 디스크에서 읽어 왔으면(이미 쓸 수 있다) 바뀐 파일이 있는지 확인하는 중이다.
      const doing = state.ready ? '인덱스 확인 중' : '인덱싱 중';
      $index.hidden = false;
      $index.textContent = state.total ? `${doing} ${state.done.toLocaleString('ko-KR')}/${state.total.toLocaleString('ko-KR')}` : `${doing}…`;
    }, 400) : 0;
    if (first) {
      $index.hidden = false;
      $index.textContent = rebuild ? '인덱싱 중…' : '인덱스 여는 중…';
      $index.title = '프로젝트의 파일을 인덱싱하는 중입니다.';
    }
    const work = (rebuild ? invoke('code_index_rebuild', { root: at }) : invoke('code_index', { root: at, open: !!open }))
      .then((info) => {
        if (mine !== epoch || disposed) return null;
        indexInfo = info;
        indexMs = info.ms;
        indexedAt = Date.now();
        indexFailed = false;
        refreshBar();
        const size = `파일 ${info.files.toLocaleString('ko-KR')}개 · 정의 ${info.defs.toLocaleString('ko-KR')}개`;
        const took = `${(info.ms / 1000).toFixed(1)}초`;
        // 디스크에 있던 색인을 읽어 왔으면(전에 이 폴더를 열었다) 그사이 바뀐 파일만 다시 읽는다.
        if (first) setStatus(info.cached ? `인덱스를 읽었습니다: ${size} (${took})` : `인덱스를 ${rebuild ? '다시 ' : ''}만들었습니다: ${size} (${took})`);
        return info;
      })
      .catch((error) => {
        if (mine !== epoch || disposed) return null;
        // 색인을 쓰지 못했다(디스크에 자리가 없다, 색인 파일이 잠겼다 등): 앱은 찾을 때마다 파일을 모두 읽는 길로 물러난다. 다음 차례에 다시 해 본다.
        indexInfo = null;
        indexedAt = Date.now();
        if (!indexFailed || rebuild) setStatus(`인덱스를 저장하지 못해 찾기가 느려집니다: ${error}`);
        indexFailed = true;
        refreshBar();
        return null;
      })
      .finally(() => {
        clearInterval(tick);
        if (indexing === work) indexing = null;
        if (mine !== epoch) return;
        $index.hidden = !indexFailed;
        if (indexFailed) {
          $index.textContent = '인덱스 없음';
          $index.title = '인덱스를 디스크에 쓰지 못해 찾기가 느립니다. [다시 인덱싱]으로 다시 시도할 수 있습니다.';
        }
      });
    indexing = work;
    return work;
  }

  /** [재색인]: 색인을 지우고 처음부터 다시 만든다. */
  function rebuildIndex() {
    if (!root) return null;
    if (!indexRoot) { setStatus('인덱스를 아직 열지 않았습니다. 잠시 뒤에 다시 눌러 주세요.'); return null; }
    if (indexing) { setStatus('인덱스를 만들거나 갱신하는 중입니다. 끝난 뒤에 다시 눌러 주세요.'); return null; }
    setStatus('인덱스를 처음부터 다시 만듭니다…');
    return loadIndex(false, true);
  }

  /** 열어 둔 색인을 놓는다(폴더를 바꾸거나 항목을 닫을 때). 같은 폴더를 보는 다른 코드 항목이 없으면 앱이 색인을 버린다. */
  function closeIndex() {
    if (indexRoot) invoke('code_index_close', { root: indexRoot }).catch(() => {});
    clearTimeout(indexLater);
    indexLater = 0;
    indexRoot = '';
    indexInfo = null;
    indexing = null;
    indexMs = 0;
    indexFailed = false;
    $index.hidden = true;
  }

  /**
   * Claude 세션이 방금 쓴 파일만 색인에 다시 넣는다(파일 목록을 다시 읽지 않아 금방 끝난다). 새 파일이면 더하고, 지운 파일이면 뺀다.
   * 색인을 만드는 중이면 그 뒤에 한다(앱이 차례를 지킨다).
   */
  function touchIndex(path) {
    if (!indexRoot || disposed) return;
    const mine = epoch, at = root;
    touching = touching
      .then(() => invoke('code_index_touch', { root: at, paths: [path] }))
      .then((info) => {
        if (!info || mine !== epoch || disposed) return null;
        indexInfo = info;
        refreshBar();
        return info;
      })
      // 쓰지 못했다: 앱이 색인을 내렸다(파일을 모두 읽는 길로 물러났다). 곧 모두 맞추면서 다시 해 본다.
      .catch(() => { if (mine === epoch && !disposed) refreshIndexSoon(true); return null; });
  }

  /**
   * 파일이 바뀐 것이 보이면(`force`) 또는 가끔씩 색인을 맞춘다. 너무 자주 하지 않게, 지난번에 걸린 시간의 몇 배는 쉰다.
   * 가끔씩 맞추는 간격은 작은 프로젝트에서는 짧고(6초) 큰 프로젝트에서는 길다(30초 넘게): git이 못 알아채는 변화(새 파일의 내용만
   * 바뀐 것 등)도 그 안에 반영된다.
   */
  function refreshIndexSoon(force) {
    if (!indexRoot || disposed) return;
    const later = (wait) => { if (!indexLater) indexLater = setTimeout(() => { indexLater = 0; if (shown) refreshIndexSoon(true); }, wait); };
    // 맞추는 중에 또 바뀌었다: 돌고 있는 일은 그 변화를 못 봤을 수 있으니 끝난 뒤에 한 번 더 맞춘다.
    if (indexing) { if (force) later(1500); return; }
    const rest = force ? Math.max(1500, indexMs * 5) : Math.max(Math.min(INDEX_MS, indexMs * 50), GIT_MS, indexMs * 20);
    const left = indexedAt + rest - Date.now();
    if (left <= 0) loadIndex(false);
    // 방금 맞춘 직후에 바뀐 것이 보였다: 쉬는 시간이 끝나면 맞춘다(그냥 넘기면 다음 차례까지 묵는다).
    else if (force) later(left + 50);
  }

  // ── 프로젝트 나무 ──

  async function list(dir) {
    try {
      const entries = await invoke('code_list', { dir });
      listed.set(lower(dir), entries);
    } catch {
      listed.set(lower(dir), []);
    }
  }

  /** 바뀐 파일의 종류: 추가한 파일(new), 삭제한 파일(gone), 그 밖(수정·이름 변경·복사·충돌)은 고친 파일(mod). */
  const changeKind = (change) => (change.untracked || change.status === '추가' ? 'new' : change.status === '삭제' ? 'gone' : 'mod');
  /** 파일의 git 상태에 따른 표시(줄의 클래스). 바뀌지 않았으면 빈 글. */
  function statusClass(path) {
    const change = git.files.get(lower(path));
    return change ? changeKind(change) : '';
  }
  /** 바뀐 파일의 이름 옆에 붙는 표: 수정·추가·삭제(이름 변경·복사·충돌은 그대로). */
  function changeBadge(path) {
    const change = git.files.get(lower(path));
    if (!change) return null;
    const kind = changeKind(change);
    const badge = make('span', `code-badge ${kind}`, kind === 'new' ? '추가' : kind === 'gone' ? '삭제' : change.status || '수정');
    badge.title = CHANGE_NAMES[kind];
    return badge;
  }
  /** 그 폴더 안에 바뀐 파일이 있는지. */
  const dirChanged = (dir) => { const prefix = `${lower(dir)}\\`; for (const path of git.files.keys()) if (path.startsWith(prefix)) return true; return false; };

  /** 파일 종류의 표식(나무와 탭의 이름 앞). */
  function fileIcon(path) {
    const [mark, tone] = fileBadge(path);
    return make('i', `code-ico fi-${tone}`, mark);
  }

  /** 나무의 줄을 가리키는 값(키보드로 고른 줄을 다시 그려도 지키는 데 쓴다). 바뀐 곳의 줄은 경로 뒤에 줄 번호가 붙는다. */
  const rowKey = (row) => `${lower(row.dataset.path)}${row.dataset.line ? `#${row.dataset.line}` : row.dataset.more ? '#more' : ''}`;
  const samePath = (a, b) => lower(a) === lower(b);

  /** 바뀐 파일들(바뀐 곳 목록의 차례): 고친 파일 → 추가한 파일 → 삭제한 파일. 그 안에서는 Claude 세션이 방금 쓴 것이 앞, 그 뒤로 이름순. */
  function changedFiles() {
    const files = [...git.files.entries()].filter(([path]) => path.startsWith(rootPrefix()) || path === lower(root));
    const order = (change) => CHANGE_KINDS.indexOf(changeKind(change));
    files.sort((a, b) => order(a[1]) - order(b[1]) || (touched.get(b[0]) || 0) - (touched.get(a[0]) || 0) || a[1].rel.localeCompare(b[1].rel));
    return files.map(([, change]) => change);
  }

  /** 그 파일의 바뀐 곳들(줄 차례). 새 파일은 파일 전체가 한 곳이다(`whole`). */
  function hunksOf(path) {
    const found = diffs.files.get(lower(path));
    if (found) return found.hunks;
    return git.files.get(lower(path))?.untracked ? [{ line: 1, added: 0, removed: 0, old: [], text: '', whole: true }] : [];
  }
  const hunkAt = (path, line) => hunksOf(path).find((hunk) => hunk.line === line) || null;
  const isDeleted = (path) => !!diffs.files.get(lower(path))?.deleted;
  /** 바뀐 곳이 차지하는 줄의 범위 글(`12`, `12–18`). */
  const hunkRange = (hunk, dash = '–') => (hunk.added > 1 ? `${hunk.line}${dash}${hunk.line + hunk.added - 1}` : String(hunk.line));

  /**
   * 그 줄(단추들이 든 머리)을 눌러도 초점이 코드 창 밖으로 나가지 않게 한다. 다시 그리면 누른 단추가 없어져 초점이 창 밖으로 나가고,
   * 그러면 단축키(F7, Esc)가 듣지 않는다. 초점이 창 밖에 있었으면 `fallback`에 둔다.
   */
  function keepFocus(el, fallback) {
    el.addEventListener('mousedown', (ev) => {
      ev.preventDefault();
      if (!rootEl.contains(document.activeElement) || document.activeElement === document.body) fallback.focus({ preventScroll: true });
    });
  }

  /** 바뀐 곳 목록의 머리: 모두 몇 곳인지와 이전·다음 단추. */
  function changesHead(files) {
    let places = 0, plus = 0, minus = 0;
    for (const change of files) for (const hunk of hunksOf(change.path)) { places += 1; plus += hunk.added; minus += hunk.removed; }
    const head = make('div', 'code-changes-head');
    keepFocus(head, $tree);
    const text = make('span', '', `바뀐 곳 ${places}`);
    const counts = CHANGE_KINDS.map((kind) => `${CHANGE_NAMES[kind]} ${files.filter((change) => changeKind(change) === kind).length}개`).join(' · ');
    text.title = `바뀐 파일 ${files.length}개 (${counts})`;
    head.append(text, make('span', 'code-hunk-add', `+${plus}`), make('span', 'code-hunk-del', `−${minus}`),
      button('↑', '이전 바뀐 곳 (Shift+F7)', () => stepChange(-1)), button('↓', '다음 바뀐 곳 (F7)', () => stepChange(1)));
    return head;
  }

  /** 바뀐 곳 하나의 줄: 줄 범위, 더한·지운 줄 수, 그 자리의 첫 줄. 누르면 그 자리로 간다. */
  function hunkRow(path, hunk) {
    const row = make('div', 'code-row hunk');
    row.dataset.path = path;
    row.dataset.line = hunk.line;
    if (focusedPath === rowKey(row)) row.classList.add('focus');
    if (peek && samePath(peek.path, path) && peek.line === hunk.line) row.classList.add('current');
    row.append(make('span', 'code-hunk-range', isDeleted(path) ? '삭제됨' : hunkRange(hunk)));
    if (hunk.added) row.append(make('span', 'code-hunk-add', `+${hunk.added}`));
    if (hunk.removed) row.append(make('span', 'code-hunk-del', `−${hunk.removed}`));
    row.append(make('span', 'code-hunk-text', hunk.text));
    row.title = `${relative(path)}:${hunkRange(hunk, '-')}`;
    return row;
  }

  function treeRow(path, name, depth, { dir = false, dim = false, note = '' } = {}) {
    const row = make('div', `code-row${dir ? ' dir' : ''}${dim ? ' dim' : ''}`);
    row.dataset.path = path;
    row.style.paddingLeft = `${6 + depth * 14}px`;
    const open = dir && expanded.has(lower(path));
    const status = dir ? (dirChanged(path) ? 'has' : '') : statusClass(path);
    if (status) row.classList.add(status);
    if (!dir && current && lower(current.path) === lower(path)) row.classList.add('current');
    if (!dir && touched.has(lower(path))) row.classList.add('touched');
    if (focusedPath && lower(path) === focusedPath) row.classList.add('focus');
    // 폴더는 펼침 표시, 파일은 종류의 표식(확장자마다 색이 다르다).
    row.append(dir ? make('span', 'code-twist', open ? '▾' : '▸') : fileIcon(path), make('span', 'code-name', name));
    if (note) row.append(make('span', 'code-note', note));
    // 바뀐 파일은 이름의 색에 더해 오른쪽에 표(수정·추가·삭제)를 단다.
    const badge = dir ? null : changeBadge(path);
    if (badge) row.append(badge);
    row.title = `${path}${status === 'mod' ? '\n수정한 파일' : status === 'new' ? '\n추가한 파일' : status === 'gone' ? '\n삭제한 파일' : ''}${touched.has(lower(path)) ? '\nClaude 세션이 방금 쓴 파일' : ''}`;
    return row;
  }

  function renderTree() {
    const rootFiles = listed.get(lower(root)) || [];
    $rust.hidden = !api.openRust || !rootFiles.some((entry) => !entry.dir && String(entry.name).toLowerCase() === 'cargo.toml');
    $java.hidden = !api.openJava || !rootFiles.some((entry) => !entry.dir && ['pom.xml', '.classpath'].includes(String(entry.name).toLowerCase()));
    const rows = [];
    if (changedOnly) {
      // 바뀐 파일과 그 안의 바뀐 곳: Claude 세션이 방금 쓴 것이 앞, 그 뒤로 이름순.
      const files = changedFiles();
      if (files.length) rows.push(changesHead(files));
      let section = '';
      for (const change of files) {
        const path = change.path;
        // 고친 파일·추가한 파일·삭제한 파일을 묶음으로 나눠 보인다(묶음의 머리에 그 종류의 파일 수).
        const kind = changeKind(change);
        if (kind !== section) {
          section = kind;
          const head = make('div', `code-section ${kind}`);
          head.append(make('b', '', CHANGE_NAMES[kind]), make('span', '', String(files.filter((each) => changeKind(each) === kind).length)));
          rows.push(head);
        }
        rows.push(treeRow(path, nameOf(path), 0, { note: slash(dirOf(relative(path))) }));
        const hunks = hunksOf(path).filter((hunk) => !hunk.whole);
        const every = allHunks.has(lower(path));
        for (const hunk of every ? hunks : hunks.slice(0, MAX_FILE_HUNKS)) rows.push(hunkRow(path, hunk));
        if (!every && hunks.length > MAX_FILE_HUNKS) {
          const more = make('div', 'code-row more', `… 바뀐 곳 ${hunks.length - MAX_FILE_HUNKS}곳 더 보기`);
          more.dataset.path = path;
          more.dataset.more = '1';
          if (focusedPath === rowKey(more)) more.classList.add('focus');
          rows.push(more);
        }
      }
      if (diffs.cut) rows.push(make('div', 'code-note-row', '바뀐 곳이 아주 많아 앞의 것만 표시합니다.'));
      if (!rows.length) rows.push(make('div', 'code-note-row', git.root ? '바뀐 파일이 없습니다.' : 'git 저장소가 아닙니다.'));
    } else {
      const walk = (dir, depth) => {
        for (const entry of listed.get(lower(dir)) || []) {
          const path = norm(`${dir}\\${entry.name}`); // 이어 붙인 폴더(`java/com/shop`)의 구분자도 맞춘다
          rows.push(treeRow(path, entry.name, depth, { dir: entry.dir, dim: entry.dim }));
          if (entry.dir && expanded.has(lower(path))) walk(path, depth + 1);
        }
      };
      walk(root, 0);
      if (!rows.length) rows.push(make('div', 'code-note-row', listed.has(lower(root)) ? '빈 폴더입니다.' : '읽는 중…'));
    }
    const keep = $tree.scrollTop;
    $tree.replaceChildren(...rows);
    $tree.scrollTop = keep;
  }

  async function toggleDir(path) {
    const key = lower(path);
    if (expanded.has(key)) expanded.delete(key);
    else {
      expanded.add(key);
      if (!listed.has(key)) await list(path);
    }
    renderTree();
    onChange();
  }

  /** 그 파일이 나무에서 보이게 위의 폴더를 모두 펼친다. */
  async function revealInTree(path) {
    if (changedOnly || !lower(path).startsWith(rootPrefix())) return;
    let dir = dirOf(path);
    const opened = [];
    while (lower(dir).length > lower(root).length) { opened.unshift(dir); dir = dirOf(dir); }
    for (const each of opened) {
      expanded.add(lower(each));
      if (!listed.has(lower(each))) await list(each);
    }
    renderTree();
    $tree.querySelector('.code-row.current')?.scrollIntoView({ block: 'nearest' });
  }

  $tree.addEventListener('click', (ev) => {
    const row = ev.target.closest('.code-row');
    if (!row) return;
    focusedPath = rowKey(row);
    if (row.dataset.more) {
      const next = hunksOf(row.dataset.path).filter((hunk) => !hunk.whole)[MAX_FILE_HUNKS];
      allHunks.add(lower(row.dataset.path));
      if (next) focusedPath = `${lower(row.dataset.path)}#${next.line}`; // 펼친 뒤 새로 나온 첫 줄
      renderTree();
    }
    else if (row.dataset.line) goChange(row.dataset.path, Number(row.dataset.line));
    else if (row.classList.contains('dir')) toggleDir(row.dataset.path);
    else openFile(row.dataset.path);
  });
  $tree.addEventListener('contextmenu', (ev) => {
    const row = ev.target.closest('.code-row');
    ev.preventDefault();
    ev.stopPropagation();
    if (!row) return;
    const path = row.dataset.path;
    const hunk = row.dataset.line ? hunkAt(path, Number(row.dataset.line)) : null;
    showMenu(ev, [
      ...(hunk ? [
        { caption: `${nameOf(path)}:${hunkRange(hunk, '-')}` },
        { label: '이 위치로 이동', action: () => goChange(path, hunk.line) },
        ...(hunk.old.length ? [{ label: '이전 내용 복사', action: () => copyText(hunk.old.join('\n')) }] : []),
        { label: 'Claude에 넣기: 이 위치', action: () => api.toClaude?.(item, `${relative(path)}:${hunkRange(hunk, '-')} `, ev) },
        { label: 'Claude에 넣기: 바뀐 내용', action: () => changeText(path, hunk).then((text) => api.toClaude?.(item, text, ev)) },
        { caption: '이 파일' },
      ] : []),
      { label: '경로 복사', action: () => copyText(path) },
      { label: '프로젝트 기준 경로 복사', action: () => copyText(relative(path)) },
      { label: 'Claude에 넣기 (경로)', action: () => api.toClaude?.(item, `${relative(path)} `, ev) },
      { label: '탐색기에서 보기', action: () => outside(path) },
      ...(api.openRust && /(^|\\)Cargo\.toml$/i.test(path) ? [{ label: 'Rust 프로젝트로 열기', action: () => api.openRust(item, dirOf(path)) }] : []),
      ...(api.openJava && /(^|\\)(?:pom\.xml|\.classpath)$/i.test(path) ? [{ label: 'Java 프로젝트로 열기', action: () => api.openJava(item, dirOf(path)) }] : []),
    ]);
  });
  $tree.addEventListener('keydown', (ev) => {
    const rows = [...$tree.querySelectorAll('.code-row')];
    const at = rows.findIndex((row) => row.classList.contains('focus'));
    const move = (to) => {
      rows[at]?.classList.remove('focus');
      const next = rows[Math.max(0, Math.min(rows.length - 1, to))];
      if (!next) return;
      next.classList.add('focus');
      focusedPath = rowKey(next);
      next.scrollIntoView({ block: 'nearest' });
    };
    const row = rows[at];
    if (ev.key === 'ArrowDown') move(at + 1);
    else if (ev.key === 'ArrowUp') move(at < 0 ? 0 : at - 1);
    else if (ev.key === 'Enter' && row) row.click();
    else if (ev.key === 'ArrowRight' && row?.classList.contains('dir') && !expanded.has(lower(row.dataset.path))) row.click();
    else if (ev.key === 'ArrowLeft' && row?.classList.contains('dir') && expanded.has(lower(row.dataset.path))) row.click();
    else return;
    ev.preventDefault();
    ev.stopPropagation();
  });

  // 탭이 넘치면 휠로 좌우로 넘긴다.
  $tabs.addEventListener('wheel', (ev) => {
    if ($tabs.scrollWidth <= $tabs.clientWidth) return;
    ev.preventDefault();
    $tabs.scrollLeft += ev.deltaY || ev.deltaX;
  }, { passive: false });

  // 왼쪽 칸의 너비
  grip.onmousedown = (ev) => {
    ev.preventDefault();
    const left = side.getBoundingClientRect().left;
    const move = (e) => { sideWidth = Math.min(600, Math.max(140, Math.round(e.clientX - left))); side.style.width = `${sideWidth}px`; };
    const stop = () => { document.removeEventListener('mousemove', move); document.removeEventListener('mouseup', stop); onChange(); };
    document.addEventListener('mousemove', move);
    document.addEventListener('mouseup', stop);
  };

  // ── 바뀐 파일(git) ──

  async function refreshGit() {
    if (!root || disposed) return;
    const mine = epoch, seq = ++gitSeq;
    let next = { root: '', branch: '', files: new Map() };
    try {
      const changes = await invoke('git_changes', { cwd: root });
      next = { root: norm(changes.root), branch: changes.branch, files: new Map() };
      for (const file of changes.files) {
        if (file.folder) continue; // 서브모듈: 열거나 비교할 파일이 아니다
        const path = norm(`${next.root}\\${file.path}`);
        next.files.set(lower(path), { status: file.status, untracked: file.untracked, rel: file.path, path });
      }
    } catch { /* git 저장소가 아니다 */ }
    // 바뀐 곳(줄 단위)도 함께 읽는다. 파일의 상태는 그대로인데 내용만 더 바뀌는 일이 흔하므로 따로 견준다.
    let found = { stamp: '', files: new Map(), cut: false };
    if (next.root) {
      try {
        const hunks = await invoke('git_hunks', { root: next.root });
        found = { stamp: hunks.stamp, cut: hunks.cut, files: new Map(hunks.files.map((file) => [lower(`${next.root}\\${file.path}`), file])) };
      } catch { /* 읽지 못하면 바뀐 곳 없이 둔다 */ }
    }
    if (mine !== epoch || seq !== gitSeq || disposed) return; // 그사이 프로젝트 폴더를 바꿨거나, 더 나중에 시작한 읽기가 있다
    const same = next.root === git.root && next.branch === git.branch && next.files.size === git.files.size
      && [...next.files].every(([path, change]) => git.files.get(path)?.status === change.status)
      && found.stamp === diffs.stamp;
    git = next;
    diffs = found;
    if (same) return;
    filesStale = true; // 파일이 생기거나 없어졌을 수 있다: 파일 목록도 다음에 쓸 때 다시 읽는다
    refreshIndexSoon(true); // 파일이 바뀌었다: 색인도 맞춘다
    // 보고 있던 바뀐 곳이 없어졌으면(되돌렸거나 줄이 밀렸다) 이전 내용 창을 닫는다.
    if (peek && !hunkAt(peek.path, peek.line)) peek = null;
    refreshBar();
    renderTree();
    renderTabs();
    syncView(); // 차이 보기면 새 차이로 다시 그리고, 더는 바뀐 파일이 아니면 코드로 돌아간다(이전 내용 창도 맞춘다)
    if (current) loadMarks(current).then(() => { if (current) applyMarks(current); });
  }

  // ── 바뀐 곳 보기 ──

  /** 그 바뀐 곳으로 간다: 파일을 열어 그 줄로 가고, 지운 줄이 있으면 이전 내용을 그 아래에 띄운다. */
  async function goChange(path, line) {
    const hunk = hunkAt(path, line);
    if (!hunk) return openFile(path);
    await openFile(path, { line: hunk.line });
    if (!current || !samePath(current.path, path)) return;
    if (current.lines) caret = { line: Math.max(1, Math.min(hunk.line, current.lines.length)), col: 0 };
    if (visibleNow()) $scroll.scrollLeft = 0; // 이전 내용 창은 왼쪽에 뜬다
    showPeek(path, hunk);
    // 차이 보기: 지운 줄부터 보이게 그 바뀐 곳으로 간다. 차이가 아주 길어 그곳까지 그리지 못했으면 코드 그대로 보기로 보여 준다.
    if (diffShown() && !diffGoHunk(hunk.line)) {
      setDiff(false);
      scrollToLine(hunk.line, true);
      showPeek(path, hunk);
      setStatus('변경 내용이 너무 길어 코드 보기로 보여 줍니다.');
    }
  }

  function showPeek(path, hunk) {
    peek = { path, line: hunk.line };
    drawPeek();
    // 목록에서 접혀 있는 곳("더 보기" 뒤)이면 그 파일의 바뀐 곳을 모두 펴서 지금 보는 곳이 보이게 한다.
    const at = hunksOf(path).filter((each) => !each.whole).findIndex((each) => each.line === hunk.line);
    if (changedOnly && at >= MAX_FILE_HUNKS && !allHunks.has(lower(path))) { allHunks.add(lower(path)); renderTree(); }
    markPeekRow(true);
  }

  function closePeek() {
    peek = null;
    drawPeek();
    markPeekRow(false);
  }

  /** 바뀐 곳 목록에서 지금 보는 곳의 줄을 표시한다. */
  function markPeekRow(reveal) {
    for (const row of $tree.querySelectorAll('.code-row.hunk')) {
      const on = !!peek && samePath(row.dataset.path, peek.path) && Number(row.dataset.line) === peek.line;
      row.classList.toggle('current', on);
      if (on && reveal) row.scrollIntoView({ block: 'nearest' });
    }
  }

  /** 줄 번호 칸의 너비(색 표시까지). 글자 크기와 줄 수에 따라 달라진다. */
  function gutterWidth(el) {
    if (!el) return 56;
    const before = getComputedStyle(el, '::before');
    return (parseFloat(before.width) || 0) + (parseFloat(before.paddingRight) || 0) + (parseFloat(before.borderRightWidth) || 0);
  }

  /** 이전 내용 창을 그린다(보고 있는 바뀐 곳에 지운 줄이 있을 때만 보인다). 지워진 파일은 화면 전체가 이전 내용이라 띄우지 않는다. */
  function drawPeek() {
    const hunk = peek && current?.lines && samePath(current.path, peek.path) ? hunkAt(peek.path, peek.line) : null;
    // 차이 보기에서는 지운 줄이 그 자리에 함께 보이므로 따로 띄우지 않는다.
    if (!hunk || !hunk.old.length || current.deleted || diffShown()) {
      $peek.hidden = true;
      $peek.replaceChildren();
      return;
    }
    const path = peek.path;
    const close = make('button', 'close', '×');
    close.title = '닫기 (Esc)';
    close.onclick = () => { closePeek(); $scroll.focus({ preventScroll: true }); };
    const head = make('div', 'code-peek-head');
    keepFocus(head, $scroll);
    head.append(
      make('b', '', '이전 내용'),
      make('span', '', `삭제된 줄 ${hunk.removed}${hunk.added ? ` → 지금 ${hunk.added}줄` : ' (삭제만 함)'}`),
      button('↑', '이전 바뀐 곳 (Shift+F7)', () => stepChange(-1)),
      button('↓', '다음 바뀐 곳 (F7)', () => stepChange(1)),
      button('복사', '이전 내용 복사', () => copyText(hunk.old.join('\n'))),
      button('Claude에 넣기', '이 바뀐 곳을 Claude 세션 입력창에 넣기', (ev) => changeText(path, hunk).then((text) => api.toClaude?.(item, text, ev))),
      close,
    );
    const body = make('div', 'code-peek-body');
    const tokens = current.lang && current.lang !== 'plain' ? tokenize(current.lang, hunk.old) : null;
    hunk.old.forEach((text, index) => {
      const el = make('div', 'cl-old');
      fillLine(el, text, tokens?.[index]);
      body.append(el);
    });
    if (hunk.old_cut) body.append(make('div', 'code-note-row', `… 삭제된 줄이 많아 앞의 ${hunk.old.length}줄만 표시합니다.`));
    $peek.replaceChildren(head, body);
    // 바뀐 곳의 마지막 줄 바로 아래(지우기만 한 곳은 지운 자리)에 놓는다.
    const below = Math.min(current.lines.length, hunk.line - 1 + hunk.added);
    $peek.style.top = `${(parseFloat(getComputedStyle($code).paddingTop) || 0) + below * lineHeight()}px`;
    $peek.style.left = `${(visibleNow() ? $scroll.scrollLeft : 0) + gutterWidth($code.querySelector('.cl'))}px`;
    $peek.hidden = false;
  }

  /** 바뀐 곳 하나를 글로: 자리와, 지운 줄(-)·지금 줄(+). Claude 세션에 넣을 때 쓴다. */
  async function changeText(path, hunk) {
    // 보고 있는 탭은 늘 지금 내용이다. 다른 탭은 열어 둔 뒤로 파일이 바뀌었을 수 있으니 파일에서 새로 읽는다.
    let lines = current && samePath(current.path, path) && !current.deleted ? current.lines : null;
    if (!lines && hunk.added) lines = await read(path).then((file) => file.lines).catch(() => null);
    const now = hunk.added && lines ? lines.slice(hunk.line - 1, hunk.line - 1 + hunk.added) : [];
    const body = [...hunk.old.map((text) => `-${text}`), ...(hunk.old_cut ? ['…'] : []), ...now.map((text) => `+${text}`)];
    return `${relative(path)}:${hunkRange(hunk, '-')}\n\`\`\`diff\n${body.join('\n')}\n\`\`\`\n`;
  }

  /** 다음(+1)·이전(-1) 바뀐 곳으로 간다. 바뀐 곳 목록의 차례를 따르고, 파일을 넘어간다. */
  async function stepChange(step) {
    const all = [];
    for (const change of changedFiles()) for (const hunk of hunksOf(change.path)) all.push({ path: change.path, hunk });
    if (!all.length) { setStatus('바뀐 곳이 없습니다.'); return; }
    const at = peek ? all.findIndex((each) => samePath(each.path, peek.path) && each.hunk.line === peek.line) : -1;
    let next;
    if (at >= 0) next = at + step;
    else if (current && all.some((each) => samePath(each.path, current.path))) {
      // 보고 있는 파일 안에서, 지금 자리의 다음(이전) 바뀐 곳부터.
      // 캐럿이 없으면(파일을 막 열었다) 화면 맨 윗줄의 바뀐 곳도 "다음"에 든다.
      const line = caret?.line || topLine() - 1;
      const mine = all.map((each, index) => ({ ...each, index })).filter((each) => samePath(each.path, current.path));
      const ahead = step > 0 ? mine.find((each) => each.hunk.line > line) : mine.filter((each) => each.hunk.line < line).pop();
      next = ahead ? ahead.index : step > 0 ? mine[mine.length - 1].index + 1 : mine[0].index - 1;
    } else next = step > 0 ? 0 : all.length - 1;
    if (next < 0 || next >= all.length) { setStatus(step > 0 ? '마지막 바뀐 곳입니다.' : '첫 바뀐 곳입니다.'); return; }
    await goChange(all[next].path, all[next].hunk.line);
    setStatus(`바뀐 곳 ${next + 1}/${all.length} · ${relative(all[next].path)}`);
    // 단추로 불렀으면 초점이 창 밖에 있을 수 있다: 이어서 F7·Esc가 듣게 코드에 둔다.
    if (!rootEl.contains(document.activeElement) || document.activeElement === document.body) $scroll.focus({ preventScroll: true });
  }

  /** 그 파일의 바뀐 줄(git 기준): 줄 번호 → 'add'(더한 줄) | 'mod'(고친 줄) | 'del'(이 줄 앞에서 지웠다) */
  async function loadMarks(tab) {
    const change = git.files.get(lower(tab.path));
    // 따로 모아 두었다가 끝에서 한 번에 바꾼다. 같은 탭에 두 번 겹쳐 불리면(바뀐 파일 다시 읽기와 파일 다시 읽기가 함께)
    // 늦게 시작한 쪽의 것만 남긴다(한 표에 섞어 적으면 옛 차이의 줄 표시가 남는다).
    const marks = new Map();
    const run = (tab.markRun = (tab.markRun || 0) + 1);
    const settle = () => { if (tab.markRun === run) tab.marks = marks; };
    if (!change || !tab.lines) return settle();
    if (change.untracked) { for (let n = 1; n <= tab.lines.length; n++) marks.set(n, 'add'); return settle(); }
    if (change.status === '이름 변경' || change.status === '복사') {
      for (const hunk of diffs.files.get(lower(tab.path))?.hunks || []) {
        for (let i = 0; i < hunk.added; i++) marks.set(hunk.line + i, i < hunk.removed ? 'mod' : 'add');
        const after = hunk.line + hunk.added;
        if (hunk.removed > hunk.added && after <= tab.lines.length && !marks.has(after)) marks.set(after, 'del');
      }
      return settle();
    }
    try {
      const diff = await invoke('git_diff', { root: git.root, path: change.rel, untracked: false });
      let line = 0, removed = 0;
      for (const text of diff.split('\n')) {
        const hunk = /^@@ -\d+(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(text);
        if (hunk) { line = Number(hunk[1]); removed = 0; continue; }
        if (!line || text.startsWith('\\')) continue;
        if (text.startsWith('-')) { removed += 1; continue; }
        if (text.startsWith('+')) {
          marks.set(line, removed > 0 ? 'mod' : 'add');
          if (removed > 0) removed -= 1;
          line += 1;
          continue;
        }
        if (removed > 0 && !marks.has(line)) marks.set(line, 'del');
        removed = 0;
        line += 1;
      }
      if (removed > 0 && line <= tab.lines.length && !marks.has(line)) marks.set(line, 'del');
    } catch { /* 차이를 읽지 못하면 표시 없이 둔다 */ }
    settle();
  }

  function applyMarks(tab) {
    if (tab !== current) return;
    for (const el of $code.querySelectorAll('.cl.add, .cl.mod, .cl.del')) el.classList.remove('add', 'mod', 'del');
    for (const [line, kind] of tab.marks || []) lineEl(line)?.classList.add(kind);
  }

  // ── 차이 보기: 한 화면에서 지운 줄(빨강)과 더한 줄(초록)을 함께 본다 ──
  // 지금 파일의 줄들 사이에 지운 줄을 제자리에 끼워 넣어 보인다(바뀐 곳의 앞뒤 몇 줄만 보이고 나머지는 접는다. 누르면 펴진다).
  // 줄 번호 칸에는 예전 줄 번호·지금 줄 번호·표(−, +)가 함께 적힌다. 코드를 살피는 기능(정의로 가기, 이 파일에서 찾기)은
  // 코드 그대로 보기에서 한다: [코드로 보기]·F8, 또는 Ctrl+클릭으로 그 줄을 코드에서 본다.

  /** 그 탭을 차이로 볼 수 있는지: 내용을 읽은 바뀐 파일(고침·추가·삭제). */
  const diffable = (tab) => !!tab?.lines && (!!tab.deleted || !!statusClass(tab.path));
  /** 지금 화면이 차이 보기인지(그려 둔 것 기준). */
  const diffShown = () => !$diff.hidden;

  /**
   * 그 탭의 차이를 줄들로 만든다: { rows: [{ kind: 'ctx'(그대로) | 'add'(더한 줄) | 'del'(지운 줄) | 'note', n(지금 줄 번호), o(예전 줄 번호),
   * text, tok(강조 조각), h(바뀐 곳의 줄) }], plus, minus, places, kind }
   */
  function diffRows(tab) {
    const lines = tab.lines;
    const rows = [];
    const change = git.files.get(lower(tab.path));
    const kind = tab.deleted ? 'gone' : change ? changeKind(change) : 'mod';
    const tokensOf = (list) => (tab.lang && tab.lang !== 'plain' && list.length <= MAX_DIFF_DRESSED ? tokenize(tab.lang, list) : null);
    if (tab.deleted) {
      // 삭제한 파일: 지우기 전의 내용 전체가 지운 줄이다.
      lines.forEach((text, i) => rows.push({ kind: 'del', o: i + 1, text, tok: tab.tokens?.[i], h: 1 }));
      return { rows, plus: 0, minus: lines.length, places: lines.length ? 1 : 0, kind };
    }
    const hunks = (diffs.files.get(lower(tab.path))?.hunks || []).slice().sort((a, b) => a.line - b.line);
    if (!hunks.length && kind === 'new') {
      // 추가한 파일(git이 아직 모르는 새 파일): 파일 전체가 더한 줄이다.
      const empty = lines.length === 1 && lines[0] === ''; // 빈 파일(읽으면 빈 줄 하나로 온다)
      if (!empty) lines.forEach((text, i) => rows.push({ kind: 'add', n: i + 1, text, tok: tab.tokens?.[i], h: 1 }));
      return { rows, plus: rows.length, minus: 0, places: rows.length ? 1 : 0, kind, empty };
    }
    let n = 1, delta = 0, plus = 0, minus = 0; // delta: 여기까지 지금 줄 번호가 예전 줄 번호보다 얼마나 큰지
    const same = () => { rows.push({ kind: 'ctx', n, o: n - delta, text: lines[n - 1], tok: tab.tokens?.[n - 1] }); n += 1; };
    for (const hunk of hunks) {
      const start = Math.min(Math.max(hunk.line, n), lines.length + 1);
      while (n < start) same();
      const oldTokens = tokensOf(hunk.old);
      hunk.old.forEach((text, i) => rows.push({ kind: 'del', o: start - delta + i, text, tok: oldTokens?.[i], h: hunk.line }));
      if (hunk.old_cut) rows.push({ kind: 'note', text: ' … 삭제된 줄이 많아 앞의 ' + hunk.old.length + '줄만 표시합니다 (모두 ' + hunk.removed + '줄)', h: hunk.line });
      for (let i = 0; i < hunk.added && n <= lines.length; i += 1, n += 1) rows.push({ kind: 'add', n, text: lines[n - 1], tok: tab.tokens?.[n - 1], h: hunk.line });
      delta += hunk.added - hunk.removed;
      plus += hunk.added;
      minus += hunk.removed;
    }
    while (n <= lines.length) same();
    return { rows, plus, minus, places: hunks.length, kind };
  }

  /** 차이의 줄 하나를 그린다. 줄 번호 칸(예전·지금 줄 번호와 표)은 화면에만 보이고 고른 글에는 들지 않는다. */
  function diffRowEl(row, digits, dressed) {
    const el = document.createElement('div');
    el.className = 'dl ' + row.kind;
    if (row.n) el.dataset.n = row.n;
    if (row.h) el.dataset.h = row.h;
    const pad = (value) => String(value ?? '').padStart(digits, ' ');
    el.dataset.g = row.kind === 'note' ? pad('') + ' ' + pad('') + '  ' : pad(row.o) + ' ' + pad(row.n) + ' ' + (row.kind === 'add' ? '+' : row.kind === 'del' ? '−' : ' ');
    fillLine(el, row.text, dressed ? row.tok : null);
    return el;
  }

  /** 접어 둔 바뀌지 않은 줄들(rows[from..to))을 대신하는 한 줄. 누르면 펴진다. */
  function diffFoldEl(from, to) {
    const rows = diffModel.rows;
    const el = make('div', 'dl-fold', '⋯ 바뀌지 않은 ' + (to - from) + '줄 (' + rows[from].n + '–' + rows[to - 1].n + ')');
    el.dataset.from = from;
    el.dataset.to = to;
    el.dataset.first = rows[from].n;
    el.dataset.last = rows[to - 1].n;
    el.title = '누르면 펼칩니다';
    return el;
  }

  /** 접힌 곳을 편다: 그 자리에 줄들을 그려 넣는다. 다시 그려도 펴 둔 채로 남게 적어 둔다. */
  function openFold(fold) {
    if (!diffModel || !fold?.isConnected) return;
    const from = Number(fold.dataset.from), to = Number(fold.dataset.to);
    (current.diffOpen ||= new Set()).add(diffModel.rows[from].n);
    fold.replaceWith(...diffModel.rows.slice(from, to).map((row) => diffRowEl(row, diffModel.digits, true)));
  }

  /** 차이의 위쪽 줄: 파일의 종류(고친·추가한·삭제한 파일), 더한·지운 줄 수, 이전·다음 바뀐 곳, 모두 펼치기, 코드로 보기. */
  function renderDiffHead(tab, model) {
    const change = git.files.get(lower(tab.path));
    const label = CHANGE_NAMES[model.kind] + (model.kind === 'mod' && change?.status && change.status !== '수정' ? ' (' + change.status + ')' : '');
    const kind = make('b', 'code-diff-kind ' + model.kind, label);
    const note = make('span', 'code-diff-note', '바뀐 곳 ' + model.places + '곳');
    note.title = relative(tab.path) + '\nCtrl+클릭: 그 줄을 코드에서 보기';
    $diffHead.replaceChildren(
      kind,
      make('span', 'code-hunk-add', '+' + model.plus),
      make('span', 'code-hunk-del', '−' + model.minus),
      note,
      button('↑', '이전 바뀐 곳 (Shift+F7)', () => stepChange(-1)),
      button('↓', '다음 바뀐 곳 (F7)', () => stepChange(1)),
      button(tab.diffAll ? '바뀐 곳만' : '모두 펼치기', tab.diffAll ? '바뀐 곳 주변만 보기' : '접힌 줄 모두 펼치기', () => {
        const top = topLine();
        tab.diffAll = !tab.diffAll;
        tab.diffOpen = new Set();
        renderDiff();
        scrollToLine(top, false);
      }),
      button('코드로 보기', 'F8', () => setDiff(false)),
    );
  }
  keepFocus($diffHead, $scroll);

  /** 지금 탭의 차이를 그린다. */
  function renderDiff() {
    const tab = current;
    if (!tab?.lines) { $diff.replaceChildren(); diffModel = null; return; }
    const model = diffRows(tab);
    const rows = model.rows;
    model.digits = Math.max(3, String(tab.lines.length + model.minus).length); // 예전 줄 번호는 지금 줄 수 + 지운 줄 수를 넘지 않는다
    diffModel = model;
    // 바뀐 곳에서 가까운 줄만 남기고, 멀리 있는 바뀌지 않은 줄은 접는다.
    const near = new Uint8Array(rows.length);
    rows.forEach((row, i) => {
      if (row.kind === 'ctx') return;
      for (let k = Math.max(0, i - DIFF_CONTEXT); k <= Math.min(rows.length - 1, i + DIFF_CONTEXT); k += 1) near[k] = 1;
    });
    const out = [];
    const notes = [];
    if (!model.places && model.kind === 'mod') {
      notes.push(diffs.cut
        ? '줄 단위로 바뀐 곳을 찾지 못했습니다.'
        : '줄 단위로 바뀐 곳이 없습니다.');
    }
    if (model.empty) notes.push('빈 파일입니다.');
    let drawn = 0;
    for (let i = 0; i < rows.length;) {
      if (drawn >= MAX_DIFF_ROWS) { notes.push('변경 내용이 길어 앞의 ' + MAX_DIFF_ROWS.toLocaleString('ko-KR') + '줄만 표시합니다. 전체는 [코드로 보기]에서 보세요.'); break; }
      if (rows[i].kind === 'ctx' && !near[i]) {
        let j = i;
        while (j < rows.length && rows[j].kind === 'ctx' && !near[j]) j += 1;
        if (j - i >= DIFF_FOLD_MIN && !tab.diffAll && !tab.diffOpen?.has(rows[i].n)) {
          out.push(diffFoldEl(i, j));
          drawn += 1;
          i = j;
          continue;
        }
        for (; i < j && drawn < MAX_DIFF_ROWS; i += 1, drawn += 1) out.push(diffRowEl(rows[i], model.digits, drawn < MAX_DIFF_DRESSED));
        continue;
      }
      out.push(diffRowEl(rows[i], model.digits, drawn < MAX_DIFF_DRESSED));
      drawn += 1;
      i += 1;
    }
    $diff.replaceChildren(...notes.map((text) => make('div', 'dl-note', text)), ...out);
    $diff.dataset.notes = notes.length;
    renderDiffHead(tab, model);
  }

  /** 지금 줄 번호가 그 값인 차이의 줄(접힌 곳 안에 있으면 그곳을 편 뒤에). 없으면 null. */
  function diffRowOf(line) {
    const find = () => $diff.querySelector('.dl[data-n="' + line + '"]');
    let el = find();
    if (el) return el;
    for (const fold of $diff.querySelectorAll('.dl-fold')) {
      if (Number(fold.dataset.first) <= line && line <= Number(fold.dataset.last)) { openFold(fold); el = find(); break; }
    }
    return el;
  }
  /**
   * 그 줄이 차이 화면에서 몇 번째 줄 자리에 놓였는지(스크롤 자리를 셈한다. 모든 줄의 높이가 같다). 그리지 못한 줄이면 -1.
   * `open`이면 접힌 곳 안의 줄일 때 그곳을 편다(그 줄로 건너갈 때). 아니면 펴지 않고 접힌 곳의 자리를 준다:
   * 보던 자리를 되찾는 것(탭을 오갈 때, 보는 방식을 바꿀 때)만으로 접어 둔 곳이 펴지지 않게 한다.
   */
  function diffRowIndex(line, open) {
    let el = open ? diffRowOf(line) : $diff.querySelector('.dl[data-n="' + line + '"]');
    if (!el && !open) {
      el = [...$diff.querySelectorAll('.dl-fold')].find((fold) => Number(fold.dataset.first) <= line && line <= Number(fold.dataset.last)) || null;
    }
    return el ? Array.prototype.indexOf.call($diff.children, el) : -1;
  }
  /** 차이 화면의 맨 윗줄에 보이는 지금 줄 번호(지운 줄·접힌 곳이면 그 아래의 첫 줄). */
  function diffTopLine() {
    const kids = $diff.children;
    for (let i = Math.min(topRow(), Math.max(0, kids.length - 1)); i < kids.length; i += 1) {
      const el = kids[i];
      if (el.dataset.n) return Number(el.dataset.n);
      if (el.dataset.first) return Number(el.dataset.first);
    }
    return current?.lines?.length || 1;
  }
  /** 그 바뀐 곳(hunk.line)의 줄들로 가서 잠깐 표시한다. 지운 줄부터 보이게 한다. */
  function diffGoHunk(line) {
    const els = [...$diff.querySelectorAll('.dl[data-h="' + line + '"]')];
    if (!els.length) return false; // 차이에 다 그리지 못한 곳
    const top = Array.prototype.indexOf.call($diff.children, els[0]) * lineHeight();
    const live = visibleNow();
    const now = live ? $scroll.scrollTop : heldScroll ?? lastScroll;
    const view = live ? $scroll.clientHeight : 600;
    if (!(top >= now + lineHeight() * 2 && top <= now + view - lineHeight() * 6)) {
      const target = Math.max(0, top - view / 4);
      heldScroll = null;
      lastScroll = target;
      if (live) $scroll.scrollTop = target;
    }
    for (const el of els) {
      el.classList.remove('flash');
      void el.offsetWidth;
      el.classList.add('flash');
      setTimeout(() => el.classList.remove('flash'), 1400);
    }
    return true;
  }

  /**
   * 지금 탭을 차이로 보일지 코드 그대로 보일지 정해 화면을 맞춘다: 차이 보기가 켜져 있고 바뀐 파일이면 차이로, 아니면 코드로.
   * 보는 방식이 바뀌면 보던 줄을 지킨다.
   */
  function syncView() {
    const want = diffOn && diffable(current);
    const was = diffShown();
    const line = current?.lines ? topLine() : 1;
    $code.hidden = !current?.lines || want;
    $diff.hidden = !want;
    $diffHead.hidden = !want;
    $diffBtn.classList.toggle('on', diffOn);
    if (want) renderDiff(); else { $diff.replaceChildren(); diffModel = null; }
    if (was !== want && current?.lines) scrollToLine(line, false);
    drawPeek();
  }

  /** 차이 보기를 켜거나 끈다([차이] 단추, F8, [코드로 보기]). */
  function setDiff(on) {
    diffOn = !!on;
    syncView();
    onChange();
    if (!current) setStatus(diffOn ? '비교 보기를 켰습니다.' : '비교 보기를 껐습니다.');
    else if (diffOn && !diffable(current)) setStatus('비교 보기를 켰습니다. 이 파일은 바뀐 곳이 없습니다.');
    else setStatus(diffOn ? '비교 보기를 켰습니다 (F7: 다음 바뀐 곳)' : '비교 보기를 껐습니다.');
  }

  $diff.addEventListener('click', (ev) => {
    const fold = ev.target.closest?.('.dl-fold');
    if (fold) { openFold(fold); return; }
    const row = ev.target.closest?.('.dl');
    const line = Number(row?.dataset.n) || 0;
    if (!line) return;
    // Ctrl+클릭: 그 줄을 코드 그대로 보기에서 본다(거기서 정의로 가기 등을 쓴다).
    if (ev.ctrlKey) { ev.preventDefault(); remember(); setDiff(false); jump({ line }); return; }
    if (!selected()) { caret = { line, col: 0 }; renderCrumbs(); } // F7·Shift+F7이 여기서부터 이어진다
  });
  $diff.addEventListener('contextmenu', (ev) => {
    ev.preventDefault();
    ev.stopPropagation();
    if (!current) return;
    const row = ev.target.closest?.('.dl');
    const line = Number(row?.dataset.n) || 0;
    const hunk = row?.dataset.h ? hunkAt(current.path, Number(row.dataset.h)) : null;
    const picked = selected();
    const path = current.path;
    showMenu(ev, [
      ...(picked ? [{ label: '선택한 텍스트 복사  (Ctrl+C)', action: () => copyText(picked) }] : []),
      ...(line ? [{ label: line + '번째 줄을 코드에서 보기  (Ctrl+클릭)', action: () => { remember(); setDiff(false); jump({ line }); } }] : []),
      ...(hunk ? [
        ...(hunk.old.length ? [{ label: '이전 내용 복사', action: () => copyText(hunk.old.join('\n')) }] : []),
        { label: 'Claude에 넣기: 이 바뀐 곳', action: () => changeText(path, hunk).then((text) => api.toClaude?.(item, text, ev)) },
      ] : []),
      { label: 'Claude에 넣기 (경로)', action: () => api.toClaude?.(item, relative(path) + ' ', ev) },
      { label: '코드로 보기  (F8)', action: () => setDiff(false) },
      { label: '경로 복사', action: () => copyText(path) },
      { label: '탐색기에서 보기', action: () => outside(path) },
    ]);
  });

  // ── 파일 열기와 그리기 ──

  const lineEl = (line) => $code.children[Math.floor((line - 1) / CHUNK)]?.children[(line - 1) % CHUNK] || null;

  /** 줄 하나의 내용을 그린다: 강조 조각은 span으로, 나머지는 글자 그대로. */
  function fillLine(el, text, tokens) {
    if (!tokens?.length) { el.textContent = text; return; }
    const parts = [];
    let at = 0;
    for (const [from, to, kind] of tokens) {
      if (from > at) parts.push(text.slice(at, from));
      const span = document.createElement('span');
      span.className = `t-${kind}`;
      span.textContent = text.slice(from, to);
      parts.push(span);
      at = to;
    }
    if (at < text.length) parts.push(text.slice(at));
    el.replaceChildren(...parts);
  }

  /** 화면 가까이 온 덩이를 강조해 그린다(처음에는 글자만 넣어 둔다). */
  const dresser = new IntersectionObserver((entries) => {
    let dressed = false;
    for (const entry of entries) {
      if (!entry.isIntersecting || entry.target.dataset.dressed) continue;
      dress(entry.target);
      dressed = true;
    }
    if (dressed) repaint();
  }, { root: $scroll, rootMargin: '900px 0px' });

  function dress(chunk) {
    const tab = current;
    if (!tab?.tokens || chunk.dataset.dressed) return;
    chunk.dataset.dressed = '1';
    const first = Number(chunk.dataset.first);
    for (let i = 0; i < chunk.children.length; i++) fillLine(chunk.children[i], tab.lines[first + i], tab.tokens[first + i]);
  }

  /**
   * 함수·메서드를 선언한 이름을 "선언"의 색으로 칠한다. 글자만 보는 강조기는 `fn 이름`·`def 이름`처럼 앞에 낱말이 붙는 언어에서만
   * 선언을 알아보므로(Java·C·TypeScript의 메서드 선언은 부르는 곳과 같은 색이 된다), 구조에서 읽은 자리로 다시 칠한다.
   */
  function markDefs(tab) {
    if (!tab.tokens) return;
    let redrawn = false;
    for (const def of tab.outline || []) {
      if (!['function', 'method', 'constructor'].includes(def.kind)) continue;
      const token = tab.tokens[def.line - 1]?.find((each) => each[0] === def.col);
      if (!token || token[2] !== 'call') continue;
      token[2] = 'def';
      const el = tab === current ? lineEl(def.line) : null;
      if (el?.parentElement?.dataset.dressed) { fillLine(el, tab.lines[def.line - 1], tab.tokens[def.line - 1]); redrawn = true; }
    }
    if (redrawn) repaint(); // 다시 그린 줄에 걸려 있던 표시(찾은 곳, 같은 이름)를 다시 건다
  }

  function renderCode(tab) {
    dresser.disconnect();
    const chunks = [];
    const total = tab.lines.length;
    const height = lineHeight();
    $code.style.setProperty('--digits', String(Math.max(3, String(total).length)));
    for (let first = 0; first < total; first += CHUNK) {
      const chunk = make('div', 'code-chunk');
      chunk.dataset.first = first;
      const count = Math.min(CHUNK, total - first);
      chunk.style.containIntrinsicBlockSize = `auto ${count * height}px`;
      for (let i = 0; i < count; i++) {
        const el = document.createElement('div');
        el.className = 'cl';
        el.dataset.n = first + i + 1;
        el.textContent = tab.lines[first + i];
        chunk.append(el);
      }
      chunks.push(chunk);
    }
    $code.replaceChildren(...chunks);
    $code.classList.toggle('deleted', !!tab.deleted); // 지워진 파일의 이전 내용
    if (tab.tokens) for (const chunk of chunks) dresser.observe(chunk);
    applyMarks(tab);
    drawPeek(); // 줄 높이가 바뀌었을 수 있다(글꼴): 이전 내용 창을 제자리에 다시 놓는다
  }

  async function read(path) {
    const file = await invoke('reader_read', { path });
    const lines = file.text.split('\n');
    if (lines.length > 1 && lines[lines.length - 1] === '') lines.pop();
    const lang = langOf(path);
    const tokens = lines.length <= MAX_HIGHLIGHT_LINES && lang !== 'plain' ? tokenize(lang, lines) : null;
    return { lines, lang, tokens, modified: file.modified, bytes: file.bytes };
  }

  /** 지워진 파일의 지우기 전 내용(바뀐 곳에 담겨 온 지운 줄들). 지워진 파일이 아니면 null. */
  function deletedContent(path) {
    const file = diffs.files.get(lower(path));
    if (!file?.deleted) return null;
    const lines = file.hunks.flatMap((hunk) => hunk.old);
    if (!lines.length) return null;
    if (file.hunks.some((hunk) => hunk.old_cut)) lines.push('… (삭제된 파일이 길어 여기까지만 표시합니다)');
    const lang = langOf(path);
    return { lines, lang, tokens: lang !== 'plain' ? tokenize(lang, lines) : null, modified: 0, gone: true, deleted: true };
  }

  /** 파일을 연다(이미 열려 있으면 그 탭으로 간다). `at`을 주면 그 줄·칸으로 가고 잠깐 표시한다. */
  async function openFile(path, at = null, { record = true } = {}) {
    path = norm(path);
    if (record) remember();
    const mine = epoch, seq = ++openSeq;
    const same = (other) => lower(other.path) === lower(path);
    let tab = tabs.find(same);
    if (tab && !tab.lines) {
      // 볼 수 없는 탭으로 열려 있었는데 지워진 파일이면 지우기 전의 내용으로 채운다.
      const before = deletedContent(path);
      if (before) Object.assign(tab, before, { missing: '' });
    }
    if (!tab) {
      // 같은 파일을 읽는 중이면 그 읽기를 함께 기다린다.
      let pending = opening.get(lower(path));
      if (!pending) {
        pending = (async () => {
          const fresh = { path, lines: null, tokens: null, lang: langOf(path), modified: 0, top: 1, outline: [], marks: new Map(), usedAt: 0, missing: '' };
          try {
            Object.assign(fresh, await read(path));
          } catch (err) {
            // 지워진 파일(git 기준)은 지우기 전의 내용을 보여 준다.
            const before = deletedContent(path);
            if (before) Object.assign(fresh, before);
            else fresh.missing = String(err);
          }
          return fresh;
        })();
        opening.set(lower(path), pending);
        pending.finally(() => opening.delete(lower(path)));
      }
      const fresh = await pending;
      if (disposed || mine !== epoch) return; // 그사이 프로젝트 폴더를 바꿨다
      tab = tabs.find(same);
      if (!tab) {
        tab = fresh;
        tabs.push(tab);
        while (tabs.length > MAX_TABS) {
          const oldest = tabs.filter((other) => other !== tab && other !== current).sort((a, b) => a.usedAt - b.usedAt)[0];
          if (!oldest) break;
          tabs = tabs.filter((other) => other !== oldest);
        }
      }
    }
    // 그사이 다른 파일을 열었으면 이 파일은 탭에만 올린다(나중에 연 것이 보여야 한다).
    if (seq !== openSeq) { renderTabs(); return; }
    await show(tab, at);
  }

  async function show(tab, at = null) {
    // 이미 보고 있는 파일: 다시 그리지 않는다(보던 자리를 지킨다). 갈 자리를 줬으면 그리로 간다.
    if (tab === current && tab.lines && $code.childElementCount) {
      tab.usedAt = Date.now();
      if (at) { scrollToLine(at.line, true); flash(at); }
      return;
    }
    if (current && current !== tab) current.top = topLine();
    if (current !== tab) restUntil = 0; // 쉬는 시간은 앞의 파일 때문에 정한 것이다
    current = tab;
    tab.usedAt = Date.now();
    caret = null;
    if (peek && !samePath(peek.path, tab.path)) { peek = null; markPeekRow(false); } // 다른 파일로 왔다
    if (tab.deleted) setStatus(`삭제된 파일의 이전 내용입니다: ${relative(tab.path)}`);
    clearMarks();
    renderTabs();
    $empty.hidden = !!tab.lines;
    $code.hidden = !tab.lines;
    if (!tab.lines) {
      drawPeek(); // 줄이 없는 화면에는 이전 내용 창을 두지 않는다
      $empty.replaceChildren(make('b', '', '이 파일은 볼 수 없습니다'), make('span', '', tab.missing || ''), button('탐색기에서 보기', '', () => outside(tab.path)));
      $code.replaceChildren();
    } else {
      renderCode(tab);
    }
    syncView(); // 바뀐 파일이고 차이 보기가 켜져 있으면 차이로, 아니면 코드로
    if (tab.lines) {
      scrollToLine(at?.line || tab.top, !!at);
      if (at) flash(at);
    }
    renderCrumbs();
    renderTree();
    revealInTree(tab.path);
    onChange();
    if (findOpen) runFind(true);
    // 구조와 바뀐 줄은 뒤이어 읽는다(읽지 못한 파일은 구조도 묻지 않는다).
    if (tab.lines) invoke('code_outline', { path: tab.path }).then((outline) => { tab.outline = outline; markDefs(tab); if (current === tab) { renderOutline(); renderCrumbs(); } }).catch(() => {});
    loadMarks(tab).then(() => applyMarks(tab));
    renderOutline();
    // 다른 탭을 보는 동안 밖에서 고쳐졌을 수 있다. 다음 살핌을 기다리지 않고 바로 견준다.
    if (tab.lines) check();
  }

  function closeTab(tab) {
    closeTabs([tab]);
  }

  /** 탭을 여럿 한 번에 닫는다. 보던 탭이 닫히면 남은 탭 가운데 가까운 것(오른쪽 먼저)을 보인다. */
  function closeTabs(closing) {
    const drop = new Set(closing.filter((tab) => tabs.includes(tab)));
    if (!drop.size) return;
    const at = tabs.indexOf(current);
    const next = current && drop.has(current)
      ? tabs.slice(at + 1).find((tab) => !drop.has(tab)) || tabs.slice(0, at).reverse().find((tab) => !drop.has(tab))
      : null;
    const closedCurrent = !!current && drop.has(current);
    tabs = tabs.filter((tab) => !drop.has(tab));
    if (closedCurrent) {
      current = null;
      if (next) return void show(next);
      closePeek();
      clearMarks();
      $code.replaceChildren();
      $code.hidden = true;
      syncView();
      $empty.hidden = false;
      welcome();
      renderCrumbs();
      renderOutline();
    }
    renderTabs();
    renderTree();
    onChange();
  }

  function welcome() {
    $empty.replaceChildren(
      make('b', '', '왼쪽 트리에서 파일을 선택하세요'),
      make('span', '', 'Ctrl+P: 파일 찾기 · Ctrl+T: 심벌 찾기 · Ctrl+Shift+F: 전체에서 찾기'),
      make('span', '', 'Ctrl+클릭·F12: 정의로 이동 · Alt+F7: 사용처 찾기 · Alt+←/→: 뒤로·앞으로'),
    );
  }

  function renderTabs() {
    const names = tabNames(tabs.map((tab) => tab.path));
    $tabs.replaceChildren(...tabs.map((tab, at) => {
      const el = make('div', `code-tab${tab === current ? ' on' : ''}`);
      const status = statusClass(tab.path);
      if (status) el.classList.add(status);
      if (tab.gone) el.classList.add('gone'); // 파일이 없어졌다(보던 내용은 그대로 둔다)
      el.append(fileIcon(tab.path), make('span', '', names[at]));
      const close = make('button', 'close', '×');
      close.title = '닫기 (가운데 버튼 클릭)';
      close.onclick = (ev) => { ev.stopPropagation(); closeTab(tab); };
      el.append(close);
      el.title = tab.path;
      el.onclick = () => { if (tab !== current) { remember(); show(tab); } };
      el.onauxclick = (ev) => { if (ev.button === 1) { ev.preventDefault(); closeTab(tab); } };
      el.oncontextmenu = (ev) => { ev.preventDefault(); ev.stopPropagation(); tabMenu(tab, ev); };
      return el;
    }));
    showTab();
  }

  /** 지금 탭이 탭 줄에 보이게 스크롤한다. 가려진 동안에는 듣지 않으므로 다시 보일 때도 부른다. */
  const showTab = () => $tabs.querySelector('.code-tab.on')?.scrollIntoView({ block: 'nearest', inline: 'nearest' });

  /** 탭의 오른쪽 클릭 메뉴: 탭을 닫는 여러 방법과 그 파일의 경로를 쓰는 일. 닫을 것이 없는 줄은 내지 않는다. */
  function tabMenu(tab, ev) {
    const at = tabs.indexOf(tab);
    if (at < 0) return;
    const left = tabs.slice(0, at), right = tabs.slice(at + 1);
    // git 기준으로 바뀌지 않은 파일(고치지도 새로 만들지도 않은 것). 바뀐 파일만 남겨 두고 볼 때 쓴다.
    // 프로젝트 밖의 파일은 바뀌었는지 알 수 없으니 치지 않는다(닫지 않는다).
    const unchanged = git.root ? tabs.filter((other) => lower(other.path).startsWith(rootPrefix()) && !statusClass(other.path)) : [];
    const inProject = lower(tab.path).startsWith(rootPrefix());
    const items = [{ label: '탭 닫기', action: () => closeTabs([tab]) }];
    if (left.length + right.length) items.push({ label: `다른 탭 모두 닫기 (${left.length + right.length}개)`, action: () => closeTabs([...left, ...right]) });
    if (left.length && right.length) {
      items.push({ label: `왼쪽 탭 모두 닫기 (${left.length}개)`, action: () => closeTabs(left) });
      items.push({ label: `오른쪽 탭 모두 닫기 (${right.length}개)`, action: () => closeTabs(right) });
    }
    if (unchanged.length && unchanged.length < tabs.length) items.push({ label: `바뀌지 않은 파일의 탭 닫기 (${unchanged.length}개)`, action: () => closeTabs(unchanged) });
    if (tabs.length > 1) items.push({ label: `모든 탭 닫기 (${tabs.length}개)`, action: () => closeTabs(tabs) });
    items.push({ caption: '이 파일' });
    if (inProject && !changedOnly && !tab.gone) {
      items.push({
        label: '트리에서 보기',
        action: async () => {
          focusedPath = lower(tab.path);
          await revealInTree(tab.path);
          $tree.querySelector('.code-row.focus')?.scrollIntoView({ block: 'nearest' });
        },
      });
    }
    items.push(
      { label: '경로 복사', action: () => copyText(tab.path) },
      ...(inProject ? [{ label: '프로젝트 기준 경로 복사', action: () => copyText(relative(tab.path)) }] : []),
      { label: 'Claude에 넣기 (경로)', action: () => api.toClaude?.(item, `${inProject ? relative(tab.path) : tab.path} `, ev) },
      { label: '탐색기에서 보기', action: () => outside(tab.path) },
    );
    showMenu(ev, items);
  }

  /** 그 줄을 감싸고 있는 정의들(바깥 것부터). */
  function enclosing(tab, line) {
    const chain = [];
    for (const def of tab?.outline || []) {
      if (def.line > line) break;
      while (chain.length && chain[chain.length - 1].depth >= def.depth) chain.pop();
      const holds = !['field', 'variant', 'constant', 'variable', 'id', 'selector', 'heading', 'section'].includes(def.kind) && (def.end ?? def.line) >= line;
      if (holds || def.line === line) chain.push(def);
    }
    return chain;
  }

  function renderCrumbs() {
    if (!current) { $crumbs.replaceChildren(); return; }
    const parts = relative(current.path).split('/').map((part) => make('span', 'crumb', part));
    const line = caret?.line || topLine();
    for (const def of enclosing(current, line).slice(-3)) {
      const crumb = make('span', 'crumb sym', `${KIND_ICONS[def.kind] || '·'} ${def.name}`);
      crumb.title = `${KIND_NAMES[def.kind] || def.kind} ${def.name} — ${def.line}번째 줄`;
      crumb.onclick = () => { remember(); jump({ line: def.line, col: def.col, len: def.name.length }); };
      parts.push(crumb);
    }
    const info = make('span', 'crumb info', `${LANG_NAMES[current.lang] || ''}${current.lines ? ` · ${current.lines.length}줄` : ''}${caret ? ` · ${caret.line}:${caret.col + 1}` : ''}`);
    $crumbs.replaceChildren(...parts, info);
  }

  function renderOutline() {
    const defs = current?.outline || [];
    $outlineHead.textContent = `구조${defs.length ? ` (${defs.length})` : ''}`;
    const least = defs.reduce((low, def) => Math.min(low, def.depth), 99);
    $outline.replaceChildren(...defs.slice(0, 2000).map((def) => {
      const row = make('div', `code-sym k-${def.kind}`);
      row.style.paddingLeft = `${8 + (def.depth - least) * 12}px`;
      row.append(make('span', 'code-kind', KIND_ICONS[def.kind] || '·'), make('span', 'code-name', def.name));
      row.title = `${KIND_NAMES[def.kind] || def.kind} ${def.container ? `${def.container}.` : ''}${def.name} — ${def.line}번째 줄`;
      row.onclick = () => { remember(); jump({ line: def.line, col: def.col, len: def.name.length }); };
      return row;
    }));
    if (!defs.length) $outline.append(make('div', 'code-note-row', current ? '찾은 정의가 없습니다.' : ''));
  }

  // ── 자리: 스크롤, 화면의 글자 ↔ 줄·칸 ──

  /** 줄 하나의 높이(픽셀). 스타일에서 읽는다: 화면 밖의 덩이는 그려지지 않아 재 볼 수 없다. */
  const lineHeight = () => parseFloat(getComputedStyle($code).lineHeight) || 19;
  /** 지금 정말 보이는지(숨겨진 직후에는 `shown`이 아직 참일 수 있다). */
  const visibleNow = () => shown && heldScroll == null && $scroll.clientHeight > 0;
  const topRow = () => Math.max(0, Math.floor((visibleNow() ? $scroll.scrollTop : heldScroll ?? lastScroll) / lineHeight()));
  const topLine = () => (!current?.lines ? 1 : diffShown() ? diffTopLine() : topRow() + 1);

  /** 그 줄이 보이게 한다. `center`이면 화면 가운데쯤에 오게 한다(멀리서 건너올 때). */
  function scrollToLine(line, center) {
    if (!current?.lines) return;
    const height = lineHeight();
    line = Math.max(1, Math.min(current.lines.length, line));
    // 차이 보기에서는 그 줄이 놓인 자리(지운 줄·접힌 곳이 끼어 있다)로 간다. 그 줄로 건너가는 것이면(center) 접힌 곳을 먼저 편다.
    const row = diffShown() ? diffRowIndex(line, center) : line - 1;
    if (row < 0) return; // 차이에 다 그리지 못한 줄(아주 긴 차이의 뒤쪽): 자리를 옮기지 않는다
    const top = row * height;
    // 숨겨져 있는 동안에는 화면의 스크롤 자리를 읽고 쓸 수 없다. 기억해 둔 자리(lastScroll)로 셈하고, 보일 때 그 자리로 간다.
    const live = shown && $scroll.clientHeight > 0;
    const view = live ? $scroll.clientHeight : 0;
    const now = live ? $scroll.scrollTop : heldScroll ?? lastScroll;
    let target = top;
    if (center) {
      if (view && top >= now + height * 2 && top <= now + view - height * 4) return; // 이미 보인다
      target = Math.max(0, top - (view || 600) / 3);
    }
    heldScroll = null; // 새로 갈 자리를 정했다: 배치를 바꾸기 전에 적어 둔 자리는 버린다
    lastScroll = target;
    if (live) $scroll.scrollTop = target;
  }

  /** 줄 안의 글자 자리를 화면의 글자 마디와 그 안의 자리로 바꾼다. */
  function nodeAt(el, col) {
    const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
    let left = col, last = null;
    while (walker.nextNode()) {
      last = walker.currentNode;
      if (left <= last.length) return [last, left];
      left -= last.length;
    }
    return last ? [last, last.length] : [el, 0];
  }

  function rangeOf(line, col, len) {
    const el = lineEl(line);
    if (!el) return null;
    try {
      const range = document.createRange();
      range.setStart(...nodeAt(el, col));
      range.setEnd(...nodeAt(el, col + len));
      return range;
    } catch {
      return null;
    }
  }

  /** 마우스 자리의 줄과 칸. 코드 밖이면 null. */
  function pointAt(ev) {
    const found = document.caretPositionFromPoint
      ? (() => { const pos = document.caretPositionFromPoint(ev.clientX, ev.clientY); return pos && { node: pos.offsetNode, offset: pos.offset }; })()
      : (() => { const range = document.caretRangeFromPoint?.(ev.clientX, ev.clientY); return range && { node: range.startContainer, offset: range.startOffset }; })();
    const el = (found?.node?.nodeType === 3 ? found.node.parentElement : found?.node)?.closest?.('.cl');
    if (!el || !$code.contains(el)) return null;
    let col = found.node.nodeType === 3 ? found.offset : 0;
    const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
    while (walker.nextNode() && walker.currentNode !== found.node) col += walker.currentNode.length;
    return { line: Number(el.dataset.n), col };
  }

  /** 그 자리의 이름(식별자). 없으면 null. */
  function wordAt(line, col) {
    const text = current?.lines?.[line - 1];
    if (text == null) return null;
    const wide = wordPattern(current.lang);
    const narrow = wide.test('-') ? /[A-Za-z0-9_$-]/ : /[A-Za-z0-9_$]/;
    let from = Math.min(col, text.length), to = from;
    if (!wide.test(text[from] || '') && from > 0 && wide.test(text[from - 1])) { from -= 1; to = from; }
    if (!wide.test(text[from] || '')) return null;
    // 누른 글자가 영문·숫자면 영문·숫자가 이어진 데까지만 이름이다. 한글 같은 글자 위에서 누르면 그 글자들도 이름으로 본다.
    const isWord = narrow.test(text[from]) ? narrow : wide;
    while (from > 0 && isWord.test(text[from - 1])) from -= 1;
    while (to < text.length && isWord.test(text[to])) to += 1;
    // 이름 양끝의 `-`는 이름이 아니다(CSS·HTML에서만 `-`를 이름의 글자로 본다).
    let word = text.slice(from, to);
    while (word.startsWith('-') && !word.startsWith('--')) { word = word.slice(1); from += 1; }
    while (word.endsWith('-')) { word = word.slice(0, -1); to -= 1; }
    if (!word || /^\d+$/.test(word)) return null;
    return { word, line, from, to };
  }

  /** 그 낱말의 앞뒤에 붙으면 "다른 이름의 일부"가 되는 글자. 영문 이름이면 영문·숫자만 본다(앱의 쓰는 곳 찾기와 같게). */
  function edgePattern(word) {
    const wide = wordPattern(current.lang);
    // eslint-disable-next-line no-control-regex
    if (/[^\x00-\x7f]/.test(word)) return wide;
    return wide.test('-') ? /[A-Za-z0-9_$-]/ : /[A-Za-z0-9_$]/;
  }

  /** 그 자리가 주석이나 문자열 안인지(강조 조각으로 안다). */
  function inQuiet(line, col) {
    const token = current?.tokens?.[line - 1]?.find(([from, to]) => col >= from && col < to);
    return !!token && ['com', 'doc', 'str'].includes(token[2]);
  }

  // ── 표시(찾은 곳, 같은 이름) ──

  const marks = { hit: [], cur: [], same: [], link: [] };
  painted.set(marks, marks);
  let sameWord = '';

  function clearMarks() {
    sameWord = '';
    findHits = [];
    marks.hit = marks.cur = marks.same = marks.link = [];
    paint();
  }

  /** 덩이를 새로 그렸거나 내용이 바뀌었으면 표시를 다시 만든다(글자 마디가 바뀌어 예전 표시는 쓸 수 없다). */
  function repaint() {
    // 한 줄이 아주 길면(한 줄로 줄인 CSS·JSON) 표시 하나하나를 그리는 데 줄 길이만큼 걸린다. 그런 줄에 표시 수천 개를 걸면
    // 화면이 멈추므로, 긴 줄에는 "지금 자리" 하나만 표시한다(찾은 개수와 넘겨 보기는 그대로 된다).
    const short = (line) => (current?.lines?.[line - 1]?.length || 0) <= MAX_MARK_LINE;
    marks.hit = findHits.filter((hit) => short(hit.line)).map((hit) => rangeOf(hit.line, hit.col, hit.len)).filter(Boolean);
    const now = findHits[findAt];
    marks.cur = now ? [rangeOf(now.line, now.col, now.len)].filter(Boolean) : [];
    marks.same = [];
    if (sameWord && current?.lines) {
      const isWord = edgePattern(sameWord);
      current.lines.forEach((text, index) => {
        if (text.length > MAX_MARK_LINE) return;
        for (let at = text.indexOf(sameWord); at >= 0 && marks.same.length < 3000; at = text.indexOf(sameWord, at + sameWord.length)) {
          if (isWord.test(text[at - 1] || '') || isWord.test(text[at + sameWord.length] || '')) continue;
          const range = rangeOf(index + 1, at, sameWord.length);
          if (range) marks.same.push(range);
        }
      });
    }
    paint();
  }

  /** 건너온 자리를 잠깐 표시한다. */
  const flashing = new WeakMap(); // 표시 중인 줄 → 표시를 거둘 타이머
  function flash({ line, col = 0, len = 0 }) {
    const el = diffShown() ? diffRowOf(line) : lineEl(line);
    if (!el) return;
    // 같은 줄을 잇달아 표시하면(같은 줄로 다시 건너옴) 앞의 표시가 끝나며 새 표시를 지우지 않게, 앞의 것을 거두고 새로 시작한다.
    clearTimeout(flashing.get(el));
    el.classList.remove('flash');
    void el.offsetWidth; // 움직임을 처음부터 다시
    el.classList.add('flash');
    flashing.set(el, setTimeout(() => el.classList.remove('flash'), 1400));
    caret = { line, col };
    if (len) {
      const text = current.lines[line - 1] || '';
      sameWord = text.slice(col, col + len);
      repaint();
    }
    if ((col || len) && !diffShown()) {
      revealAcross(line, col, len);
      // 방금 그린 화면은 한두 틀 뒤에야 줄의 너비가 잡힌다(화면 밖 덩이는 그리기를 미룬다). 그때 한 번 더 맞춘다.
      const tab = current;
      setTimeout(() => { if (current === tab && caret?.line === line && caret?.col === col) revealAcross(line, col, len); }, 90);
    }
    renderCrumbs();
  }

  /** 그 자리가 가로로도 보이게 한다(긴 줄의 오른쪽에 있으면 가로로 민다). */
  function revealAcross(line, col, len) {
    if (!visibleNow()) return;
    const rect = rangeOf(line, col, Math.max(1, len))?.getBoundingClientRect();
    if (!rect || (!rect.width && !rect.height)) return;
    const box = $scroll.getBoundingClientRect();
    const gutter = 80;
    if (rect.right > box.right - 24) $scroll.scrollLeft += rect.right - box.right + box.width / 3;
    else if (rect.left < box.left + gutter) $scroll.scrollLeft = Math.max(0, $scroll.scrollLeft - (box.left + gutter - rect.left) - box.width / 3);
  }

  function jump(at) {
    scrollToLine(at.line, true);
    flash(at);
  }

  // ── 오간 자리(뒤로·앞으로) ──

  const here = () => (current ? { path: current.path, line: caret?.line || topLine(), col: caret?.col || 0 } : null);
  function remember() {
    const spot = here();
    if (!spot) return;
    const last = back[back.length - 1];
    if (last && lower(last.path) === lower(spot.path) && Math.abs(last.line - spot.line) < 3) return;
    back.push(spot);
    if (back.length > MAX_HISTORY) back.shift();
    forward = [];
    refreshBar();
  }
  async function travel(step) {
    const [from, to] = step < 0 ? [back, forward] : [forward, back];
    const spot = from.pop();
    if (!spot) return setStatus(step < 0 ? '더 뒤로 갈 곳이 없습니다.' : '더 앞으로 갈 곳이 없습니다.');
    const now = here();
    if (now) to.push(now);
    await openFile(spot.path, { line: spot.line, col: spot.col }, { record: false });
    refreshBar();
  }

  // ── 정의로 가기, 쓰는 곳 찾기 ──

  /** 이름 앞에 붙은 것: `Type::name`·`obj.name`의 앞 이름. 없으면 빈 글. */
  function qualifier(found) {
    const before = current.lines[found.line - 1].slice(0, found.from);
    const m = /([A-Za-z_$][\w$]*)\s*(?:::|\.|->|\?\.)\s*$/.exec(before);
    return m ? m[1] : '';
  }

  /**
   * 이 파일 안에서 그 이름을 선언한 줄을 찾는다(지역 변수, 인자, import). `from`번째 줄부터 `until`번째 줄까지 훑는다
   * (`until`이 더 크면 아래로). `skip`은 누른 자리다(그 자리 자체는 선언으로 치지 않는다).
   */
  function localDeclaration(name, from, until = 1, skip = null) {
    const lang = current.lang;
    const esc = name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    const word = `(?<![\\w$])${esc}(?![\\w$])`;
    const patterns = [
      new RegExp(`(?<!&\\s{0,3})\\b(?:const|let|var|val|mut|auto|final)\\s+(?:mut\\s+)?${word}`), // const x, let mut x, val x (`&mut Type`은 선언이 아니다)
      new RegExp(`\\b(?:const|let|var|val)\\s*[\\[{(][^=]*${word}[^=]*[\\]})]\\s*=`),          // const { x } =, let (a, x) =
      new RegExp(`\\b(?:for|foreach)\\s*\\(?\\s*(?:(?:const|let|var|final|auto)\\s+)?(?:[\\w<>\\[\\]]+\\s+)?${word}\\s*(?:in\\b|of\\b|:|=)`), // for x in / for (const x of
      new RegExp(`\\b(?:fn|function|def|func|fun)\\b[^(]*\\([^)]*${word}\\s*[:,)=]`),           // 함수의 인자
      new RegExp(`\\((?:[^()]*[,(]\\s*)?(?:[\\w.<>\\[\\]?]+\\s+)?${word}\\s*(?:[:,=][^()]*)?\\)\\s*(?:=>|\\{|->|:)`), // (a, x) => / 메서드의 인자
      new RegExp(`${word}\\s*=>`),                                                            // x =>
      // Java의 람다: x -> (앞에 낱말이 붙은 것 — `case RED ->` — 은 선언이 아니다)
      ...(['java', 'kotlin', 'groovy'].includes(lang) ? [new RegExp(`(?<![\\w$.)\\]]\\s{0,8})${word}\\s*->`)] : []),
      // |x| (Rust의 클로저). 다른 언어의 `a || x || b`·`A | x | B`는 선언이 아니다.
      ...(lang === 'rust' ? [
        new RegExp(`(?:^|[^|])\\|(?:[^|]*[\\s,(&])?${word}(?:\\s*:[^|]*)?(?:\\s*,[^|]*)?\\|(?!\\|)`),
        // 무늬에서 꺼낸 이름: `Printer::Standard(ref mut p) =>`, `Some(x) =>`, `Config { name, .. } =>`
        // (부르는 식 `match Command::parse(input) {`, 인자로 넘긴 구조체 `f(Options { root })`는 무늬가 아니다: 무늬 뒤에는 =>·=·|·if가 온다.)
        new RegExp(`\\b[A-Z][\\w:]*\\s*\\((?:[^()]*[\\s,(&])?${word}\\s*(?:@[^()]*)?(?:,[^()]*)?\\)+\\s*(?:=>|=(?!=)|\\||if\\b)`),
        new RegExp(`\\b[A-Z][\\w:]*\\s*\\{(?:[^{}]*[\\s,:&])?${word}\\s*(?:,[^{}]*)?\\}\\s*\\)*\\s*(?:=>|=(?!=)|if\\b)`),
      ] : []),
      new RegExp(`\\bcatch\\s*\\(\\s*(?:[\\w.<>|\\s]+\\s)?\\s*${word}\\s*\\)`),              // catch (e), catch (IOException e)
      new RegExp(`\\b(?:try|using)\\s*\\((?:[^()=]*;\\s*)?(?:final\\s+)?(?:[\\w$.<>\\[\\], ?]+\\s+)?${word}\\s*=`), // try (Reader r = …), using (var x = …)
      new RegExp(`\\bexcept\\b[^:]*\\bas\\s+${word}`),                                        // except E as e
      new RegExp(`\\b(?:if|while)\\s+let\\b[^=]*${word}[^=]*=`),                              // if let Some(x) =
      new RegExp(`^\\s*(?:pub(?:\\([^)]*\\))?\\s+)?(?:import|use|from|export)\\b.*${word}`),     // 줄 머리의 import { x }, use a::x;
      // Type x = / Type x; (자료형을 앞에 적는 언어)
      ...(['python', 'yaml', 'json', 'css', 'markdown', 'toml', 'ini', 'shell', 'powershell'].includes(lang) ? [] : [
        new RegExp(`^\\s*(?!(?:return|throw|else|new|delete|case|yield|await|goto|import|package|in|not|and|or|typeof|void)\\b)(?:[A-Za-z_$][\\w$.<>\\[\\], ?]*\\s+)${word}\\s*(?:=[^=]|;)`),
      ]),
      // 선언하는 낱말 없이 값을 넣는 것이 곧 선언인 언어(Python, Go의 :=, 셸)
      ...(['python', 'shell', 'powershell'].includes(lang) ? [new RegExp(`^\\s*${word}\\s*=[^=>]`)] : []),
      ...(lang === 'go' ? [new RegExp(`(?:^|[\\s,])${word}\\s*(?:,\\s*[\\w]+\\s*)*:=`)] : []),
    ];
    const whole = new RegExp(word, 'g');
    const step = until >= from ? 1 : -1;
    for (let line = from; step > 0 ? line <= until : line >= until; line += step) {
      const text = current.lines[line - 1];
      if (text == null || text.length > 4000 || !text.includes(name)) continue;
      for (const pattern of patterns) {
        const m = pattern.exec(text);
        if (!m) continue;
        whole.lastIndex = m.index;
        const col = whole.exec(text)?.index;
        if (col == null || inQuiet(line, col)) continue;
        if (skip && skip.line === line && skip.col === col) continue;
        return { line, col, len: name.length };
      }
    }
    return null;
  }

  /** 찾은 정의들을 가까운 순서로 늘어놓는다: 같은 파일, 앞에 붙은 이름이 감싼 것, 같은 폴더, 이 파일이 가져다 쓰는 파일, 같은 언어. */
  function rankDefs(defs, found) {
    const mine = lower(current.path);
    const owner = qualifier(found);
    const aroundMe = enclosing(current, found.line).map((def) => def.name);
    const text = current.lines.join('\n');
    const next = current.lines[found.line - 1].slice(found.to).trimStart()[0];
    const score = (def) => {
      const path = lower(full(def.file));
      let value = 0;
      if (path === mine) value += 50;
      if (owner && def.container === owner) value += 80;
      if (owner && /^(self|this|Self|super)$/.test(owner) && aroundMe.includes(def.container)) value += 60;
      if (!owner && aroundMe.includes(def.container)) value += 15;
      if (dirOf(path) === dirOf(mine)) value += 12;
      const stem = nameOf(def.file).replace(/\.[^.]+$/, '');
      if (stem.length > 2 && new RegExp(`(?:import|use|require|from|include|mod)\\b.*\\b${stem.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}\\b`).test(text)) value += 25;
      if (langOf(def.file) === current.lang) value += 10;
      // 부르는 자리(`이름(`)면 함수가, 그 밖에는 자료형·값이 먼저다.
      const callable = ['function', 'method', 'constructor', 'macro'].includes(def.kind);
      if (next === '(' || next === '!') value += callable || ['class', 'struct'].includes(def.kind) ? 6 : 0;
      else if (!callable) value += 4;
      return value;
    };
    return defs.map((def) => ({ def, value: score(def) })).sort((a, b) => b.value - a.value || a.def.file.localeCompare(b.def.file) || a.def.line - b.def.line);
  }

  // 받는 쪽의 자료형을 따라가 정의를 고르는 해석기(code-nav.js). 색인으로 찾는다(색인을 만드는 중이면 다 만들 때까지 기다린다).
  const nav = createNav({
    invoke, root: () => root, tab: () => current, full, relative, lower, dirOf, nameOf, langOf, enclosing, localDeclaration, rank: rankDefs,
    files: () => {
      if (fileList && !filesStale) return Promise.resolve(fileList);
      // 한 번의 정의 찾기가 목록을 여러 번 물으므로, 읽는 중이면 그 읽기를 함께 기다린다.
      if (!filesLoading) {
        filesStale = false; // 읽는 사이에 또 바뀌면 다시 묵은 것으로 표시된다
        filesLoading = invoke('code_files', { root }).then((files) => { fileList = files; return files; }).catch(() => fileList || []).finally(() => { filesLoading = null; });
      }
      return filesLoading;
    },
    lines: (path) => invoke('reader_read', { path }).then((file) => file.text.split('\n')),
  });
  const defRow = (def) => ({
    icon: KIND_ICONS[def.kind] || (def.kind === 'impl' ? 'I' : '·'),
    title: def.kind === 'impl' ? `impl ${def.container} for ${def.name}` : `${def.container ? `${def.container}.` : ''}${def.name}`,
    note: `${def.file}:${def.line}`, sub: def.text,
  });
  const openDef = (def) => openFile(full(def.file), { line: def.line, col: def.col, len: def.name.length });

  /** 해석기의 답대로 움직인다: 바로 가거나, 고르게 하거나, 왜 못 가는지 알린다. */
  function follow(result, found, title = '') {
    const name = found.word;
    if (['local', 'def', 'file', 'pick'].includes(result.kind)) setStatus(result.kind === 'def' ? result.note || '' : ''); // 앞서 남은 알림("밖의 것입니다" 등)을 지운다
    if (result.kind === 'local') { remember(); return jump(result.at); }
    if (result.kind === 'def') return openDef(result.def);
    if (result.kind === 'file') return openFile(result.path);
    if (result.kind === 'usages') return findUsages(found);
    if (result.kind === 'pick') {
      const { defs } = result;
      return pick({
        title: `${result.note || title || `"${name}"의 정의`} ${defs.length}개`,
        placeholder: '필터',
        source: (query) => defs.filter((def) => !query || matchRank(query, `${def.file} ${def.container} ${def.name}`) >= 0),
        row: defRow,
        choose: openDef,
      });
    }
    if (result.kind === 'external') return setStatus(`"${name}": 이 폴더 밖에 정의되어 있습니다(${result.what || '라이브러리'}).`);
    if (result.kind === 'missing') return setStatus(`"${name}": ${result.owner}에 정의가 없습니다. 같은 이름은 심벌 찾기(Ctrl+T)로 찾아보세요.`);
    return setStatus(`"${name}"의 정의를 찾지 못했습니다. 사용처는 Alt+F7로 찾습니다.`);
  }

  async function goToDefinition(found = caretWord()) {
    if (!found || !current?.lines) return setStatus('이름을 Ctrl+클릭하거나, 이름을 누른 뒤 F12를 누르세요.');
    const tab = current;
    if (indexing && !indexInfo) setStatus('인덱스를 만드는 중입니다. 끝나면 정의로 이동합니다…');
    let result;
    try {
      result = await nav.resolve(found);
    } catch (err) {
      return disposed || current !== tab ? undefined : setStatus(`정의를 찾지 못했습니다: ${err}`);
    }
    if (disposed || current !== tab) return undefined; // 기다리는 사이 다른 파일로 갔다
    return follow(result, found);
  }

  /** 구현으로 가기: 인터페이스·트레이트(와 그 메서드)를 구현한 것, 클래스를 물려받은 것. */
  async function goToImplementation(found = caretWord()) {
    if (!found || !current?.lines) return setStatus('이름을 누른 뒤 Ctrl+Alt+B를 누르세요.');
    const tab = current;
    setStatus('구현을 찾는 중…');
    let result;
    try {
      result = await nav.implementations(found);
    } catch (err) {
      return disposed || current !== tab ? undefined : setStatus(`구현을 찾지 못했습니다: ${err}`);
    }
    if (disposed || current !== tab) return undefined;
    if (result.kind === 'none') return setStatus(`"${found.word}": 상속하거나 구현한 곳을 찾지 못했습니다.`);
    return follow(result, found, `"${found.word}"의 구현`);
  }

  async function findUsages(found = caretWord()) {
    if (!found) return setStatus('이름을 누른 뒤 Alt+F7을 누르세요.');
    setStatus(`"${found.word}" 사용처를 찾는 중…`);
    const seq = ++panelSeq;
    try {
      const result = await invoke('code_usages', { root, name: found.word });
      if (disposed || seq !== panelSeq) return;
      showPanel({ title: `"${found.word}" 사용처`, word: found.word, ...result });
      setStatus('');
    } catch (err) {
      setStatus(`사용처를 찾지 못했습니다: ${err}`);
    }
  }

  /** 마지막으로 누른 자리의 이름. 글자를 골라 두었으면 그 글자(한 줄 안의 이름일 때). */
  function caretWord() {
    const sel = getSelection();
    const picked = String(sel || '');
    if (sel && !sel.isCollapsed && picked && !/\s/.test(picked) && picked.length < 100 && $code.contains(sel.anchorNode)) {
      // 고른 글이 시작하는 줄과 칸을 화면에서 읽는다.
      const range = sel.getRangeAt(0);
      const el = (range.startContainer.nodeType === 3 ? range.startContainer.parentElement : range.startContainer)?.closest?.('.cl');
      if (el) {
        let col = range.startContainer.nodeType === 3 ? range.startOffset : 0;
        const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
        while (walker.nextNode() && walker.currentNode !== range.startContainer) col += walker.currentNode.length;
        return { word: picked, line: Number(el.dataset.n), from: col, to: col + picked.length };
      }
    }
    return caret ? wordAt(caret.line, caret.col) : null;
  }

  // ── 아래 결과 창(쓰는 곳, 전체에서 찾기) ──

  function showPanel(next) {
    panel = next;
    $panel.hidden = false;
    const hits = next.hits || [];
    const files = new Set(hits.map((hit) => hit.file)).size;
    const counts = {};
    for (const hit of hits) counts[hit.role] = (counts[hit.role] || 0) + 1;
    const summary = Object.entries(counts).map(([role, count]) => `${ROLE_NAMES[role] || role} ${count}`).join(' · ');
    const close = make('button', 'close', '×');
    close.title = '닫기 (Esc)';
    close.onclick = () => closePanel();
    const head = [
      make('b', '', next.title),
      make('span', 'code-panel-note', hits.length ? `${hits.length}곳 · 파일 ${files}개${summary ? ` — ${summary}` : ''}${next.truncated ? ' (많아서 앞의 것만 표시합니다)' : ''}` : '찾은 곳이 없습니다'),
    ];
    if (next.search && next.search.parentElement === $panelHead) {
      // 찾기 칸은 그 자리에 둔 채 나머지만 바꾼다: 떼었다 붙이면 결과를 기다리며 이어서 치던 한글의 조합이 끊긴다.
      for (const node of [...$panelHead.childNodes]) if (node !== next.search) node.remove();
      next.search.before(...head);
      next.search.after(close);
    } else {
      $panelHead.replaceChildren(...head, ...(next.search ? [next.search] : []), close);
    }
    // 정의 → 쓰는 곳 → 문자열·주석 순서로, 그 안에서는 파일별로 묶는다.
    const order = { def: 0, use: 1, text: 1, string: 2, comment: 3 };
    const sorted = [...hits].sort((a, b) => (order[a.role] ?? 1) - (order[b.role] ?? 1) || a.file.localeCompare(b.file) || a.line - b.line || a.col - b.col);
    const rows = [];
    let lastFile = null, lastRole = null;
    for (const hit of sorted) {
      const group = hit.role === 'string' || hit.role === 'comment' ? 'quiet' : hit.role;
      if (group !== lastRole && sorted.some((other) => other.role !== hit.role)) {
        rows.push(make('div', 'code-hit-role', group === 'quiet' ? '주석·문자열 안' : ROLE_NAMES[hit.role] || hit.role));
        lastFile = null;
      }
      lastRole = group;
      if (hit.file !== lastFile) {
        const count = sorted.filter((other) => other.file === hit.file && ((other.role === 'string' || other.role === 'comment' ? 'quiet' : other.role) === group)).length;
        rows.push(make('div', 'code-hit-file', `${hit.file}  (${count})`));
        lastFile = hit.file;
      }
      const row = make('div', `code-hit ${hit.role}`);
      const text = make('span', 'code-hit-text');
      // 글에서 찾은 자리만 굵게 보인다(UTF-16 칸으로 자른다).
      text.append(hit.text.slice(0, hit.at), make('b', '', hit.text.slice(hit.at, hit.at + hit.len)), hit.text.slice(hit.at + hit.len));
      row.append(make('span', 'code-hit-line', String(hit.line)), text);
      // 어느 함수·클래스 안에서 쓰는지(누가 부르는지 한눈에 보인다)
      if (hit.within) { const within = make('span', 'code-hit-in', hit.within); within.title = `${hit.within} 안`; row.append(within); }
      row.tabIndex = -1;
      row.onclick = () => openFile(full(hit.file), { line: hit.line, col: hit.col, len: hit.len });
      rows.push(row);
    }
    $panelBody.replaceChildren(...rows);
    $panelBody.scrollTop = 0;
  }

  function closePanel() {
    panel = null;
    $panel.hidden = true;
    $scroll.focus({ preventScroll: true });
  }

  $panelBody.addEventListener('keydown', (ev) => {
    const rows = [...$panelBody.querySelectorAll('.code-hit')];
    const at = rows.indexOf(document.activeElement);
    if (ev.key === 'ArrowDown') rows[Math.min(rows.length - 1, at + 1)]?.focus();
    else if (ev.key === 'ArrowUp') rows[Math.max(0, at - 1)]?.focus();
    else if (ev.key === 'Enter') rows[at]?.click();
    else return;
    ev.preventDefault();
    ev.stopPropagation();
  });

  /** 프로젝트 전체에서 글 찾기: 아래 창에 찾는 칸과 결과를 보여 준다. */
  function openSearch(initial = '') {
    const input = make('input', 'code-search-input');
    Object.assign(input, { placeholder: '프로젝트 전체에서 찾을 텍스트 (Enter)', spellcheck: false, autocomplete: 'off', value: initial || panel?.query || String(getSelection() || '').split('\n')[0].slice(0, 200) });
    const options = { case: false, word: false, regex: false, ...(panel?.options || {}) };
    const toggle = (key, text, tip) => {
      const b = make('button', options[key] ? 'on' : '', text);
      b.title = tip;
      b.onclick = () => { options[key] = !options[key]; b.classList.toggle('on', options[key]); run(); };
      return b;
    };
    const box = make('span', 'code-search');
    box.append(input, toggle('case', 'Aa', '대/소문자 구분'), toggle('word', '단어', '단어 단위로'), toggle('regex', '.*', '정규식'));
    const run = async () => {
      const query = input.value;
      if (!query) return;
      setStatus(`"${query}"을(를) 찾는 중…`);
      const seq = ++panelSeq;
      try {
        const result = await invoke('code_search', { root, query, ...options });
        if (disposed || seq !== panelSeq) return;
        showPanel({ title: '전체에서 찾기', query, options, search: box, ...result });
        setStatus('');
        input.focus();
      } catch (err) {
        setStatus(String(err));
      }
    };
    input.addEventListener('keydown', (ev) => {
      if (ev.key === 'Enter') { ev.preventDefault(); ev.stopPropagation(); run(); }
      else if (ev.key === 'ArrowDown') { ev.preventDefault(); $panelBody.querySelector('.code-hit')?.focus(); }
    });
    showPanel({ title: '전체에서 찾기', query: input.value, options, search: box, hits: panel?.query === input.value ? panel.hits : [] });
    input.focus();
    input.select();
    if (initial) run();
  }

  // ── 고르기 창(파일 찾기, 기호 찾기, 구조, 줄로 가기, 정의 고르기) ──

  let pickSeq = 0;
  /**
   * 코드 위에 뜨는 고르기 창. `source(query)`가 내놓은 것을 `row(item)`대로 보여 주고, 고르면 `choose(item)`을 부른다.
   * 위·아래로 고르고 Enter로 정한다. Esc나 바깥을 누르면 닫힌다.
   */
  function pick({ title, placeholder, source, row, choose, initial = '' }) {
    const seq = ++pickSeq;
    const input = make('input');
    Object.assign(input, { placeholder, spellcheck: false, autocomplete: 'off', value: initial });
    const $list = make('div', 'code-pick-list');
    const $head = make('div', 'code-pick-head', title);
    $pick.replaceChildren($head, input, $list);
    $pick.hidden = false;
    let items = [], at = 0, timer = 0, shownFor = null, loadSeq = 0;
    /** 창을 닫는다. `refocus`가 거짓이면(바깥을 눌러 닫힐 때) 초점을 코드로 가져오지 않는다: 사용자가 누른 곳에 그대로 둔다. */
    const close = (refocus = true) => { if (seq === pickSeq) { $pick.hidden = true; $pick.replaceChildren(); if (refocus) $scroll.focus({ preventScroll: true }); } };
    const mark = () => {
      [...$list.children].forEach((el, index) => el.classList.toggle('on', index === at));
      $list.children[at]?.scrollIntoView({ block: 'nearest' });
    };
    const draw = () => {
      $list.replaceChildren(...items.slice(0, MAX_PICK).map((each, index) => {
        const shown = row(each);
        const el = make('div', 'code-pick-row');
        el.append(make('span', 'code-kind', shown.icon || ''), make('span', 'code-pick-title', shown.title), make('span', 'code-pick-note', shown.note || ''));
        if (shown.sub) el.append(make('span', 'code-pick-sub', shown.sub));
        el.onmousedown = (ev) => { ev.preventDefault(); const typed = input.value; close(); choose(each, typed); };
        el.onmousemove = () => { if (at !== index) { at = index; mark(); } };
        return el;
      }));
      if (!items.length) $list.append(make('div', 'code-note-row', input.value ? '찾은 것이 없습니다.' : '찾을 텍스트를 입력하세요.'));
      else if (items.length > MAX_PICK) $list.append(make('div', 'code-note-row', `${items.length}개 중 앞의 ${MAX_PICK}개만 표시합니다.`));
      at = 0;
      mark();
    };
    const load = async () => {
      const query = input.value.trim();
      const mine = ++loadSeq;
      let found = [];
      try {
        found = await source(query) || [];
      } catch {
        found = [];
      }
      // 늦게 온 옛 결과는 버린다.
      if (seq !== pickSeq || mine !== loadSeq) return;
      items = found;
      shownFor = query;
      draw();
    };
    /** 지금 적은 글의 결과가 보일 때까지 기다렸다가 고른 것을 돌려준다. */
    const settled = async () => {
      clearTimeout(timer);
      if (input.value.trim() !== shownFor) await load();
      return seq === pickSeq && input.value.trim() === shownFor ? items[at] : undefined;
    };
    input.addEventListener('input', () => { clearTimeout(timer); timer = setTimeout(load, 120); });
    input.addEventListener('keydown', (ev) => {
      const shownCount = Math.min(items.length, MAX_PICK);
      if (ev.key === 'ArrowDown') { at = Math.min(shownCount - 1, at + 1); mark(); }
      else if (ev.key === 'ArrowUp') { at = Math.max(0, at - 1); mark(); }
      else if (ev.key === 'PageDown') { at = Math.min(shownCount - 1, at + 10); mark(); }
      else if (ev.key === 'PageUp') { at = Math.max(0, at - 10); mark(); }
      else if (ev.key === 'Enter') { const typed = input.value; settled().then((chosen) => { if (seq !== pickSeq) return; close(); if (chosen) choose(chosen, typed); }); }
      else if (ev.key === 'Escape') close();
      else return;
      ev.preventDefault();
      ev.stopPropagation();
    });
    input.addEventListener('blur', () => setTimeout(() => { if (!$pick.contains(document.activeElement)) close(false); }, 100));
    input.focus();
    input.select();
    load();
  }

  async function pickFile() {
    // 목록은 열 때마다 다시 읽는다(Claude가 새 파일을 만들었을 수 있다). 읽는 동안에는 지난번 목록으로 찾는다.
    const loading = invoke('code_files', { root }).then((files) => { fileList = files; filesStale = false; return files; }).catch(() => fileList || []);
    pick({
      title: '파일 찾기',
      placeholder: '파일 이름 (이름:줄 번호)',
      source: async (given) => {
        const files = fileList || await loading;
        const query = given.replace(/:\d*$/, '');
        if (!query) return tabs.slice().sort((a, b) => b.usedAt - a.usedAt).filter((tab) => tab !== current && lower(tab.path).startsWith(rootPrefix())).map((tab) => relative(tab.path));
        const ranked = [];
        const wantsPath = query.includes('/') || query.includes('\\');
        for (const file of files) {
          const name = file.slice(file.lastIndexOf('/') + 1);
          let rank = wantsPath ? -1 : matchRank(query, name);
          if (rank < 0) { const whole = matchRank(slash(query), file); if (whole >= 0) rank = whole + 5; }
          if (rank >= 0) ranked.push([rank, file]);
        }
        ranked.sort((a, b) => a[0] - b[0] || a[1].length - b[1].length || a[1].localeCompare(b[1]));
        return ranked.slice(0, 400).map(([, file]) => file);
      },
      row: (file) => ({ icon: git.files.has(lower(full(file))) ? '●' : '', title: file.slice(file.lastIndexOf('/') + 1), note: file.slice(0, Math.max(0, file.lastIndexOf('/'))) }),
      choose: (file, typed) => {
        const line = Number(/:(\d+)$/.exec(typed || '')?.[1]) || 0;
        openFile(full(file), line ? { line } : null);
      },
    });
  }

  function pickSymbol() {
    const word = caretWord()?.word || '';
    pick({
      title: '심벌 찾기',
      placeholder: '이름 또는 머리글자 (gU → getUser)',
      initial: word,
      source: (query) => (query ? invoke('code_symbols', { root, query }) : []),
      row: (def) => ({ icon: KIND_ICONS[def.kind] || '·', title: `${def.container ? `${def.container}.` : ''}${def.name}`, note: `${def.file}:${def.line}`, sub: def.text }),
      choose: (def) => openFile(full(def.file), { line: def.line, col: def.col, len: def.name.length }),
    });
  }

  function pickOutline() {
    if (!current) return setStatus('먼저 파일을 여세요.');
    const defs = current.outline || [];
    pick({
      title: `이 파일의 구조 — ${nameOf(current.path)}`,
      placeholder: '이름으로 필터',
      source: (query) => (query ? defs.map((def) => [matchRank(query, def.name), def]).filter(([rank]) => rank >= 0).sort((a, b) => a[0] - b[0] || a[1].line - b[1].line).map(([, def]) => def) : defs),
      row: (def) => ({ icon: KIND_ICONS[def.kind] || '·', title: `${'  '.repeat(Math.min(6, def.depth))}${def.name}`, note: `${KIND_NAMES[def.kind] || def.kind} · ${def.line}` }),
      choose: (def) => { remember(); jump({ line: def.line, col: def.col, len: def.name.length }); },
    });
  }

  function pickLine() {
    if (!current?.lines) return;
    pick({
      title: `줄로 이동 (1~${current.lines.length})`,
      placeholder: '줄 번호',
      source: (query) => { const line = Number(query); return Number.isInteger(line) && line >= 1 && line <= current.lines.length ? [line] : []; },
      row: (line) => ({ icon: '↳', title: `${line}번째 줄`, note: '', sub: (current.lines[line - 1] || '').trim().slice(0, 160) }),
      choose: (line) => { remember(); jump({ line }); },
    });
  }

  async function pickRoot() {
    const picked = await invoke('pick_folder', { start: root, title: '코드를 볼 프로젝트 폴더' }).catch(() => null);
    if (picked) setRoot(picked);
  }

  async function setRoot(next) {
    root = norm(next).replace(/\\+$/, '');
    if (/^[A-Za-z]:$/.test(root)) root += '\\'; // 드라이브 맨 위
    item.cwd = root; // 스테이지 맨 위의 경로와 "폴더 열기"도 새 폴더를 따른다
    closeIndex(); // 옛 폴더의 색인을 놓는다
    epoch += 1; // 읽고 있던 옛 프로젝트의 결과는 버린다
    openSeq += 1;
    panelSeq += 1;
    tabs = [];
    current = null;
    back = [];
    forward = [];
    fileList = null;
    listed.clear();
    expanded.clear();
    touched.clear();
    git = { root: '', branch: '', files: new Map() };
    diffs = { stamp: '', files: new Map(), cut: false };
    allHunks.clear();
    closePeek();
    clearMarks();
    closePanel();
    $code.replaceChildren();
    $code.hidden = true;
    syncView();
    $empty.hidden = false;
    welcome();
    renderTabs();
    renderCrumbs();
    renderOutline();
    refreshBar();
    loadIndex(true);
    await list(root);
    renderTree();
    refreshGit();
    onChange();
  }

  // ── 이 파일에서 찾기 ──

  function openFind() {
    if (!current?.lines) return;
    if (diffShown()) { setDiff(false); setStatus('비교 보기를 끄고 코드에서 찾습니다.'); }
    findOpen = true;
    $find.hidden = false;
    const picked = String(getSelection() || '');
    if (picked && !picked.includes('\n') && picked.length < 200) $query.value = picked;
    $query.focus();
    $query.select();
    runFind(false);
  }
  function closeFind() {
    findOpen = false;
    $find.hidden = true;
    findHits = [];
    repaint();
    $scroll.focus({ preventScroll: true });
  }
  /** 찾는 글이 나온 자리를 모두 표시한다. `keep`이면 지금 고른 자리를 지킨다(파일이 다시 읽혔을 때). */
  function runFind(keep) {
    const query = $query.value;
    findHits = [];
    if (query && current?.lines) {
      // 원래 글에서 대/소문자를 가리지 않고 찾는다. 소문자로 바꾼 글에서 찾으면, 바꿀 때 길이가 달라지는 글자(İ 등)가
      // 있는 줄에서 자리가 밀린다.
      const pattern = new RegExp(query.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'), 'gi');
      current.lines.forEach((text, index) => {
        if (findHits.length >= MAX_FIND) return;
        for (const found of text.matchAll(pattern)) {
          if (findHits.length >= MAX_FIND) break;
          findHits.push({ line: index + 1, col: found.index, len: found[0].length });
        }
      });
    }
    if (!keep) {
      // 지금 보이는 자리에서 가장 가까운(아래쪽) 것부터.
      const top = topLine();
      const near = findHits.findIndex((hit) => hit.line >= top);
      findAt = near < 0 ? 0 : near;
    } else {
      findAt = Math.min(findAt, Math.max(0, findHits.length - 1));
    }
    showFind(!keep);
  }
  function showFind(move) {
    // 찾은 곳이 많아 다 세지 않았으면 +를 붙인다.
    $count.textContent = $query.value ? (findHits.length ? `${findAt + 1}/${findHits.length}${findHits.length >= MAX_FIND ? '+' : ''}` : '없음') : '';
    const hit = findHits[findAt];
    if (move && hit) {
      scrollToLine(hit.line, true);
      revealAcross(hit.line, hit.col, hit.len);
      caret = { line: hit.line, col: hit.col }; // 경로 줄의 "지금 있는 곳"도 따라온다
      renderCrumbs();
    }
    repaint();
  }
  function stepFind(step) {
    if (!findHits.length) return;
    findAt = (findAt + step + findHits.length) % findHits.length;
    showFind(true);
  }
  $query.addEventListener('input', () => runFind(false));
  $query.addEventListener('keydown', (ev) => {
    if (ev.key === 'Enter') { ev.preventDefault(); ev.stopPropagation(); stepFind(ev.shiftKey ? -1 : 1); }
  });

  // ── 그 밖의 동작 ──

  const copyText = (text) => invoke('clipboard_write', { text }).then(() => setStatus('복사했습니다.')).catch((err) => setStatus(String(err)));
  const outside = (path) => invoke('link_open', { target: path, cwd: dirOf(path) || root, openFile: false, line: null, col: null }).catch((err) => setStatus(String(err)));
  const selected = () => { const sel = getSelection(); return sel && !sel.isCollapsed && ($code.contains(sel.anchorNode) || $diff.contains(sel.anchorNode)) ? String(sel) : ''; };

  /** 고른 글의 줄 범위(없으면 마지막으로 누른 줄). */
  function pickedLines() {
    const sel = getSelection();
    const lineOf = (node) => Number((node?.nodeType === 3 ? node.parentElement : node)?.closest?.('.cl')?.dataset.n) || 0;
    if (sel && !sel.isCollapsed && $code.contains(sel.anchorNode)) {
      const a = lineOf(sel.anchorNode), b = lineOf(sel.focusNode);
      if (a && b) return [Math.min(a, b), Math.max(a, b)];
    }
    return caret ? [caret.line, caret.line] : null;
  }

  /** 파일 경로와 줄 번호(고른 글이 있으면 그 코드도)를 Claude 세션 입력창에 넣는다. */
  function toClaude(ev, withCode) {
    if (!current) return;
    const lines = pickedLines();
    const where = `${relative(current.path)}${lines ? `:${lines[0]}${lines[1] > lines[0] ? `-${lines[1]}` : ''}` : ''}`;
    const code = withCode && lines ? `\n\`\`\`\n${current.lines.slice(lines[0] - 1, lines[1]).join('\n')}\n\`\`\`\n` : ' ';
    api.toClaude?.(item, `${where}${code}`, ev);
  }

  /** 줄 번호 칸을 눌렀는지(줄 번호 칸은 가로로 밀어도 왼쪽에 붙어 있다). */
  function inGutter(ev, el) {
    return ev.clientX - $scroll.getBoundingClientRect().left <= gutterWidth(el);
  }

  $code.addEventListener('click', (ev) => {
    // 바뀐 줄의 줄 번호 칸(색 표시)을 누르면 그 바뀐 곳의 이전 내용을 보여 준다.
    const marked = ev.target.closest?.('.cl.add, .cl.mod, .cl.del');
    if (marked && current && !ev.ctrlKey && inGutter(ev, marked)) {
      const line = Number(marked.dataset.n);
      const hunk = hunksOf(current.path).find((each) => !each.whole
        && ((line >= each.line && line < each.line + Math.max(1, each.added)) || (each.removed > each.added && line === each.line + each.added)));
      if (hunk) {
        if (peek && samePath(peek.path, current.path) && peek.line === hunk.line && !$peek.hidden) closePeek();
        else {
          showPeek(current.path, hunk);
          if (!hunk.old.length) setStatus(`추가된 줄 ${hunk.added}줄입니다(이전 내용 없음).`);
        }
        return;
      }
    }
    const at = pointAt(ev);
    if (!at) return;
    caret = at;
    const found = wordAt(at.line, at.col);
    if (ev.ctrlKey && found) { ev.preventDefault(); goToDefinition(found); return; }
    // 누른 이름과 같은 이름을 이 파일에서 모두 옅게 표시한다(글자를 끌어 고르는 중이 아닐 때).
    if (!selected()) {
      sameWord = found && !inQuiet(at.line, at.col) ? found.word : '';
      repaint();
    }
    renderCrumbs();
  });
  // Ctrl을 누른 채 이름 위에 올리면 "누르면 정의로 간다"는 표시를 한다.
  $code.addEventListener('mousemove', (ev) => {
    const found = ev.ctrlKey ? (() => { const at = pointAt(ev); return at && wordAt(at.line, at.col); })() : null;
    const range = found ? rangeOf(found.line, found.from, found.to - found.from) : null;
    if (!range && !marks.link.length) return;
    marks.link = range ? [range] : [];
    $code.classList.toggle('linking', !!range);
    paint();
  });
  $code.addEventListener('mouseleave', () => { if (marks.link.length) { marks.link = []; $code.classList.remove('linking'); paint(); } });
  $code.addEventListener('contextmenu', (ev) => {
    ev.preventDefault();
    ev.stopPropagation();
    const at = pointAt(ev);
    const picked = selected();
    if (at && !picked) caret = at;
    const found = picked && !/\s/.test(picked) ? caretWord() : at ? wordAt(at.line, at.col) : null;
    showMenu(ev, [
      ...(found ? [
        { caption: found.word },
        { label: '정의로 이동  (Ctrl+클릭, F12)', action: () => goToDefinition(found) },
        { label: '구현으로 이동  (Ctrl+Alt+B)', action: () => goToImplementation(found) },
        { label: '사용처 찾기  (Alt+F7)', action: () => findUsages(found) },
        { label: '전체에서 이 텍스트 찾기', action: () => openSearch(found.word) },
      ] : []),
      ...(picked ? [{ label: '선택한 텍스트 복사  (Ctrl+C)', action: () => copyText(picked) }] : []),
      { label: '이 파일에서 찾기…  (Ctrl+F)', action: () => openFind() },
      { label: 'Claude에 넣기: 경로와 줄 번호', action: () => toClaude(ev, false) },
      ...(pickedLines() ? [{ label: 'Claude에 넣기: 경로와 이 코드', action: () => toClaude(ev, true) }] : []),
      { label: '경로 복사', action: () => copyText(current?.path || '') },
      { label: '탐색기에서 보기', action: () => current && outside(current.path) },
    ]);
  });
  $scroll.addEventListener('scroll', () => { if (shown && current && !caret) renderCrumbsSoon(); }, { passive: true });
  // Ctrl+휠: 코드 글자 크기
  $scroll.addEventListener('wheel', (ev) => {
    if (!ev.ctrlKey) return;
    ev.preventDefault();
    setCodeFont({ size: codeFont.size + (ev.deltaY < 0 ? 1 : -1) });
  }, { passive: false });
  // 마우스의 뒤로·앞으로 단추: 건너오기 전의 자리로(Alt+←/→와 같다).
  rootEl.addEventListener('mouseup', (ev) => {
    if (ev.button !== 3 && ev.button !== 4) return;
    ev.preventDefault();
    ev.stopPropagation();
    travel(ev.button === 3 ? -1 : 1);
  });
  let crumbTimer = 0;
  const renderCrumbsSoon = () => { clearTimeout(crumbTimer); crumbTimer = setTimeout(renderCrumbs, 150); };

  rootEl.addEventListener('keydown', (ev) => {
    const key = ev.key.toLowerCase();
    const plain = !ev.ctrlKey && !ev.altKey && !ev.shiftKey;
    const ctrl = ev.ctrlKey && !ev.altKey && !ev.shiftKey;
    const typing = ev.target.tagName === 'INPUT';
    let handled = true;
    if (key === 'escape' && !$pick.hidden) { pickSeq += 1; $pick.hidden = true; $scroll.focus({ preventScroll: true }); }
    else if (key === 'escape' && findOpen) closeFind();
    else if (key === 'escape' && peek && !$peek.hidden) closePeek();
    else if (key === 'escape' && panel) closePanel();
    else if (typing && !(ctrl && ['p', 't', 'g', 'f'].includes(key)) && key !== 'f12') handled = false;
    else if (key === 'f12' && ev.ctrlKey) pickOutline();
    else if (ev.ctrlKey && ev.altKey && !ev.shiftKey && key === 'b') goToImplementation();
    else if ((key === 'f12' && plain) || (ctrl && key === 'b')) goToDefinition();
    else if ((key === 'f7' && ev.altKey) || (key === 'f12' && ev.shiftKey)) findUsages();
    else if (key === 'f7' && !ev.ctrlKey) stepChange(ev.shiftKey ? -1 : 1);
    else if (key === 'f8' && plain) setDiff(!diffOn);
    else if (ctrl && key === 'f') openFind();
    else if (ctrl && key === 'p') pickFile();
    else if (ctrl && key === 't') pickSymbol();
    else if (ctrl && key === 'g') pickLine();
    else if (ctrl && key === 'c' && selected()) copyText(selected());
    else if (ev.ctrlKey && !ev.altKey && (key === '=' || key === '+')) setCodeFont({ size: codeFont.size + 1 });
    else if (ev.ctrlKey && !ev.altKey && key === '-') setCodeFont({ size: codeFont.size - 1 });
    else if (ctrl && key === '0') setCodeFont({ size: FONT_SIZE });
    else if (ev.altKey && !ev.ctrlKey && key === 'arrowleft') travel(-1);
    else if (ev.altKey && !ev.ctrlKey && key === 'arrowright') travel(1);
    else if (ctrl && key === 'f4' && current) closeTab(current);
    else handled = false;
    if (handled) { ev.preventDefault(); ev.stopPropagation(); }
  });

  // ── 바뀌면 다시 읽기 ──

  let checking = false;
  /** 보고 있는 파일이 바뀌었으면 다시 읽어 그린다(보던 자리는 지킨다). */
  async function check() {
    const tab = current, started = performance.now();
    if (!tab || checking || disposed) return;
    checking = true;
    try {
      const stamp = await invoke('reader_stamp', { path: tab.path });
      if (stamp === (tab.triedAt ?? (tab.lines ? tab.modified : null)) || tab !== current) return;
      if (stamp == null) {
        // 파일이 없어졌다: 보던 내용은 그대로 두고 알리기만 한다.
        if (tab.lines && !tab.gone) { tab.gone = true; setStatus(`파일이 없어졌습니다: ${tab.path}`); renderTabs(); }
        return;
      }
      const top = shown ? $scroll.scrollTop : lastScroll;
      tab.triedAt = stamp; // 읽지 못해도 같은 내용을 2초마다 다시 읽지 않는다
      const fresh = await read(tab.path);
      // 읽는 사이 다른 탭으로 갔으면 읽은 것은 버린다. "읽어 봤다"는 표시도 지워야, 이 탭으로 돌아왔을 때 다시 읽는다
      // (남겨 두면 파일이 한 번 더 바뀔 때까지 옛 내용이 그대로 보인다).
      if (tab !== current || disposed) { tab.triedAt = undefined; return; }
      const keepCaret = caret;
      const wasGone = tab.gone;
      Object.assign(tab, fresh, { missing: '', gone: false, deleted: false, triedAt: undefined });
      if (wasGone) renderTabs();
      $empty.hidden = true;
      $code.hidden = false;
      renderCode(tab);
      syncView(); // 차이 보기면 새 내용으로 다시 그린다
      lastScroll = top;
      if (shown) $scroll.scrollTop = top;
      caret = keepCaret;
      if (findOpen) runFind(true); else repaint();
      invoke('code_outline', { path: tab.path }).then((outline) => { tab.outline = outline; markDefs(tab); if (current === tab) { renderOutline(); renderCrumbs(); } }).catch(() => {});
      await loadMarks(tab);
      applyMarks(tab);
      if (!gitResting()) refreshSoon(); // 바뀐 곳 목록과 이전 내용도 새 내용에 맞춘다(쉬는 중이면 다음 주기에)
      // 계속 자라는 큰 로그: 읽고 그리는 데 걸린 시간의 열 배를 쉰다(그때마다 화면이 멈추고 CPU를 계속 쓰지 않게).
      if (tab === current) restUntil = performance.now() + (performance.now() - started) * 10;
    } catch { /* 읽지 못하면 다음에 다시 본다 */ } finally {
      checking = false;
    }
  }

  let gitTimer = 0;
  // 다시 읽기가 아직 도는 중이면 새로 시작하지 않고 끝난 뒤에 한 번 더 한다. git이 오래 걸리는 저장소(아주 큰 저장소, 네트워크 드라이브)에서
  // 주기마다 새 git이 앞의 것 위에 겹쳐 쌓여 CPU·디스크를 붙잡지 않게 한다. 걸린 시간만큼 주기도 늘린다(아래 slowTimer).
  let gitBusy = false, gitAgain = false, gitMs = 0, gitDoneAt = 0;
  /** 바뀐 파일과 나무를 곧 다시 읽는다(잇달아 불러도 한 번만). */
  function refreshSoon() {
    clearTimeout(gitTimer);
    gitTimer = setTimeout(async () => {
      if (disposed) return;
      if (gitBusy) { gitAgain = true; return; }
      gitBusy = true;
      const started = Date.now();
      try {
        // 펼쳐 둔 폴더를 다시 읽는다(새 파일이 나무에 나타나게).
        const dirs = [root, ...[...listed.keys()].filter((dir) => expanded.has(dir))].slice(0, 60);
        const before = JSON.stringify(dirs.map((dir) => listed.get(lower(dir))));
        await Promise.all(dirs.map((dir) => list(dir)));
        if (JSON.stringify(dirs.map((dir) => listed.get(lower(dir)))) !== before) renderTree();
        await refreshGit();
      } finally {
        gitBusy = false;
        gitDoneAt = Date.now();
        gitMs = gitDoneAt - started;
        if (gitAgain && !disposed) { gitAgain = false; refreshSoon(); }
      }
    }, 300);
  }
  /** 주기적인 다시 읽기를 이번에는 건너뛸지: 한 번에 오래 걸리는 저장소면 걸린 시간의 열 배만큼 쉰다. */
  const gitResting = () => gitBusy || (gitMs * 10 > GIT_MS && Date.now() - gitDoneAt < gitMs * 10);

  // 숨겨졌다 다시 보이면 보던 자리로 돌려놓고 바로 살핀다.
  $scroll.addEventListener('scroll', () => { if (shown && heldScroll == null && $scroll.clientHeight > 0) lastScroll = $scroll.scrollTop; }, { passive: true });
  const watcher = new ResizeObserver(() => {
    const now = $scroll.clientHeight > 0;
    if (now && heldScroll != null) { lastScroll = heldScroll; heldScroll = null; }
    if (now && !shown) {
      shown = true;
      // 색인은 처음 보일 때 만든다(앱을 켤 때 숨겨진 코드 항목까지 한꺼번에 색인하지 않게). 만드는 동안에도 파일은 볼 수 있다.
      if (!indexRoot && root) loadIndex(true);
      if (Math.abs($scroll.scrollTop - lastScroll) > 1) $scroll.scrollTop = lastScroll;
      showTab();
      check();
      refreshSoon();
      refreshIndexSoon(false); // 숨겨져 있던 동안 바뀐 것(git이 못 알아채는 것도)을 색인에 반영한다
    } else if (!now) {
      shown = false;
    }
  });
  watcher.observe($scroll);
  const watchTimer = setInterval(() => { if (shown && !document.hidden && performance.now() >= restUntil) check(); }, WATCH_MS);
  const slowTimer = setInterval(() => {
    if (!shown || document.hidden) return;
    if (!gitResting()) refreshSoon();
    refreshIndexSoon(false);
  }, GIT_MS);

  const view = {
    ready: null,
    focus: () => (current ? $scroll : $tree).focus({ preventScroll: true }),
    title,
    /** 사이드바의 그 줄 아래에 보이는 글: 지금 보는 파일. */
    sub: () => (current ? relative(current.path) : ''),
    state: () => ({
      root,
      tabs: tabs.map((tab) => tab.path),
      current: current?.path || '',
      line: current?.lines ? topLine() : 1,
      expanded: [...expanded],
      side: sideWidth,
      changedOnly,
      diff: diffOn,
    }),
    close: () => Promise.resolve(true),
    dispose() {
      closeIndex();
      disposed = true;
      clearInterval(watchTimer);
      clearInterval(slowTimer);
      clearTimeout(gitTimer);
      clearTimeout(crumbTimer);
      watcher.disconnect();
      dresser.disconnect();
      painted.delete(marks);
      paint();
      fontViews.delete(applyFont);
    },
    /** 화면 배치를 다시 짓기 직전: 보던 자리를 적어 둔다(창을 떼었다 붙이면 스크롤이 맨 위로 돌아간다). */
    freeze() { if (heldScroll == null && shown && $scroll.clientHeight > 0) heldScroll = $scroll.scrollTop; },
    /** 배치를 다시 지은 뒤: 보던 자리로 되돌린다. */
    resync() {
      if (heldScroll != null) { lastScroll = heldScroll; heldScroll = null; }
      if ($scroll.clientHeight > 0 && Math.abs($scroll.scrollTop - lastScroll) > 1) $scroll.scrollTop = lastScroll;
    },
    /** Ctrl+Shift+F: 프로젝트 전체에서 찾기(이 파일에서 찾기는 Ctrl+F). */
    find: () => openSearch(),
    root: () => root,
    /** 이 항목이 그 파일을 보여 주고 있는지(열어 둔 탭). */
    shows: (path) => tabs.some((tab) => lower(tab.path) === lower(path)),
    /** 보고 있는 파일이 밖에서 고쳐졌다: 바로 다시 읽는다. */
    refresh: check,
    /** 같은 워크스페이스의 Claude 세션이 파일을 썼다: 이 프로젝트의 파일이면 나무·바뀐 파일을 곧 다시 읽고 "방금 쓴 파일"로 표시한다. */
    fileChanged(path) {
      if (!lower(path).startsWith(rootPrefix())) return;
      touched.set(lower(path), Date.now());
      nav.forget(); // 찾아 둔 정의의 줄 번호가 묵었을 수 있다
      filesStale = true; // 새로 만든 파일일 수 있다(목록이 묵으면 새 모듈·새 파일로 가지 못한다). 다음에 쓸 때 다시 읽는다
      touchIndex(path); // 그 파일의 정의와 낱말을 색인에 바로 다시 넣는다
      refreshSoon();
      if (current && lower(current.path) === lower(path)) check();
    },
    open: (path, at) => openFile(path, at),
    // 시험·확인용
    goToDefinition, goToImplementation, resolve: (found) => nav.resolve(found), implementations: (found) => nav.implementations(found), findUsages, pickFile, pickSymbol, openSearch, openFind, setRoot, setFont: setCodeFont, font: () => ({ ...codeFont }),
    current: () => current,
    wordAt, setCaret: (line, col) => { caret = { line, col }; },
    goChange, stepChange, hunksOf, refreshGit,
    index: () => ({ info: indexInfo, busy: !!indexing, shown: !$index.hidden, text: $index.textContent }),
    indexed: () => indexing || Promise.resolve(indexInfo),
    refreshIndex: () => loadIndex(false),
    rebuildIndex,
    touched: () => touching,
    peek: () => (peek ? { ...peek, shown: !$peek.hidden } : null),
    setChangedOnly: (on) => { changedOnly = !!on; diffOn = changedOnly; renderTree(); changedState(); syncView(); },
    setDiff, changedFiles,
    diff: () => ({ on: diffOn, shown: diffShown(), rows: $diff.childElementCount, plus: diffModel?.plus ?? 0, minus: diffModel?.minus ?? 0 }),
  };

  welcome();
  refreshBar();
  renderOutline();
  applyFont();
  view.ready = (async () => {
    if (!root) return;
    await list(root);
    for (const dir of [...expanded]) {
      // 펼쳐 두었던 폴더를 읽는다(없어진 폴더는 접는다).
      await list(dir);
      if (!(listed.get(dir) || []).length) expanded.delete(dir);
    }
    renderTree();
    await refreshGit(); // 지워진 파일의 탭을 되살리려면 바뀐 곳을 먼저 알아야 한다
    // 같은 파일이 표기만 달리 두 번 적혀 있으면 하나만 연다.
    const seen = new Set();
    const wanted = (Array.isArray(saved.tabs) ? saved.tabs : [])
      .filter((path) => typeof path === 'string' && path && !seen.has(lower(path)) && seen.add(lower(path)))
      .map(norm)
      .slice(0, MAX_TABS);
    // 지난번에 열어 둔 파일을 다시 연다. 마지막에 보던 파일이 맨 나중에 열려 그 파일이 보인다.
    const last = wanted.find((path) => lower(path) === lower(saved.current || '')) || wanted[wanted.length - 1];
    for (const path of wanted.filter((path) => path !== last)) {
      const tab = { path: norm(path), lines: null, tokens: null, lang: langOf(path), modified: 0, top: 1, outline: [], marks: new Map(), usedAt: 0, missing: '' };
      try { Object.assign(tab, await read(tab.path)); tabs.push(tab); } catch {
        // 없어진 파일은 건너뛴다. 지워진 파일(git 기준)은 지우기 전의 내용으로 되살린다.
        const before = deletedContent(tab.path);
        if (before) { Object.assign(tab, before); tabs.push(tab); }
      }
    }
    if (last) {
      await openFile(last, null, { record: false });
      if (current?.lines && saved.line > 1) scrollToLine(saved.line, false);
    }
    // 보던 파일을 맨 나중에 열었으므로 탭의 순서를 지난번대로 되돌린다(그대로 두면 켤 때마다 보던 탭이 맨 끝으로 간다).
    const order = new Map(wanted.map((path, index) => [lower(path), index]));
    tabs.sort((a, b) => (order.get(lower(a.path)) ?? wanted.length) - (order.get(lower(b.path)) ?? wanted.length));
    renderTabs();
  })().catch(() => {});
  return view;
}
