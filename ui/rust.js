// 프로젝트 항목(Rust·Java): 프로젝트(폴더) 하나를 편집하고 언어 서버로 분석한다.
// Rust 프로젝트(Cargo, rust-analyzer)와 Java 프로젝트(Maven, jdtls)가 이 한 벌을 함께 쓴다. 언어마다 다른 것(도구, 새 프로젝트,
// 프로젝트 정보, 신뢰 확인 글, 서버 띄우기와 서버별 알림, 실행)은 언어 프로필(lang-rust.js·lang-java.js, 아래 P)에 있다.
//
// 구성: 위 도구 줄(프로젝트 이름, 분석 상태, 문제 수, 자동 저장) · 신뢰 확인 띠 · 왼쪽 파일 나무 · 가운데 편집기 탭 ·
// 아래 창([문제]·[출력], 내용이 생기면 [찾기 결과]·[매크로]) · 맨 아래 상태 줄(줄·열, 인코딩, 줄 끝).
// 프로젝트를 정하기 전에는 빈 화면(새 프로젝트, 프로젝트 열기, 끌어다 놓기, 최근 프로젝트, 도구 상태와 [설치])을 보인다.
//
// 편집기는 탭마다 CodeMirror 6 화면 하나(rust-editor.js), 분석은 LSP 클라이언트(rust-lsp.js)가 앱(rust_ide.rs·java_ide.rs)을 거쳐 서버와 말한다.
// 파일 읽기·쓰기·만들기·이름 바꾸기·삭제는 두 언어 모두 프로젝트 폴더 안만 다루는 앱 명령(rust_file_*)으로 한다.
// Java의 라이브러리 코드(jdt:// URI)는 디스크의 파일이 아니다: 경로가 `jdt:\…`인 읽기 전용 탭(tab.virtual)으로 열고 글은 서버에서 받는다.
//
// 지키는 것(DESIGN.md 6절):
// - 한글 조합 중(view.composing)에는 문서를 밖에서 바꾸지 않는다: 디스크에서 다시 읽기와 진단 그리기는 조합이 끝난 뒤로 미룬다.
// - 주기 일은 3초 간격, 항목이 보일 때만(창이 최소화돼 있으면 쉰다). 사이드바는 1초에 한 번까지만 다시 그리게 한다.
// - 서버가 짧은 시간에 거듭 죽으면 다시 띄우지 않는다. 다시 켠 뒤에는 서버를 스스로 띄우지 않고, 항목이 처음 보일 때 띄운다.
// - 파일 내용과 서버가 준 글은 textContent로만 화면에 넣는다.
//
// 분석 기능(2단계)은 모듈로 나눠 두고 여기서는 붙이기만 한다. 각 모듈은 `ide`(아래 "기능 모듈에 주는 창구")를 받아
// { capabilities, requests, extensions(tab), keys, menu … }를 돌려준다: capabilities·requests는 서버를 띄울 때 lsp.use()로,
// extensions는 탭의 편집기를 만들 때 넣는다.
// - rust-complete.js: 자동완성(resolve·스니펫·자동 import), 시그니처 도움말
// - rust-nav.js: 정의·타입 정의·구현으로 가기, 사용처([찾기 결과] 창), 뒤로·앞으로, 구조, 심벌 찾기, 파일 찾기
// - rust-edit.js: WorkspaceEdit 적용(확인 창), 이름 바꾸기, 코드 액션·💡, 포맷, 매크로 펼치기([매크로] 창)
// - rust-hints.js: 호버, 같은 이름 강조, 인레이 힌트, 실행 가능한 것(▶ → onRun)
// - rust-markdown.js(서버 글을 안전하게 그리기), rust-pick.js(고르기 창)
// 실행(3단계)은 rust-run.js: 도구 줄의 실행 구성·▶ 실행/■ 멈춤과 [출력] 창(cargo를 가상 터미널로, 셸 없이).
// Java는 같은 창에 Maven을 돌린다(P.run.spec: java-run.js — 실행 구성·위치 링크·▶의 꼴). 프로필에 실행(P.run)이 없으면 실행 자리와 [출력] 창을 두지 않는다.

import { EditorView, Text, indentUnit } from './vendor/codemirror/cm.js';
import { createLsp, pathToUri, uriToPath, toContentChanges, toOffset } from './rust-lsp.js';
import { createState, showDiagnostics, replaceText, isLarge, langOf, LANG_NAME, setLanguage, setReadOnly } from './rust-editor.js';
import { createComplete } from './rust-complete.js';
import { createNav } from './rust-nav.js';
import { createEdit, whenNotComposing } from './rust-edit.js';
import { createHints, runnableCommand, runnableTitle } from './rust-hints.js';
import { closePick } from './rust-pick.js';
import { createRunner, initRunner } from './rust-run.js';
import { emptyZone, cleanPath } from './empty.js';
import { rustProfile } from './lang-rust.js';
import { javaProfile } from './lang-java.js';
import { fileBadge } from './code-lex.js';
import { watchCodeFont, tabNames } from './code.js';

let api = null;

/** 최근에 연 프로젝트 폴더(빈 화면의 목록)의 수. 신뢰·최근 목록의 기억 열쇠는 프로필(P.keys)에 있다. */
const MAX_RECENT = 10;
/** 연 파일이 밖에서 바뀌었는지 보는 간격. 나무는 이것의 세 번에 한 번 다시 읽는다. */
const TICK_MS = 3000;
/** 보이지 않은 채 이만큼 지나면 분석 서버를 내린다(다시 보이면 띄운다). */
const REST_MS = 30 * 60 * 1000;
/** 서버가 이 시간 안에 이만큼 죽으면 다시 띄우지 않는다([다시 시작]을 누를 때까지): 3분에 3번, 30분에 5번. */
const CRASH_RULES = [[3 * 60 * 1000, 3], [30 * 60 * 1000, 5]];
const CRASH_KEEP = 30 * 60 * 1000;
/** 죽은 서버를 다시 띄우기 전에 기다리는 시간: 최근(30분 안)에 죽은 횟수에 따라 늘린다. */
const RESTART_DELAYS = [3000, 10000, 30000, 60000];
/** 저장하지 않은 글을 상태에 담아 두는 한도(앱을 다시 켜도 남게. 자동 저장을 끈 경우 등). */
const DRAFT_BUDGET = 256 * 1024;
/** 치는 동안 초안을 상태에 적는 간격. */
const DRAFT_MS = 10 * 1000;
/** 디스크의 파일이 다시 읽어도 열 수 없는 것이 됐다는 오류(rust_file_read): 너무 큼, 이진 파일. */
const UNREADABLE = /^(?:파일이 너무 큽니다|텍스트 파일이 아닙니다)/;
/** [문제] 창에 보이는 진단 줄의 한도. */
const MAX_PROBLEM_ROWS = 1000;

const SEVERITY = { 1: 'error', 2: 'warning', 3: 'info', 4: 'hint' };
const SEVERITY_MARK = { error: '●', warning: '▲', info: 'ⓘ', hint: '·' };
const SEVERITY_NAME = { error: '오류', warning: '경고', info: '정보', hint: '힌트' };

export function initRust(given) {
  api = given;
  // 화면이 새로 떴을 때(다시 읽기) 앱에 남아 있는 분석 서버에는 주인이 없다: 모두 내린다.
  api.invoke('rust_lsp_reset').catch(() => {});
  // cargo 실행의 종료 알림을 받고, 다시 읽기 전에 띄운 실행(주인 없음)을 끝낸다.
  if (api.listen) initRunner({ listen: api.listen, invoke: api.invoke });
}

// ───────────────────────── 경로 ─────────────────────────

const norm = (path) => String(path).replace(/\//g, '\\').replace(/(?<!^)\\{2,}/g, '\\').replace(/(?<=[^:\\])\\+$/, '');
const lower = (path) => norm(path).toLowerCase();
const nameOf = (path) => norm(path).split('\\').pop();
const dirOf = (path) => { const plain = norm(path); const at = plain.lastIndexOf('\\'); return at < 0 ? '' : plain.slice(0, at); };
const join = (dir, name) => norm(`${dir}\\${name}`);
/** path가 dir 자신이거나 그 안에 있는지. */
const within = (dir, path) => {
  const base = lower(dir), target = lower(path);
  return target === base || target.startsWith(base.endsWith('\\') ? base : `${base}\\`);
};
const absolute = (path) => /^(?:[A-Za-z]:\\|\\\\[^\\])/.test(path);
const clamp = (value, min, max, fallback) => (Number.isFinite(value) ? Math.min(max, Math.max(min, value)) : fallback);
const firstLine = (text) => String(text ?? '').split('\n')[0].slice(0, 400);

// ───────────────────────── 기억(신뢰, 최근) ─────────────────────────

function readList(key) {
  try {
    const value = JSON.parse(localStorage.getItem(key) || '[]');
    return Array.isArray(value) ? value.filter((entry) => typeof entry === 'string' && entry) : [];
  } catch {
    return [];
  }
}
function writeList(key, list) {
  try { localStorage.setItem(key, JSON.stringify(list)); } catch { /* 저장 공간 문제는 무시 */ }
}
/** 신뢰 목록(key: 프로필의 P.keys.trusted)에 든 폴더인지. */
const trustedIn = (key, root) => readList(key).some((path) => lower(path) === lower(root));
function trustIn(key, root) {
  if (!trustedIn(key, root)) writeList(key, [...readList(key), norm(root)].slice(-500));
}
function rememberIn(key, root) {
  writeList(key, [norm(root), ...readList(key).filter((path) => lower(path) !== lower(root))].slice(0, MAX_RECENT));
}
function forgetIn(key, root) {
  writeList(key, readList(key).filter((path) => lower(path) !== lower(root)));
}

// ───────────────────────── 항목 ─────────────────────────

/** Rust 프로젝트 항목을 만든다. */
export const createRust = (item, host, saved, onChange) => createProject(rustProfile, item, host, saved, onChange);
/** Java 프로젝트 항목을 만든다. */
export const createJava = (item, host, saved, onChange) => createProject(javaProfile, item, host, saved, onChange);

/** 실행(P.run)이 없는 프로필의 빈 실행기: 실행 자리와 [출력] 창을 두지 않는다. */
function noRunner(make) {
  return {
    controls: [], host: make('div', 'rust-out'), busy: () => false, actions: () => [], shown() {},
    sub: () => '', tone: () => '', state: () => ({}), dispose() {}, debug: () => null,
    runKey() {}, runRunnable() {}, command: () => '', stateText: () => '',
  };
}

/**
 * 프로젝트 항목을 만든다. P: 언어 프로필(lang-rust.js·lang-java.js).
 * saved: { root, analysis('on'|'off'), autosave, side, panel: { open, height }, expanded, tabs, active, drafts }
 */
function createProject(P, item, host, saved = {}, onChange = () => {}) {
  const { make, invoke } = api;
  const isTrusted = (path) => trustedIn(P.keys.trusted, path);
  const trust = (path) => trustIn(P.keys.trusted, path);
  const remember = (path) => rememberIn(P.keys.recent, path);
  const forgetRecent = (path) => forgetIn(P.keys.recent, path);
  const button = (text, title, action, className = '') => {
    const node = make('button', className, text);
    if (title) node.title = title;
    node.onclick = action;
    return node;
  };
  const setStatus = (text) => api.setStatus(`${P.label}: ${text}`);

  // ── 상태 ──
  let root = '';
  /** 되살리려던 프로젝트 폴더가 없을 때 그 경로(상태에 그대로 남겨 다음에 다시 찾는다). */
  let lostRoot = '';
  let project = '';
  let analysis = saved.analysis === 'off' ? 'off' : 'on';
  let autosave = saved.autosave !== false;
  /** 선택 사항: 저장할 때 포맷(기본 끔), 인레이 힌트(기본 켬). */
  const options = {
    formatOnSave: saved.options?.formatOnSave === true,
    inlayHints: saved.options?.inlayHints !== false,
  };
  let disposed = false, shown = false;
  const tabs = [];
  let current = null;
  const listed = new Map();      // 폴더(견주는 꼴) → 그 안의 것들 [{ name, dir, dim }]
  const expanded = new Set((Array.isArray(saved.expanded) ? saved.expanded : []).filter((path) => typeof path === 'string').map(lower));
  let selected = '';             // 나무에서 고른 줄(견주는 꼴)
  const diagnostics = new Map(); // 파일(견주는 꼴) → { path, items: LSP 진단[] }
  let counts = { error: 0, warning: 0 };
  let lsp = null;
  /** 'idle' | 'starting' | 'ready' | 'error'(띄우지 못함) | 'failed'(거듭 죽어 멈춤) | 'resting'(오래 가려져 내림) */
  let server = 'idle';
  let serverNote = '';
  let crashes = [];
  /** 띄우는 시도의 번호(띄우는 사이 내리거나 다시 띄우면 앞의 시도는 버린다). */
  let startToken = 0;
  let restartTimer = 0, restTimer = 0, tickTimer = 0, ticks = 0, ticking = false;
  let sideWidth = clamp(saved.side, 140, 640, 230);
  let panelOpen = saved.panel?.open !== false;
  let panelHeight = clamp(saved.panel?.height, 70, 900, 170);
  let heldScroll = null;

  // ── 화면 ──
  const rootEl = make('div', 'doc rust');
  const emptyEl = make('div', 'rust-empty');
  const bar = make('div', 'doc-bar rust-bar');
  const $title = make('span', 'doc-title rust-title');
  const $chip = make('span', 'rust-chip');
  const $chipAct = button('', '', () => {}, 'rust-chip-act');
  $chipAct.hidden = true;
  const $problems = button('문제', '아래의 [문제] 창 열기·닫기', () => togglePanel());
  const $auto = make('label', 'rust-auto');
  const $autoBox = make('input');
  $autoBox.type = 'checkbox';
  $autoBox.checked = autosave;
  $autoBox.onchange = () => { autosave = $autoBox.checked; notifySoon(true); if (autosave) saveAll({ auto: true }); };
  $auto.title = '편집기에서 다른 곳으로 갈 때(초점을 잃을 때, 탭을 바꿀 때, 항목이 가려질 때, 앱을 닫을 때) 저장합니다';
  $auto.append($autoBox, ' 자동 저장');
  const $more = button('⋯', '메뉴', (ev) => barMenu(ev));
  /** 실행 구성·직접 입력 칸·▶ 실행/■ 멈춤(rust-run.js가 채운다). */
  /** 프로젝트의 종류 이름표(Java: "Maven · Spring Boot", "Eclipse · 웹" …). */
  const $kind = make('span', 'rust-kind');
  $kind.hidden = true;
  /** 편집만 하는 프로젝트의 까닭(Java: Gradle). 비어 있지 않으면 분석·실행을 하지 않는다. */
  let editOnly = '';
  const runSlot = make('span', 'rust-run-slot');
  runSlot.hidden = !P.run;
  bar.append($title, $kind, $chip, $chipAct, make('span', 'rust-flex'), runSlot, $problems, $auto, $more);

  const trustBar = make('div', 'rust-trust');
  trustBar.hidden = true;
  /** 프로필이 쓰는 알림 띠(Java: 프로젝트의 자바 판과 JDK가 다름). ph.notice로 채운다. */
  const noticeBar = make('div', 'rust-trust rust-notice');
  noticeBar.hidden = true;

  const body = make('div', 'rust-body');
  const side = make('div', 'rust-side');
  const sideHead = make('div', 'code-side-head rust-side-head');
  sideHead.append(make('span', '', '파일'),
    button('+파일', '새 파일', () => newEntry(false)),
    button('+폴더', '새 폴더', () => newEntry(true)),
    button('⟳', '트리 새로 고침', () => relist(true)));
  const treeEl = make('div', 'code-tree rust-tree');
  treeEl.tabIndex = 0;
  side.append(sideHead, treeEl);
  const sideGrip = make('div', 'code-grip rust-grip');
  const main = make('div', 'rust-main');
  const tabsEl = make('div', 'code-tabs rust-tabs');
  const banner = make('div', 'rust-banner');
  banner.hidden = true;
  const editors = make('div', 'rust-editors');
  const noneEl = make('div', 'rust-none', '왼쪽 트리에서 파일을 선택하세요.');
  editors.append(noneEl);
  const statusEl = make('div', 'rust-status');
  const panel = make('div', 'rust-panel');
  const panelGrip = make('div', 'rust-pgrip');
  const panelHead = make('div', 'rust-panel-head');
  const panelBody = make('div', 'rust-panel-body');
  panelBody.tabIndex = 0;
  /** [출력] 창의 자리. xterm.js를 떼었다 붙이지 않게 panelBody와 따로 두고, [출력]을 볼 때만 보인다. */
  const outSlot = make('div', 'rust-out-slot');
  outSlot.hidden = true;
  panel.append(panelGrip, panelHead, panelBody, outSlot);
  main.append(tabsEl, banner, editors, statusEl, panel);
  body.append(side, sideGrip, main);
  rootEl.append(emptyEl, bar, trustBar, noticeBar, body);
  host.append(rootEl);

  /**
   * 아래 창의 탭들: { label(), render(node), actions?() — 머리 오른쪽에 둘 것, shown?() — 거짓이면 탭을 숨긴다, slot? — 자기 자리를 쓰는 창 }.
   * [찾기 결과]·[매크로]는 기능 모듈이 addPane으로 더한다(내용이 생겼을 때만 보인다).
   */
  const PANES = {
    problems: {
      label: () => `문제${counts.error + counts.warning ? ` ${counts.error + counts.warning}` : ''}`,
      render: renderProblems,
      actions: () => (counts.error + counts.warning
        ? [button('Claude에 넣기', '보이는 문제(오류·경고)를 모두 Claude 세션 입력창에 넣기', (ev) => problemsToClaude(null, ev), 'rust-pact')]
        : []),
    },
    output: {
      label: () => `출력${runner?.busy() ? ' ●' : ''}`,
      render: () => {},
      slot: true,
      actions: () => runner?.actions() || [],
      // 실행이 없는 프로필(Java 1단계)은 [출력] 창을 두지 않는다.
      shown: () => !!P.run,
    },
  };
  let paneOn = saved.pane === 'output' && P.run ? 'output' : 'problems';
  let listedProblems = 0; // [문제] 창에 보인 진단 줄 수(0이면 안내 글을 보이고 있다)

  // ───────── 기능 모듈에 주는 창구 ─────────

  // 프로젝트 안은 상대 경로로, 라이브러리 소스는 크레이트·표준 라이브러리(Java는 jar) 이름부터 짧게 보인다(목록·결과 창에 쓰는 글).
  const relative = (path) => {
    if (root && within(root, path) && lower(path) !== lower(root)) return norm(path).slice(norm(root).length + 1);
    const p = norm(path);
    return P.libraryName(p) || p;
  };

  // ───────── 라이브러리 문서(Java의 jdt:// — 디스크의 파일이 아니다) ─────────

  /** 읽기 전용 탭의 경로(소문자) → 서버의 URI. 서버가 준 위치를 경로로 바꿀 때 적어 둔다. */
  const virtualUris = new Map();
  const virtualUri = (path) => virtualUris.get(lower(path)) || null;
  /** 서버가 준 URI → 경로: file: URI는 디스크 경로, 프로필이 아는 라이브러리 URI(jdt:)는 `jdt:\…` 꼴의 읽기 전용 경로. */
  function pathOfUri(uri) {
    const plain = uriToPath(uri);
    if (plain) return plain;
    const pseudo = P.lsp.virtualPath?.(uri);
    if (!pseudo) return null;
    if (virtualUris.size > 2000) virtualUris.clear();
    virtualUris.set(lower(pseudo), String(uri));
    return pseudo;
  }
  /** 그 파일을 열 수 있으면 표(stamp), 아니면 null. 라이브러리 문서는 늘 연다. */
  async function stampOf(path) {
    if (virtualUri(path)) return 0;
    const [stamp] = await invoke('rust_stamps', { root, paths: [path] }).catch(() => [null]);
    return stamp ?? null;
  }
  /** 파일의 글(rust_file_read의 답 꼴 { text }). 라이브러리 문서는 서버에서 받는다. */
  async function readText(path) {
    const uri = virtualUri(path);
    if (!uri) return invoke('rust_file_read', { root, path });
    const client = ide.lsp();
    if (!client || !P.lsp.libraryDoc) throw new Error('분석 서버가 준비되지 않았습니다.');
    return { text: await P.lsp.libraryDoc(client, uri) };
  }
  /**
   * 분석 기능 모듈(rust-complete·nav·edit·hints)이 이 항목을 다루는 창구. 모듈은 이것만 안다(항목 안의 변수를 직접 만지지 않는다).
   *   lsp() — 준비된 LSP 클라이언트(아니면 null) · isActive(tab) — 그 탭이 지금 보이는 탭인지(아니면 아무것도 묻지 않는다)
   *   openFile(path, { focus, at }) · tabOf(view) · tabFor(path) · addPane(id, { label(), render(node) }) · showPane(id)
   *   track(tab) — 그 뒤의 편집을 모아 위치를 옮겨 주는 것 { map(pos, assoc), stop() }
   *   run(runnable) — ▶를 눌렀을 때(onRun: 3단계가 cargo 실행 창을 붙일 자리)
   */
  const ide = {
    make, invoke, setStatus,
    showMenu: (ev, items) => api.showMenu(ev, items),
    ask: (title, placeholder, value, opts) => api.ask(title, placeholder, value, opts),
    linkOpen: (url) => invoke('link_open', { target: url, cwd: root || item.cwd || '', openFile: false, line: null, col: null }).catch((err) => setStatus(`열지 못했습니다: ${err}`)),
    root: () => root,
    // 서버가 준비된 뒤에만 준다(Java는 initialize 답 뒤에도 프로젝트를 가져오는 동안은 준비되지 않았다).
    lsp: () => (lsp && lsp.state === 'ready' && server === 'ready' ? lsp : null),
    /** 분석이 아직 끝나지 않았는지(이때의 빈 답은 "없다"가 아니다). */
    analyzing: () => busy(),
    /** 호버·완성 문서의 이름 없는 코드를 강조할 언어, 서버 확장 기능, 심벌의 "담은 것 + 이름" 사이, 화면 글. */
    language: P.language,
    features: P.features,
    symbolJoint: P.symbolJoint,
    texts: P.texts,
    referencesTimeout: P.referencesTimeout,
    pathOfUri: (uri) => pathOfUri(uri),
    stampOf: (path) => stampOf(path),
    readText: (path) => readText(path),
    /** 서버가 시킨 명령 가운데 프로필이 아는 것(Java의 java.apply.workspaceEdit 등). 했으면 참. */
    serverCommand: (target, command, helpers) => !!P.lsp.serverCommand?.(ph, target, command, helpers),
    isActive: (tab) => !disposed && shown && !document.hidden && !!tab && tab === current && !!tab.view,
    current: () => current,
    tabs: () => tabs,
    tabOf: (target) => tabs.find((tab) => tab.view === target) || null,
    tabFor: (path) => tabs.find((tab) => tab.key === lower(path)) || null,
    openFile: (path, opts) => openFile(path, opts),
    load: (tab) => load(tab),
    pickHost: () => main,
    addPane(id, pane) { PANES[id] = pane; if (root) paintPanel(); },
    showPane(id) {
      if (!PANES[id]) return;
      paneOn = id;
      panelOpen = true;
      paintPanel();
      renderPane();
      notifySoon(true);
    },
    renderPane() { paintPanel(); renderPane(); },
    retarget: (from, to) => retarget(from, to),
    relist: () => relist(true),
    closeInside: (path) => closeInside(path),
    autosave: () => autosave,
    autosaveTab: (tab) => autosaveTab(tab),
    newEol: () => newEol(),
    /** 열지 않은 파일을 디스크에서 바로 고쳤다(나무를 다시 읽게). */
    fileWritten: (path) => { changedDirs.add(lower(dirOf(path))); P.lsp.touched?.(ph, [{ path: norm(path), type: 2 }]); },
    /** 그 탭에서 startLine~endLine(0부터)에 걸친 LSP 진단(코드 액션에 함께 보낸다). */
    diagnosticsAt: (tab, startLine, endLine) => (diagnostics.get(tab.key)?.items || [])
      .filter((d) => d.range?.start && d.range.start.line <= endLine && (d.range.end?.line ?? d.range.start.line) >= startLine).slice(0, 50),
    /** 그 탭의 파일에 있는 오류 등급 진단의 수(등급이 없는 것은 오류로 센다 — [문제] 창과 같게). */
    errorCount: (tab) => (diagnostics.get(tab.key)?.items || []).filter((d) => (SEVERITY[d.severity] || 'error') === 'error').length,
    track(tab) {
      const tracker = {
        changes: null,
        map(pos, assoc = -1) { return this.changes ? this.changes.mapPos(Math.min(pos, this.changes.length), assoc) : pos; },
        stop() { tab.trackers?.delete(tracker); },
      };
      (tab.trackers ??= new Set()).add(tracker);
      setTimeout(() => tracker.stop(), 15000);
      return tracker;
    },
    options,
    run: (runnable) => onRun(runnable),
    /** ▶를 찾는 길: 프로필이 따로 찾으면(Java: documentSymbol과 주석 표시) 그것, 아니면 rust-analyzer의 experimental/runnables. */
    runnables: P.run?.runnables ? (client, tab, target, opts) => P.run.runnables(ph, client, tab, target, opts) : null,
    runCommand: (view, command) => edit.runCommand(view, command),
    signatureHelp: (view) => complete.signatureHelp(view),
    norm, lower, within, nameOf, dirOf, join, relative,
    fileIcon: (path) => fileIcon(path),
  };
  const complete = createComplete(ide);
  const nav = createNav(ide);
  const edit = createEdit(ide);
  const hints = createHints(ide);
  const features = [complete, nav, edit, hints];

  /**
   * 언어 프로필(P)이 이 항목을 다루는 창구. 프로필은 이것만 안다.
   *   data — 서버별 상태를 둘 곳(Rust: serverStatus, Java: 진행 보고·JDK·Lombok …), info — 프로젝트 정보(앱의 답 그대로)
   *   client() — 지금의 LSP 클라이언트(준비 전이어도) · lsp() — 준비된 것만 · ready(client) — 준비됐다고 알린다
   */
  const ph = {
    make, button, invoke, api, item,
    data: {},
    root: () => root,
    norm, join, absolute,
    setStatus,
    trusted: () => !!root && isTrusted(root),
    disposed: () => disposed,
    client: () => lsp,
    lsp: () => ide.lsp(),
    /** 서버에 연 문서(디스크의 파일)의 URI. */
    openDocs: () => tabs.filter((tab) => !tab.virtual && !!lsp?.isOpen(tab.uri)).map((tab) => tab.uri),
    /** 열린 파일(서버가 준 URI)이 쓰는 들여쓰기 한 단계. 열려 있지 않으면 undefined. */
    unitOf(uri) {
      const path = uri ? uriToPath(String(uri)) : null;
      return path ? tabs.find((tab) => tab.key === lower(path))?.view?.state.facet(indentUnit) : undefined;
    },
    ready: (client) => markReady(client),
    hints: () => hints,
    /** 시그니처 도움말을 연다(그 자리가 호출 안이 아니면 서버가 빈 답을 주어 아무것도 뜨지 않는다). */
    signatureHelp: (target) => complete.signatureHelp(target),
    progressSoon: () => progressSoon(),
    paintChip: () => paintChip(),
    restartServer: () => restartServer(),
    /** 분석 서버를 띄우지 못한 까닭(그 상태가 아니면 빈 글). */
    startError: () => (server === 'error' ? serverNote : ''),
    /** 프로젝트의 정보를 디스크에서 다시 읽는다. 달라졌으면 참. */
    refreshInfo: () => refreshInfo(),
    installFromChip: () => installAnalyzer(),
    renderEmpty: (note) => renderEmpty(note),
    openProject: (path, opts) => openProject(path, opts),
    /** 분석 서버에서 받은 읽기 전용 탭(라이브러리·JDK 소스)을 닫는다: 서버의 JDK가 바뀌면 글도 달라진다. */
    closeVirtual: () => closeTabs(tabs.filter((tab) => tab.virtual)),
    /** 알림 띠: 글과 버튼 [[이름, 설명, 할 일(ev)]]. 글이 비면 숨긴다. keep: 할 일이 늘 같은 버튼(글만 바뀔 때 그대로 둔다). */
    notice(text, buttons, { keep = false } = {}) {
      noticeBar.hidden = !text;
      // 버튼이 같으면 글만 바꾼다(받는 동안의 퍼센트): 버튼을 누르는 순간에 새 버튼으로 바뀌면 누름이 사라진다.
      const same = text && buttons.length && noticeBar.dataset.buttons === JSON.stringify(buttons.map(([label]) => label)) && noticeBar.dataset.keep === '1' && noticeBar.firstChild;
      noticeBar.dataset.buttons = JSON.stringify(buttons.map(([label]) => label));
      noticeBar.dataset.keep = keep ? '1' : '';
      if (same && keep) { noticeBar.firstChild.textContent = text; return; }
      noticeBar.replaceChildren(...(text ? [make('span', 'rust-trust-text', text), ...buttons.map(([label, tip, action]) => button(label, tip, (ev) => { action(ev); refocus(); }))] : []));
    },
  };
  // 프로필이 도구 줄에 두는 것(Java: 프로젝트 JDK 버튼).
  if (P.barTool) $chipAct.after(P.barTool(ph));

  /**
   * ▶(실행 가능한 것)를 눌렀을 때. runnable은 rust-analyzer의 experimental/runnables 항목 그대로다:
   * { label, kind: 'cargo', location, args: { cargoArgs, executableArgs, cwd, workspaceRoot, environment } }.
   * 그 cargo 인자·폴더로 [출력] 창에서 실행한다(테스트 하나만 돌리기 포함). 실행 구성의 맨 위에 남아 F5로 다시 돌린다.
   */
  function onRun(runnable) {
    if (!runner) return;
    setStatus(`${runnableTitle(runnable)} — ${runnableCommand(runnable)}`);
    runner.runRunnable(runnable);
  }

  // ───────── Claude에 넣기 ─────────

  /** Claude 세션에 줄 경로: 항목의 워크스페이스 폴더 안이면 그 폴더 기준(Claude 세션이 그 폴더에서 일한다), 아니면 전체 경로. */
  const claudePath = (path) => {
    const base = item.cwd || '';
    return base && within(base, path) && lower(path) !== lower(base) ? norm(path).slice(norm(base).replace(/\\$/, '').length + 1) : norm(path);
  };
  /** 진단 하나를 한 줄로: `src\main.rs:3:5 오류: … (E0425)` */
  const problemLine = (path, d) => {
    const sev = SEVERITY[d.severity] || 'error';
    const at = d.range?.start || { line: 0, character: 0 };
    const code = typeof d.code === 'string' || typeof d.code === 'number' ? ` (${d.code})` : '';
    return `${claudePath(path)}:${(at.line ?? 0) + 1}:${(at.character ?? 0) + 1} ${SEVERITY_NAME[sev]}: ${String(d.message ?? '').slice(0, 2000)}${code}`;
  };
  /** 문제를 Claude 세션 입력창에 넣는다. only: [{ path, d }] (없으면 [문제] 창에 보이는 오류·경고 모두, 100개까지). */
  function problemsToClaude(only, ev) {
    let list = only;
    if (!list) {
      list = [];
      for (const file of diagnostics.values()) for (const d of file.items) if (d.severity === 1 || d.severity === 2) list.push({ path: file.path, d });
      list.sort((a, b) => (a.d.severity || 1) - (b.d.severity || 1) || a.path.localeCompare(b.path) || (a.d.range?.start?.line ?? 0) - (b.d.range?.start?.line ?? 0));
    }
    if (!list.length) { setStatus('넣을 문제가 없습니다.'); return; }
    const shown = list.slice(0, 100);
    const head = list.length === 1 ? '' : `${P.label} ${root}의 문제 ${list.length}개${list.length > shown.length ? `(앞의 ${shown.length}개)` : ''}:\n`;
    api.toClaude?.(item, `${head}${shown.map(({ path, d }) => `${list.length === 1 ? '' : '- '}${problemLine(path, d)}`).join('\n')}\n`, ev);
  }
  /** 편집기에서 고른 코드(또는 커서 줄)의 경로와 줄 번호를, withCode면 코드까지 Claude 세션 입력창에 넣는다. */
  function codeToClaude(tab, target, ev, withCode) {
    const doc = target.state.doc;
    const sel = target.state.selection.main;
    const first = doc.lineAt(sel.from).number;
    let last = doc.lineAt(sel.to).number;
    if (sel.to > sel.from && doc.lineAt(sel.to).from === sel.to && last > first) last -= 1; // 다음 줄 맨 앞에서 끝난 선택
    const where = `${claudePath(tab.path)}:${first}${last > first ? `-${last}` : ''}`;
    const code = withCode ? `\n\`\`\`${P.fence(tab.path)}\n${doc.sliceString(doc.line(first).from, doc.line(last).to)}\n\`\`\`\n` : ' ';
    api.toClaude?.(item, `${where}${code}`, ev);
  }

  /** 편집기 메뉴(오른쪽 클릭): 누른 자리로 커서를 옮기고(선택 밖이면) 분석 기능을 보인다. */
  function editorMenu(tab) {
    return EditorView.domEventHandlers({
      contextmenu(ev, target) {
        ev.preventDefault();
        if (target.composing) return true;
        const pos = target.posAtCoords({ x: ev.clientX, y: ev.clientY });
        const sel = target.state.selection.main;
        if (pos != null && (pos < sel.from || pos > sel.to)) target.dispatch({ selection: { anchor: pos } });
        const at = pos ?? sel.head;
        const ready = !!lsp && lsp.state === 'ready' && lsp.isOpen(tab.uri);
        const items = ready ? [...nav.menu(target, at), ...edit.menu(target)] : [{ caption: editOnly ? editOnly : analysis === 'off' ? '분석을 끈 프로젝트입니다.' : '분석 서버가 준비되지 않았습니다.' }];
        items.push({ label: '이 파일의 구조…  (Ctrl+F12)', action: () => nav.outline(target), disabled: !ready },
          { label: '심벌 찾기…  (Ctrl+T)', action: () => nav.symbols(target), disabled: !ide.lsp() },
          { label: '파일 찾기…  (Ctrl+P)', action: () => nav.files() });
        // Claude에 넣기: 경로와 줄 번호, 고른 코드, 이 줄의 문제.
        const line = target.state.doc.lineAt(at).number - 1;
        const here = (diagnostics.get(tab.key)?.items || []).filter((d) => d.severity !== 4 && d.range?.start
          && d.range.start.line <= line && (d.range.end?.line ?? d.range.start.line) >= line);
        items.push({ caption: 'Claude' },
          { label: 'Claude에 넣기: 경로와 줄 번호', action: () => codeToClaude(tab, target, ev, false) },
          ...(target.state.selection.main.empty ? [] : [{ label: 'Claude에 넣기: 경로와 이 코드', action: () => codeToClaude(tab, target, ev, true) }]),
          ...(here.length ? [{ label: `Claude에 넣기: 이 줄의 문제${here.length > 1 ? ` ${here.length}개` : ''}`, action: () => problemsToClaude(here.map((d) => ({ path: tab.path, d })), ev) }] : []));
        api.showMenu(ev, items);
        return true;
      },
    });
  }

  const unwatchFont = watchCodeFont(({ family, size }) => {
    rootEl.style.setProperty('--rust-font', family);
    rootEl.style.setProperty('--rust-size', `${size}px`);
    for (const tab of tabs) tab.view?.requestMeasure();
  });

  // ───────── 사이드바와 상태 알림(묶어서) ─────────

  let notifyTimer = 0, lastSignature = '';
  const signature = () => `${view.title()}|${view.sub()}|${view.tone()}`;
  /** 사이드바(제목·아랫줄·색)가 바뀌었거나 저장할 상태가 바뀌었으면(force) 1초 안에 한 번 알린다. */
  function notifySoon(force = false) {
    if (disposed || notifyTimer) return;
    if (!force && signature() === lastSignature) return;
    notifyTimer = setTimeout(() => {
      notifyTimer = 0;
      if (disposed) return;
      lastSignature = signature();
      onChange();
    }, 1000);
  }

  let draftTimer = 0;
  /**
   * 치는 동안에도 가끔 초안을 적는다: 자동 저장은 초점을 잃을 때 하므로, 그 전에 앱이 갑자기 끝나면 처음 친 글만 남는다.
   * 초안에 담지 않는 큰 글(DRAFT_BUDGET)은 적어도 남지 않으므로 하지 않는다.
   */
  function draftSoon(doc) {
    if (draftTimer || doc.length > DRAFT_BUDGET) return;
    draftTimer = setTimeout(() => {
      draftTimer = 0;
      if (tabs.some((tab) => tab.view && tab.dirty)) notifySoon(true);
    }, DRAFT_MS);
  }

  // ───────── cargo 실행([출력] 창) ─────────

  /** 신뢰하지 않은 프로젝트에서 실행해도 된다고 이 항목에서 한 번 답했는지(그 폴더). 앱을 다시 켜면 다시 묻는다. */
  let runAllowed = '';
  /** Cargo 작업 공간의 폴더(이 프로젝트가 작업 공간의 한 패키지일 때). 출력의 상대 경로를 풀 때 쓴다. */
  let workspaceRoot = '';
  /**
   * 실행 전에: 신뢰하지 않은 프로젝트면 한 번 묻고(실행하면 이 프로젝트의 코드가 이 컴퓨터에서 돈다), 저장하지 않은 탭을 저장한다.
   * 한글 조합 중인 탭은 조합이 끝나기를 기다린다. 저장하지 못한 것이 있으면 실행하지 않는다(디스크의 옛 내용으로 돌지 않게).
   */
  async function prepareRun() {
    if (!root) return false;
    if (editOnly) { setStatus(editOnly); return false; }
    if (!isTrusted(root) && runAllowed !== lower(root)) {
      const ok = confirm(P.texts.runTrust(root, ph.data.info?.kind));
      if (!ok) return false;
      runAllowed = lower(root);
    }
    const dirty = tabs.filter((tab) => tab.view && tab.dirty && !tab.readonly && !tab.deleted);
    if (!dirty.length) return true;
    for (const tab of dirty) {
      if (!tab.view) continue;
      // 거짓: 기다리는 사이 탭이 닫혔거나(편집기가 없어짐) 5초가 넘도록 조합 중이다. 조합 중이면 반쯤 친 글로 돌지 않게 멈춘다.
      if ((await whenNotComposing(tab.view)) === false && tabs.includes(tab) && tab.view?.composing) {
        setStatus(`"${nameOf(tab.path)}"에서 한글을 입력하는 중이라 실행하지 않았습니다. 입력을 마친 뒤 다시 실행하세요.`);
        return false;
      }
    }
    // 기다리는 사이 닫힌 탭은 뺀다(닫을 때 저장할지 이미 물었다).
    const list = dirty.filter((tab) => tabs.includes(tab) && tab.view);
    if (!list.length) return true;
    const results = await Promise.all(list.map((tab) => save(tab)));
    const failed = list.filter((_, index) => !results[index]);
    if (failed.length) {
      setStatus(`저장하지 못한 파일이 있어 실행하지 않았습니다: ${failed.map((tab) => nameOf(tab.path)).join(', ')}`);
      return false;
    }
    setStatus(`실행 전에 저장했습니다: ${list.map((tab) => nameOf(tab.path)).join(', ')}`);
    return true;
  }
  const runner = !P.run ? noRunner(make) : createRunner({
    make, invoke, setStatus, Channel: api.Channel,
    showMenu: (ev, items) => api.showMenu(ev, items),
    look: () => api.look?.() || { termFamily: 'Consolas', termPixels: 13, termTheme: {}, contrast: 1, rain: false },
    scrollback: api.scrollback || 5000,
    root: () => root,
    workspaceRoot: () => workspaceRoot,
    async prepare() {
      if (!(await prepareRun())) return false;
      await P.run.before?.(ph);
      return !disposed && !!root;
    },
    showOutput: () => ide.showPane('output'),
    /** 그 자리를 연다. tabWidth를 주면 character는 탭을 그 칸으로 센 화면 열이다(javac의 열 번호). */
    async openAt(path, line, character, { tabWidth = 0 } = {}) {
      if (!root) return false;
      const [stamp] = await invoke('rust_stamps', { root, paths: [path] }).catch(() => [null]);
      if (stamp == null || disposed) return false;
      const tab = await openAt(path, { start: { line, character: tabWidth ? 0 : character }, end: { line, character: tabWidth ? 0 : character } });
      if (tabWidth && tab?.view && current === tab && line < tab.view.state.doc.lines) {
        const text = tab.view.state.doc.line(line + 1).text;
        let col = 0, index = 0;
        while (index < text.length && col < character) {
          col = text[index] === '\t' ? (Math.floor(col / tabWidth) + 1) * tabWidth : col + 1;
          index += 1;
        }
        const from = tab.view.state.doc.line(line + 1).from + index;
        tab.view.dispatch({ selection: { anchor: from }, effects: EditorView.scrollIntoView(from, { y: 'center' }) });
      }
      return true;
    },
    /** 서버가 준 URI(라이브러리의 jdt:// 등)를 연다. */
    async openUri(uri, line) {
      const path = pathOfUri(uri);
      if (!path || !root || disposed) return false;
      if (!virtualUri(path) && (await stampOf(path)) == null) return false;
      await openAt(path, { start: { line, character: 0 }, end: { line, character: 0 } });
      return true;
    },
    spec: P.run?.spec?.(ph, { current: () => (current?.view && !current.virtual ? { path: current.path, text: current.view.state.doc.toString() } : null) }),
    toClaude: (text, ev) => api.toClaude?.(item, text, ev),
    linkOpen: (url) => ide.linkOpen(url),
    // 만드는 동안(프로젝트를 열기 전)에도 불린다: 그때는 아직 알릴 것이 없다.
    changed: (force) => { if (!root || disposed) return; if (panelOpen) paintPanel(); notifySoon(force); },
    finished: (info) => api.finished?.(item, info),
    clippy: () => P.run.clippy?.(api),
  }, saved.run || {});
  runSlot.append(...runner.controls);
  outSlot.append(runner.host);

  // ───────── 빈 화면 ─────────

  function renderEmpty(note = '') {
    const zone = emptyZone(make, {
      title: P.label,
      hint: P.texts.emptyHint,
      pick: { label: '프로젝트 열기…', tip: '프로젝트 폴더 선택', action: pickProject },
      path: { placeholder: '프로젝트 폴더 경로', action: (path) => openProject(path) },
    });
    const box = zone.node.querySelector('.empty-box');
    box.classList.add('rust-empty-box');
    // 새 프로젝트는 프로필에 있을 때만(없으면 버튼을 두지 않는다).
    if (P.newProject) box.querySelector('.empty-actions')?.prepend(button(P.newProject.label, P.newProject.tip, () => P.newProject.show(ph, box)));
    if (note) box.append(make('div', 'rust-empty-note', note));
    box.append(recentSection(), P.renderTools(ph));
    emptyEl.replaceChildren(zone.node);
    emptyFocus = zone.focus;
  }
  let emptyFocus = () => {};

  function recentSection() {
    const section = make('div', 'rust-recent');
    const list = readList(P.keys.recent);
    if (!list.length) return section;
    section.append(make('div', 'rust-sec-head', '최근 프로젝트'));
    for (const path of list) {
      const row = make('div', 'rust-recent-row');
      const open = make('button', 'rust-recent-open');
      open.append(make('b', '', nameOf(path)), make('span', '', path));
      open.title = path;
      open.onclick = () => openProject(path);
      const drop = button('×', '목록에서 제거', () => { forgetRecent(path); row.remove(); }, 'rust-recent-x');
      row.append(open, drop);
      section.append(row);
    }
    return section;
  }

  async function pickProject() {
    const picked = await invoke('pick_folder', { start: item.cwd || '', title: P.texts.pickTitle }).catch(() => null);
    if (picked) await openProject(picked);
  }

  // ───────── 프로젝트 열기 ─────────

  /**
   * 프로젝트를 연다. 프로젝트 파일(Cargo.toml·pom.xml)이 없는 폴더면 위쪽의 프로젝트를 열지 묻는다. 같은 폴더를 연 다른 프로젝트 항목이 있으면
   * 그 항목을 보여 주고 이 항목은 닫는다(main.js). 되살릴 때(restoring)는 묻지 않는다.
   */
  async function openProject(given, { restoring = false, created = false } = {}) {
    const path = norm(cleanPath(given));
    if (!absolute(path)) {
      if (!restoring) renderEmpty('전체 경로를 입력하세요(예: C:\\work\\hello).');
      return false;
    }
    let info;
    try {
      info = await P.projectInfo(invoke, path);
    } catch (err) {
      if (restoring) { lostRoot = path; renderEmpty(`프로젝트 폴더를 찾을 수 없습니다: ${path}`); } else renderEmpty(String(err));
      return false;
    }
    if (disposed) return false;
    // 프로젝트 파일이 없거나, 위쪽 프로젝트의 일부로 보이는 폴더(Java: 처음 여는 것만)면 위쪽 프로젝트를 열지 묻는다.
    if (!restoring && !created && info.parent && (!info.manifest || (info.part && !isTrusted(path)))
      && confirm(P.texts.noManifestAsk(info.parent, info.manifest))) return openProject(info.parent);
    if (disposed) return false;
    if (!info.manifest) {
      if (restoring) lostRoot = path;
      renderEmpty(P.texts.noManifest(path, info));
      return false;
    }
    const memberOf = info.whole ? norm(info.whole) : '';
    // Cargo 작업 공간의 한 패키지(멤버)·Maven 여러 모듈 프로젝트의 한 모듈 폴더다: 전체를 열지 이 폴더만 열지 묻는다(이 폴더만 열면
    // 다른 패키지·모듈의 파일을 열 수 없다: 정의로 가기·[문제]의 줄·출력의 위치). 되살릴 때는 묻지 않는다(전에 고른 대로).
    if (memberOf && !restoring) {
      const choice = await askWorkspace(path, memberOf);
      if (disposed || choice == null) { if (!disposed) renderEmpty(); return false; }
      if (choice === 'workspace') return openProject(memberOf);
    }
    if (!restoring && api.openElsewhere?.(path, item)) return false;
    root = path;
    lostRoot = '';
    project = info.name || nameOf(path);
    workspaceRoot = memberOf;
    ph.data.info = info.raw;
    runner.relabel?.();
    // 위쪽 폴더의 설정(Cargo 작업 공간·.cargo\config·rust-toolchain, Maven 부모 pom·.mvn) 가운데 아직 신뢰하지 않은 것: 이 프로젝트의 분석·실행에 함께 적용된다.
    upperUntrusted = info.upper.filter((dir) => typeof dir === 'string' && !isTrusted(dir)).map(norm);
    remember(root);
    // 여기서 만든 새 프로젝트는 묻지 않고 신뢰한다. 단 위쪽에 신뢰하지 않은 설정이 있으면(받아 온 작업 공간 안에 만든 것 등) 묻는다.
    if (created && !upperUntrusted.length) trust(root);
    if (info.error) setStatus(P.texts.readError(info.error));
    else if (memberOf && !restoring) setStatus(P.texts.memberOnly(project, memberOf));
    emptyEl.replaceChildren();
    rootEl.classList.add('open');
    showInfo(info);
    side.style.width = `${sideWidth}px`;
    paintPanel();
    renderPane();
    paintTrust();
    paintChip();
    P.opened?.(ph);
    renderTabs();
    showEditor(null);
    await relist(true);
    if (!restoring) {
      // 처음 여는 프로젝트는 프로필이 정한 첫 파일(Rust: src/main.rs, 없으면 src/lib.rs, Cargo.toml)을 연다.
      const first = await P.firstFile(ph);
      if (first && !disposed && root) {
        expanded.add(lower(dirOf(first)));
        await relist(true);
        await openFile(first, { focus: true });
      }
    }
    onChange();
    if (shown) maybeStart();
    return true;
  }

  /** 프로젝트의 이름·이름표·편집만인지를 도구 줄에 보인다. */
  function showInfo(info) {
    $title.textContent = project;
    $title.title = info.label ? `${root}\n${info.label}` : root;
    $kind.textContent = info.label || '';
    $kind.hidden = !info.label;
    runSlot.hidden = !P.run || !!info.editOnly;
    editOnly = info.editOnly || '';
  }

  /** 연 뒤에 바뀐 프로젝트 파일(pom.xml 등)을 다시 읽는다. 읽지 못하거나(고치는 중) 프로젝트가 아니게 됐으면 알던 것을 그대로 쓴다. 달라졌으면 참. */
  async function refreshInfo() {
    const at = root;
    const info = at ? await P.projectInfo(invoke, at).catch(() => null) : null;
    if (!info || disposed || root !== at || !info.manifest || info.error) return false;
    if (JSON.stringify(info.raw) === JSON.stringify(ph.data.info)) return false;
    ph.data.info = info.raw;
    project = info.name || nameOf(root);
    showInfo(info);
    runner.relabel?.();
    paintChip();
    notifySoon(true);
    return true;
  }

  /** 묻는 중인 고르기(작업 공간 전체/이 폴더만)의 답을 받을 곳. 항목을 닫으면 null로 끝낸다. */
  let choosing = null;
  /** 작업 공간·여러 모듈 프로젝트의 멤버 폴더를 열 때: 'workspace'(전체) | 'member'(이 폴더만) | null(취소). */
  function askWorkspace(path, workspace) {
    choosing?.(null);
    return new Promise((resolve) => {
      const done = (answer) => { if (choosing !== done) return; choosing = null; resolve(answer); };
      choosing = done;
      const zone = make('div', 'empty-zone');
      const box = make('div', 'empty-box rust-empty-box');
      const all = button(P.texts.whole.all, workspace, () => done('workspace'));
      const only = button(P.texts.whole.only, path, () => done('member'));
      const actions = make('div', 'empty-actions');
      actions.append(all, only, button('취소', '', () => done(null)));
      box.append(make('div', 'empty-title', P.texts.whole.title),
        make('div', 'empty-hint', P.texts.whole.hint),
        make('div', 'rust-form-where', `${P.texts.whole.label}: ${workspace}`), make('div', 'rust-form-where', `이 폴더: ${path}`), actions);
      zone.append(box);
      emptyEl.replaceChildren(zone);
      emptyFocus = () => all.focus();
      all.focus();
    });
  }

  // ───────── 신뢰 ─────────

  /** 위쪽 폴더의 설정(Cargo·Maven) 가운데 아직 신뢰하지 않은 것(프로젝트를 열 때 정한다). */
  let upperUntrusted = [];

  /** 띠의 버튼을 누른 뒤(버튼이 사라지면 초점이 BODY로 가 Ctrl+S·F5가 먹지 않는다): 초점을 지금 편집기(없으면 나무)로 돌려준다. */
  function refocus() {
    if (disposed || !root) return;
    if (current?.view) { if (!current.view.hasFocus) current.view.focus(); } else treeEl.focus({ preventScroll: true });
  }

  function paintTrust() {
    const need = !!root && !editOnly && analysis === 'on' && !isTrusted(root);
    trustBar.hidden = !need;
    if (!need) return;
    trustBar.replaceChildren(
      make('span', 'rust-trust-text', P.texts.trust({ whole: workspaceRoot, upper: upperUntrusted, kind: ph.data.info?.kind })),
      button('신뢰하고 분석 켜기', '이 폴더를 기억해 다음부터 묻지 않습니다', () => {
        trust(root);
        analysis = 'on';
        paintTrust();
        paintChip();
        maybeStart();
        notifySoon(true);
        refocus();
      }),
      button('분석 없이 열기', '구문 강조와 편집만 사용합니다. 나중에 도구 모음에서 분석을 켤 수 있습니다', () => {
        analysis = 'off';
        paintTrust();
        paintChip();
        notifySoon(true);
        refocus();
      }),
    );
  }

  /** 분석을 켠다: 신뢰한 프로젝트면 바로 띄우고, 아니면 신뢰 확인 띠를 보인다. */
  function turnOn() {
    analysis = 'on';
    paintTrust();
    paintChip();
    maybeStart();
    notifySoon(true);
  }

  async function turnOff() {
    analysis = 'off';
    await stopServer('idle');
    paintTrust();
    paintChip();
    notifySoon(true);
  }

  // ───────── 분석 서버 ─────────

  /** 띄울 때가 됐으면 띄운다: 프로젝트가 있고, 보이고, 분석을 켰고, 신뢰했고, 아직 없고, 거듭 죽어 멈춘 것이 아닐 때. */
  function maybeStart() {
    if (disposed || !root || editOnly || !shown || analysis !== 'on' || !isTrusted(root) || lsp) return;
    if (server === 'failed' || server === 'error' || server === 'starting') return;
    startServer();
  }

  async function startServer() {
    clearTimeout(restartTimer);
    clearTimeout(readyTimer);
    const token = ++startToken;
    server = 'starting';
    serverNote = '';
    P.lsp.reset?.(ph);
    paintChip();
    notifySoon();
    // 프로필의 띄울 설정(Rust: 설정만, Java: JDK·jdtls를 확인해 java_lsp_start로 띄우는 법과 initialize 내용). 못 띄우면 오류.
    let opts;
    try {
      opts = P.lsp.options(ph);
      if (opts && typeof opts.then === 'function') opts = await opts;
    } catch (err) {
      if (token !== startToken || disposed) return;
      failedStart(String(err?.message || err));
      return;
    }
    if (token !== startToken || disposed) return;
    const client = createLsp({
      invoke, Channel: api.Channel, root, ...opts,
      onExit: (exit) => serverExited(client, exit),
      onLog: (text) => console.warn(`[${P.serverName}]`, text),
    });
    lsp = client;
    // 분석 기능(완성·호버·정의로 가기 …)의 클라이언트 기능 선언과 서버 요청 답을 더한다(시작 전에).
    for (const feature of features) client.use(feature);
    client.on('textDocument/publishDiagnostics', gotDiagnostics);
    client.on('$/progress', progressSoon);
    // 서버별 알림(Rust: experimental/serverStatus, Java: language/status·progressReport, 폴더 감시).
    P.lsp.setup(client, ph);
    client.on('window/showMessage', (params) => {
      // 오류(1)만 알린다. 서버가 준 글이므로 상태 줄에 글자로만 넣는다.
      if (params?.type === 1) setStatus(`${P.serverName}: ${firstLine(params.message)}`);
    });
    try {
      await client.start();
    } catch (err) {
      if (lsp !== client) return;
      lsp = null;
      client.stop().catch(() => {});
      // 프로필이 고쳐 다시 띄울 수 있는 것(Java: 기억한 lombok jar가 없어짐)이면 한 번 다시 띄운다.
      if (!disposed && P.lsp.startFailed?.(ph, err)) { server = 'idle'; setTimeout(maybeStart, 0); return; }
      failedStart(String(err?.message || err));
      return;
    }
    if (lsp !== client || disposed) { client.stop().catch(() => {}); return; }
    if (P.lsp.readyOnStart || readyEarly === client) markReady(client);
    // 준비됨 알림(ServiceReady)이 끝내 오지 않으면 3분 뒤 준비된 것으로 본다(그때까지 분석 기능을 묻지 않는다).
    else readyTimer = setTimeout(() => markReady(client), 3 * 60 * 1000);
  }

  let readyTimer = 0;
  /** initialize 답보다 먼저 온 준비됨 알림의 서버(Java). */
  let readyEarly = null;
  /** 서버가 준비됐다: 연 탭을 서버에 열고 분석 기능을 깨운다. */
  function markReady(client) {
    if (lsp !== client || disposed || server === 'ready') return;
    if (client.state !== 'ready') { readyEarly = client; return; }
    clearTimeout(readyTimer);
    readyEarly = null;
    server = 'ready';
    for (const tab of tabs) syncOpen(tab);
    if (current) hints.wake(current);
    paintChip();
    renderPane();
    notifySoon();
    P.lsp.afterReady?.(ph);
  }

  /** 띄우지 못했다(도구 없음 등): 도구 줄에 까닭과 버튼([설치]·[다시 시도])을 보인다. */
  function failedStart(note) {
    server = 'error';
    serverNote = note;
    paintChip();
    notifySoon();
  }

  function serverExited(client, exit) {
    if (lsp !== client) return;
    lsp = null;
    clearTimeout(readyTimer);
    P.lsp.reset?.(ph);
    clearDiagnostics();
    hints.serverGone();
    if (disposed) return;
    if (exit.expected) {
      server = 'idle';
    } else {
      const now = Date.now();
      crashes = [...crashes.filter((at) => now - at < CRASH_KEEP), now];
      const tail = String(exit.stderr || '').trim().split('\n').slice(-6).join('\n');
      serverNote = `${exit.code != null ? `종료 코드 ${exit.code}` : '종료됨'}${tail ? `\n${tail}` : ''}`;
      if (CRASH_RULES.some(([span, limit]) => crashes.filter((at) => now - at < span).length >= limit)) {
        server = 'failed';
        setStatus('분석 서버가 반복해서 종료되어 다시 시작하지 않습니다. 도구 모음의 [다시 시작]을 누르세요.');
      } else {
        server = 'idle';
        const delay = RESTART_DELAYS[Math.min(crashes.length, RESTART_DELAYS.length) - 1];
        setStatus(`분석 서버가 종료되었습니다. ${delay / 1000}초 뒤에 다시 시작합니다.`);
        restartTimer = setTimeout(maybeStart, delay);
      }
    }
    paintChip();
    renderPane();
    notifySoon();
  }

  /** 서버를 내린다. next: 내린 뒤의 상태('idle', 'resting'). */
  async function stopServer(next = 'idle') {
    clearTimeout(restartTimer);
    clearTimeout(readyTimer);
    startToken++;
    const client = lsp;
    lsp = null;
    server = next;
    P.lsp.reset?.(ph);
    clearDiagnostics();
    hints.serverGone();
    paintChip();
    if (client) await client.stop().catch(() => {});
  }

  async function restartServer() {
    crashes = [];
    await stopServer('idle');
    if (analysis !== 'on') analysis = 'on';
    paintTrust();
    maybeStart();
    paintChip();
  }

  let progressTimer = 0;
  /** 진행 알림은 쏟아진다: 0.3초에 한 번만 그린다. */
  function progressSoon() {
    if (progressTimer) return;
    progressTimer = setTimeout(() => {
      progressTimer = 0;
      if (disposed) return;
      paintChip();
      // 진단이 없을 때 [문제] 창의 안내("분석하는 중", "문제가 없습니다")도 분석 상태를 따라간다.
      if (!listedProblems) renderProblemPane();
      notifySoon();
    }, 300);
  }

  /** 서버가 바쁜 일(진행 중인 일 또는 아직 조용해지지 않음). */
  const busy = () => server === 'starting' || (server === 'ready' && (!!lsp?.progress().length || P.lsp.busy(ph)));

  function paintChip() {
    if (!root) return;
    let text = '분석 대기', tip = '', tone = '', action = null;
    if (editOnly) {
      text = '편집만';
      tip = editOnly;
    } else if (analysis === 'off') {
      text = '분석 꺼짐(편집만)';
      action = ['분석 켜기', turnOn];
    } else if (!isTrusted(root)) {
      text = '분석 꺼짐: 신뢰 확인 필요';
    } else if (server === 'starting') {
      ({ text, tip = '' } = P.lsp.chipStarting?.(ph) || { text: '분석 서버 시작 중…' });
      tone = 'busy';
    } else if (server === 'ready') {
      ({ text, tip, tone } = P.lsp.chipReady(ph, lsp));
    } else if (server === 'error') {
      text = '분석 서버를 시작하지 못했습니다';
      tip = serverNote;
      tone = 'fail';
      action = P.lsp.errorAction?.(serverNote, ph) || ['다시 시도', restartServer];
    } else if (server === 'failed') {
      text = '분석 서버가 반복해서 종료되었습니다';
      tip = serverNote;
      tone = 'fail';
      action = ['다시 시작', restartServer];
    } else if (server === 'resting') {
      text = '분석 일시 중지';
      tip = '오래 표시되지 않아 분석 서버를 종료했습니다. 다시 표시되면 시작합니다.';
    }
    $chip.textContent = text;
    $chip.title = tip;
    $chip.className = `rust-chip${tone ? ` ${tone}` : ''}`;
    $chipAct.hidden = !action;
    if (action) {
      $chipAct.textContent = action[0];
      // 누르면 버튼이 숨어 초점이 BODY로 간다: 편집기로 돌려준다.
      $chipAct.onclick = () => { action[1](); refocus(); };
    }
  }

  async function installAnalyzer() {
    $chipAct.disabled = true;
    $chip.textContent = '설치하는 중…';
    const ok = await P.install(ph, (line) => setStatus(`설치: ${firstLine(line)}`)).catch((err) => { setStatus(`설치하지 못했습니다: ${err}`); return false; });
    $chipAct.disabled = false;
    if (ok) { setStatus(P.texts.installed); restartServer(); } else paintChip();
  }

  // ───────── 진단 ─────────

  function gotDiagnostics(params) {
    const path = typeof params?.uri === 'string' ? uriToPath(params.uri) : null;
    if (!path) return;
    const key = lower(path);
    const items = Array.isArray(params.diagnostics) ? params.diagnostics.filter((d) => d && typeof d === 'object').slice(0, 2000) : [];
    if (items.length) diagnostics.set(key, { path: norm(path), items }); else diagnostics.delete(key);
    const tab = tabs.find((each) => each.key === key);
    if (tab) applyDiagnostics(tab);
    recount();
  }

  function applyDiagnostics(tab) {
    if (!tab.view) return;
    // 조합 중에 편집기를 건드리지 않는다: 조합이 끝나면 그린다.
    if (tab.view.composing) { tab.diagPending = true; return; }
    tab.diagPending = false;
    showDiagnostics(tab.view, diagnostics.get(tab.key)?.items || []);
  }

  function clearDiagnostics() {
    if (!diagnostics.size) return;
    const keys = [...diagnostics.keys()];
    diagnostics.clear();
    for (const tab of tabs) if (keys.includes(tab.key)) applyDiagnostics(tab);
    recount();
  }

  let recountTimer = 0;
  /** 수를 다시 세고 [문제] 창·나무·사이드바를 다시 그린다(진단이 쏟아져도 0.25초에 한 번). */
  function recount() {
    if (recountTimer) return;
    recountTimer = setTimeout(() => {
      recountTimer = 0;
      if (disposed) return;
      const next = { error: 0, warning: 0 };
      for (const file of diagnostics.values()) {
        for (const d of file.items) {
          if (d.severity === 2) next.warning += 1;
          else if (d.severity == null || d.severity === 1) next.error += 1;
        }
      }
      counts = next;
      paintPanel();
      renderProblemPane();
      renderTree();
      notifySoon();
    }, 250);
  }

  /** 그 파일(폴더면 그 안)의 가장 무거운 진단: 'error' | 'warning' | ''. */
  function worstUnder(path, dir) {
    let worst = '';
    if (!dir) {
      for (const d of diagnostics.get(lower(path))?.items || []) {
        if (d.severity == null || d.severity === 1) return 'error';
        if (d.severity === 2) worst = 'warning';
      }
      return worst;
    }
    for (const file of diagnostics.values()) {
      if (!within(path, file.path)) continue;
      const mark = worstUnder(file.path, false);
      if (mark === 'error') return 'error';
      if (mark) worst = mark;
    }
    return worst;
  }

  // ───────── 아래 창 ─────────

  function paintPanel() {
    panel.hidden = !panelOpen || !root;
    panel.style.height = `${panelHeight}px`;
    $problems.classList.toggle('on', panelOpen);
    const parts = [];
    if (counts.error) parts.push(`오류 ${counts.error}`);
    if (counts.warning) parts.push(`경고 ${counts.warning}`);
    $problems.textContent = parts.length ? `문제: ${parts.join(' · ')}` : '문제';
    $problems.classList.toggle('has-error', counts.error > 0);
    // 내용이 없는 탭([찾기 결과]·[매크로])은 숨긴다. 보던 탭이 숨으면 [문제]로.
    const visibleIds = Object.keys(PANES).filter((id) => !PANES[id].shown || PANES[id].shown());
    if (!visibleIds.includes(paneOn)) paneOn = 'problems';
    // 머리를 다시 그리면 누른 버튼이 사라져 초점이 BODY로 간다(F5·Ctrl+S가 먹지 않음): 누른 뒤 창의 내용(없으면 편집기)으로 돌려준다.
    panelHead.replaceChildren(...visibleIds.map((id) => {
      const tab = button(PANES[id].label(), '', () => {
        paneOn = id; paintPanel(); renderPane(); notifySoon(true);
        if (PANES[id].slot) refocus(); else panelBody.focus({ preventScroll: true });
      }, `rust-ptab${id === paneOn ? ' on' : ''}`);
      return tab;
    }), make('span', 'rust-flex'), ...(PANES[paneOn]?.actions?.() || []), button('×', '닫기', () => { togglePanel(false); refocus(); }, 'rust-pclose'));
  }

  function togglePanel(open = !panelOpen) {
    panelOpen = open;
    paintPanel();
    if (open) renderPane();
    notifySoon(true);
  }

  function renderPane() {
    if (!panelOpen || !root) return;
    const pane = PANES[paneOn];
    // 자기 자리를 쓰는 창([출력]의 터미널)은 panelBody를 비우지 않고 자리만 바꿔 보인다.
    const wasHidden = outSlot.hidden;
    panelBody.hidden = !!pane?.slot;
    outSlot.hidden = !pane?.slot;
    if (pane?.slot) { if (wasHidden) runner.shown(); return; }
    pane?.render(panelBody);
  }

  /** 진단·분석 상태가 바뀌었을 때: [문제] 창을 보고 있을 때만 다시 그린다(다른 창의 내용은 그것과 상관없다). */
  function renderProblemPane() {
    if (paneOn === 'problems') renderPane();
  }

  function renderProblems(node) {
    const rows = [];
    const rank = (file) => (within(root, file.path) ? 0 : 1);
    const files = [...diagnostics.values()].sort((a, b) => rank(a) - rank(b) || a.path.localeCompare(b.path));
    let left = MAX_PROBLEM_ROWS;
    for (const file of files) {
      // 힌트(4)는 편집기에만 보인다(목록에서는 소음이다).
      const items = file.items.filter((d) => d.severity !== 4)
        .sort((a, b) => (a.severity || 1) - (b.severity || 1) || (a.range?.start?.line ?? 0) - (b.range?.start?.line ?? 0));
      if (!items.length) continue;
      const head = make('div', 'rust-prob-file');
      const rel = within(root, file.path) ? file.path.slice(norm(root).length + 1) : file.path;
      head.append(fileIcon(file.path), make('span', 'rust-prob-name', nameOf(file.path)), make('span', 'rust-dim', dirOf(rel)), make('span', 'rust-prob-count', String(items.length)));
      rows.push(head);
      for (const d of items) {
        if (left-- <= 0) break;
        const sev = SEVERITY[d.severity] || 'error';
        const row = make('div', `rust-prob sev-${sev}`);
        const at = d.range?.start || { line: 0, character: 0 };
        const code = typeof d.code === 'string' || typeof d.code === 'number' ? String(d.code) : '';
        row.append(make('span', 'rust-prob-mark', SEVERITY_MARK[sev]), make('span', 'rust-prob-msg', firstLine(d.message)),
          make('span', 'rust-prob-src', [d.source, code].filter(Boolean).join(' ')), make('span', 'rust-prob-at', `${(at.line ?? 0) + 1}:${(at.character ?? 0) + 1}`));
        row.title = `${SEVERITY_NAME[sev]}: ${String(d.message ?? '').slice(0, 4000)}`;
        row.onclick = () => openAt(file.path, d.range);
        row.oncontextmenu = (ev) => {
          ev.preventDefault();
          api.showMenu(ev, [
            { label: '이 위치로 이동', action: () => openAt(file.path, d.range) },
            { label: 'Claude에 넣기: 이 문제', action: () => problemsToClaude([{ path: file.path, d }], ev) },
            { label: 'Claude에 넣기: 모든 문제', action: () => problemsToClaude(null, ev) },
          ]);
        };
        rows.push(row);
      }
      if (left <= 0) {
        rows.push(make('div', 'rust-prob-none', `문제가 너무 많아 앞의 ${MAX_PROBLEM_ROWS}개만 표시합니다.`));
        break;
      }
    }
    listedProblems = rows.length;
    if (!rows.length) {
      const why = editOnly ? editOnly : analysis === 'off' ? '분석을 끈 프로젝트입니다.' : server === 'ready' ? (busy() ? '분석하는 중입니다…' : '문제가 없습니다.') : '분석 서버가 켜져 있지 않습니다.';
      rows.push(make('div', 'rust-prob-none', why));
    }
    node.replaceChildren(...rows);
  }

  // ───────── 나무 ─────────

  function fileIcon(path) {
    const [mark, tone] = fileBadge(path);
    return make('i', `code-ico fi-${tone}`, mark);
  }

  /** 폴더 하나를 읽는다. 바뀌었으면 참. */
  async function listDir(dir) {
    let entries;
    try { entries = await invoke('code_list', { dir }); } catch { entries = []; }
    // 저장하는 동안 잠깐 생기는 이 앱의 임시 파일(…cypher-tmp)은 나무에 보이지 않는다.
    if (Array.isArray(entries)) entries = entries.filter((entry) => !/\.cypher-tmp$/i.test(String(entry?.name ?? '')));
    // 흐리게 보일 폴더는 프로필이 정한다(코드 보기의 규칙 bin·build·out …은 맞지 않는다: Rust의 src\bin은 소스다).
    // Rust: 숨은 폴더와 뿌리의 target, Java: 숨은 폴더와 pom.xml 옆의 target.
    const atRoot = lower(dir) === lower(root);
    if (Array.isArray(entries)) {
      const siblings = entries;
      entries = entries.map((entry) => ({ ...entry, dim: P.dimEntry(entry, { atRoot, siblings, dir, root, data: ph.data }) }));
    }
    const key = lower(dir);
    const before = listed.get(key);
    listed.set(key, entries);
    return !before || JSON.stringify(before) !== JSON.stringify(entries);
  }

  let relisting = null;
  /** 뿌리와 펼친 폴더들을 다시 읽고, 바뀐 것이 있으면(force면 늘) 나무를 다시 그린다. */
  function relist(force = false) {
    if (!root) return Promise.resolve();
    if (relisting) return relisting.then(() => (force ? relist(true) : undefined));
    relisting = (async () => {
      let changed = false;
      const walk = async (dir) => {
        if (await listDir(dir)) changed = true;
        const inner = (listed.get(lower(dir)) || []).filter((entry) => entry.dir && expanded.has(lower(join(dir, entry.name))));
        await Promise.all(inner.map((entry) => walk(join(dir, entry.name))));
      };
      await walk(root);
      if ((changed || force) && !disposed) renderTree();
    })().finally(() => { relisting = null; });
    return relisting;
  }

  function treeRow(path, entry, depth) {
    const row = make('div', `code-row${entry.dir ? ' dir' : ''}${entry.dim ? ' dim' : ''}`);
    row.dataset.path = path;
    if (entry.dir) row.dataset.dir = '1';
    row.style.paddingLeft = `${6 + depth * 14}px`;
    const key = lower(path);
    if (!entry.dir && current?.key === key) row.classList.add('current');
    if (selected === key) row.classList.add('focus');
    const open = entry.dir && expanded.has(key);
    row.append(entry.dir ? make('span', 'code-twist', open ? '▾' : '▸') : fileIcon(path), make('span', 'code-name', entry.name));
    const worst = worstUnder(path, entry.dir);
    if (worst) row.classList.add(`rust-${worst}`);
    const tab = entry.dir ? null : tabs.find((each) => each.key === key);
    if (tab?.dirty) row.classList.add('rust-dirty');
    // 링크(심볼릭 링크·정션): 지우거나 이름을 바꾸면 링크만 바뀐다(가리키는 곳은 그대로).
    if (entry.link) { row.dataset.link = '1'; row.classList.add('rust-link'); }
    row.title = entry.link ? `${path} (링크)` : path;
    return row;
  }

  function renderTree() {
    if (!root) return;
    const rows = [];
    const walk = (dir, depth) => {
      for (const entry of listed.get(lower(dir)) || []) {
        const path = join(dir, entry.name);
        rows.push(treeRow(path, entry, depth));
        if (entry.dir && expanded.has(lower(path))) walk(path, depth + 1);
      }
    };
    walk(root, 0);
    if (!rows.length) rows.push(make('div', 'code-note-row', listed.has(lower(root)) ? '빈 폴더입니다.' : '읽는 중…'));
    const scroll = treeEl.scrollTop;
    treeEl.replaceChildren(...rows);
    treeEl.scrollTop = scroll;
  }

  async function toggleDir(path) {
    const key = lower(path);
    if (expanded.has(key)) expanded.delete(key);
    else {
      expanded.add(key);
      await listDir(path);
    }
    renderTree();
    notifySoon(true);
  }

  treeEl.addEventListener('click', (ev) => {
    const row = ev.target.closest('.code-row');
    if (!row) return;
    selected = lower(row.dataset.path);
    if (row.dataset.dir) toggleDir(row.dataset.path);
    else openFile(row.dataset.path);
  });
  treeEl.addEventListener('dblclick', (ev) => {
    const row = ev.target.closest('.code-row');
    if (row && !row.dataset.dir) openFile(row.dataset.path, { focus: true });
  });
  treeEl.addEventListener('contextmenu', (ev) => {
    ev.preventDefault();
    const row = ev.target.closest('.code-row');
    if (row) { selected = lower(row.dataset.path); renderTree(); }
    treeMenu(ev, row ? row.dataset.path : root, !!row?.dataset.dir || !row);
  });
  treeEl.addEventListener('keydown', (ev) => {
    if (ev.keyCode === 229 || ev.isComposing) return;
    const row = selected ? treeEl.querySelector('.code-row.focus') : null;
    if (!row) return;
    const path = row.dataset.path;
    if (ev.key === 'F2') { ev.preventDefault(); renameEntry(path); }
    else if (ev.key === 'Delete') { ev.preventDefault(); deleteEntry(path); }
    else if (ev.key === 'Enter') { ev.preventDefault(); if (row.dataset.dir) toggleDir(path); else openFile(path, { focus: true }); }
  });

  function treeMenu(ev, path, dir) {
    const isRoot = lower(path) === lower(root);
    const where = dir ? path : dirOf(path);
    api.showMenu(ev, [
      { label: '새 파일…', action: () => newEntry(false, where) },
      { label: '새 폴더…', action: () => newEntry(true, where) },
      { label: '이름 바꾸기… (F2)', action: () => renameEntry(path), disabled: isRoot },
      { label: '삭제 (Delete)', action: () => deleteEntry(path), disabled: isRoot },
      { label: '탐색기에서 보기', action: () => reveal(path) },
      { label: '트리 새로 고침', action: () => relist(true) },
    ]);
  }

  function reveal(path) {
    invoke('link_open', { target: path, cwd: root, openFile: false, line: null, col: null })
      .catch((err) => setStatus(`탐색기에서 열지 못했습니다: ${err}`));
  }

  /** 새 파일·폴더를 만든다. 이름에 `a/b.rs`처럼 사이 폴더를 적어도 된다. 자리를 주지 않으면 나무에서 고른 곳. */
  async function newEntry(folder, where) {
    if (!root) return;
    let dir = where;
    if (!dir) {
      const row = selected ? treeEl.querySelector('.code-row.focus') : null;
      dir = row ? (row.dataset.dir ? row.dataset.path : dirOf(row.dataset.path)) : root;
    }
    const name = await api.ask(folder ? '새 폴더 이름' : '새 파일 이름', folder ? P.texts.newFolderHint : P.texts.newFileHint);
    if (!name) return;
    const parts = name.split(/[\\/]+/).filter(Boolean);
    if (!parts.length || parts.some((part) => part === '.' || part === '..')) { setStatus('쓸 수 없는 이름입니다.'); return; }
    const path = norm([dir, ...parts].join('\\'));
    try {
      await invoke(folder ? 'rust_dir_create' : 'rust_file_create', { root, path });
    } catch (err) {
      setStatus(`만들지 못했습니다: ${err}`);
      return;
    }
    P.lsp.touched?.(ph, [{ path, type: 1 }]);
    for (let up = dirOf(path); up && within(root, up) && lower(up) !== lower(root); up = dirOf(up)) expanded.add(lower(up));
    if (folder) expanded.add(lower(path));
    selected = lower(path);
    await relist(true);
    notifySoon(true);
    if (!folder) await openFile(path, { focus: true });
  }

  async function renameEntry(path) {
    if (!root || lower(path) === lower(root)) return;
    const old = nameOf(path);
    // 파일은 확장자 앞까지만 골라 둔다(바로 치면 이름만 바뀐다). 폴더·점으로 시작하는 이름은 모두.
    const dot = old.lastIndexOf('.');
    const stem = !entryOf(path)?.dir && dot > 0 ? dot : old.length;
    const name = await api.ask('새 이름', '', old, { select: [0, stem] });
    if (!name || name === old) return;
    if (/[\\/]/.test(name) || name === '.' || name === '..') { setStatus('이름에는 폴더 구분자를 쓸 수 없습니다.'); return; }
    const to = join(dirOf(path), name);
    // 그 안의 파일을 고치고 있었으면 먼저 저장한다(옮긴 뒤에는 옛 경로에 쓸 수 없다).
    const inside = tabs.filter((tab) => within(path, tab.path));
    if (autosave) await Promise.all(inside.map((tab) => autosaveTab(tab)));
    try {
      await invoke('rust_rename', { root, from: path, to });
    } catch (err) {
      setStatus(String(err));
      return;
    }
    P.lsp.touched?.(ph, [{ path, type: 3 }, { path: to, type: 1 }]);
    retarget(path, to);
    selected = lower(to);
    await relist(true);
    notifySoon(true);
  }

  /** 이름을 바꾼(옮긴) 것 안의 탭과 펼친 폴더를 새 경로로 옮긴다. 분석 서버에는 닫았다가 새 경로로 다시 연다. */
  function retarget(from, to) {
    const base = norm(from).length;
    for (const tab of tabs) {
      if (!within(from, tab.path)) continue;
      const next = norm(`${to}${tab.path.slice(base)}`);
      if (lsp?.isOpen(tab.uri)) lsp.didClose(tab.uri);
      diagnostics.delete(tab.key);
      const before = langOf(tab.path);
      tab.path = next;
      tab.key = lower(next);
      tab.uri = pathToUri(next);
      // 확장자가 바뀌었으면(.txt → .rs 등) 문법 강조를 다시 정한다.
      if (tab.view && langOf(next) !== before) setLanguage(tab.view, next, tab.large);
      syncOpen(tab);
    }
    for (const key of [...expanded]) {
      if (!within(from, key)) continue;
      expanded.delete(key);
      expanded.add(lower(`${to}${key.slice(base)}`));
    }
    renderTabs();
    paintStatus();
    recount();
    // 뒤로·앞으로 기록 중 닫힌 파일의 것도 새 경로로(열린 탭의 기록은 탭을 따라간다).
    nav.renamed?.(from, to);
  }

  /** 나무에 읽어 둔 그 항목({ name, dir, dim, link }). 없으면 null. */
  const entryOf = (path) => (listed.get(lower(dirOf(path))) || []).find((entry) => lower(join(dirOf(path), entry.name)) === lower(path)) || null;

  async function deleteEntry(path) {
    if (!root || lower(path) === lower(root)) return;
    const inside = tabs.filter((tab) => within(path, tab.path));
    const loss = inside.some((tab) => tab.dirty) ? '\n저장하지 않은 변경도 함께 사라집니다.' : '';
    const link = entryOf(path)?.link === true;
    const question = link
      ? `"${nameOf(path)}"은(는) 링크입니다. 링크만 삭제하고, 가리키는 ${entryOf(path)?.dir ? '폴더는' : '파일은'} 그대로 둡니다.\n삭제할까요?${loss}`
      : `"${nameOf(path)}"을(를) 휴지통으로 보낼까요?${loss}`;
    if (!confirm(question)) return;
    const failed = (err) => setStatus(/^취소/.test(String(err)) ? String(err) : `삭제하지 못했습니다: ${err}`);
    let result;
    try {
      result = await invoke('rust_remove', { root, path, permanent: false });
    } catch (err) {
      // 휴지통이 없는 드라이브일 때만 아주 지울지 묻는다. 휴지통이 있는데 보내지 못한 것(잠긴 파일 등)은 그 까닭만 알린다.
      if (!String(err).startsWith('trash-unavailable')) { failed(err); return; }
      if (!confirm(`"${nameOf(path)}"이(가) 있는 드라이브에는 휴지통이 없습니다(네트워크·이동식 드라이브).\n영구적으로 삭제할까요? 되돌릴 수 없습니다.`)) return;
      try {
        result = await invoke('rust_remove', { root, path, permanent: true });
      } catch (again) {
        failed(again);
        return;
      }
    }
    P.lsp.touched?.(ph, [{ path, type: 3 }]);
    await closeInside(path);
    setStatus(result?.link ? `링크를 삭제했습니다(가리키던 곳은 그대로입니다): ${nameOf(path)}`
      : result?.trashed ? `휴지통으로 보냈습니다: ${nameOf(path)}` : `영구적으로 삭제했습니다: ${nameOf(path)}`);
    selected = '';
    await relist(true);
    notifySoon(true);
  }

  /** 지운 파일·폴더 안의 탭을 (묻지 않고) 닫고 펼친 표시를 지운다. */
  async function closeInside(path) {
    for (const tab of tabs.filter((each) => within(path, each.path))) await closeTab(tab, { discard: true });
    for (const key of [...expanded]) if (within(path, key)) expanded.delete(key);
  }

  // ───────── 탭 ─────────

  function makeTab(path, extra = {}) {
    const plain = norm(path);
    // 라이브러리 문서(Java의 jdt:)는 서버의 URI를 그대로 쓴다(디스크의 파일이 아니다: 읽기 전용, 디스크를 보지 않는다).
    const virtual = virtualUri(plain);
    return {
      path: plain, key: lower(plain), uri: virtual || pathToUri(plain), virtual: !!virtual, decompiled: false,
      view: null, box: null, loading: null, loaded: false, error: '',
      encoding: 'UTF-8', eol: 'CRLF', stamp: null, savedDoc: null, dirty: false,
      readonly: false, lossy: false, large: false, deleted: false,
      conflict: null,          // 디스크가 바뀌었는데 이 탭을 고치고 있어 덮지 않았다: 그때 본 디스크의 표
      pendingReload: false, diagPending: false, saving: null, reloading: false, saveTimer: 0,
      sel: Number.isFinite(extra.sel) ? extra.sel : null, top: Number.isFinite(extra.top) ? extra.top : null,
      draft: extra.draft || null, place: Number.isFinite(extra.sel) || Number.isFinite(extra.top),
      draftCache: null,
      preview: extra.preview === true, // 미리 보기 탭(라이브러리 소스): 다른 라이브러리 파일을 열면 이 탭을 돌려쓴다
    };
  }

  /** 파일을 탭으로 연다(이미 열려 있으면 그 탭). at: LSP 범위({ start, end })를 주면 그 자리를 고른다. */
  async function openFile(path, { focus = false, at = null } = {}) {
    if (!root) return null;
    const key = lower(path);
    let tab = tabs.find((each) => each.key === key);
    if (!tab) {
      // 프로젝트 밖(라이브러리 소스)은 미리 보기 탭 하나를 돌려쓴다: 정의를 따라가며 연 파일이 탭으로 쌓이지 않게.
      // 그 탭을 두 번 누르거나 "계속 열어 두기"를 고르면 보통 탭이 되어 남는다. 뒤로·앞으로(Alt+←/→)는 경로로 다시 연다.
      const preview = !within(root, path);
      tab = makeTab(path, { preview });
      const old = preview ? tabs.find((each) => each.preview && !(each.view && each.dirty)) : null;
      if (old) {
        tabs[tabs.indexOf(old)] = tab;
        if (current === old) current = null;
        dropTab(old);
      } else {
        tabs.splice(current ? tabs.indexOf(current) + 1 : tabs.length, 0, tab);
      }
      notifySoon(true);
    }
    await activate(tab, { focus });
    if (at && tab.view && current === tab) {
      const doc = tab.view.state.doc;
      const from = toOffset(doc, at.start || at), to = at.end ? toOffset(doc, at.end) : from;
      tab.view.dispatch({ selection: { anchor: from, head: Math.max(from, to) }, effects: EditorView.scrollIntoView(from, { y: 'center' }) });
      tab.view.focus();
    }
    return tab;
  }

  const openAt = (path, range) => { nav.record(); return openFile(path, { focus: true, at: range || { line: 0, character: 0 } }); };

  async function activate(tab, { focus = false } = {}) {
    if (current && current !== tab) leaveTab(current);
    current = tab;
    // 열지 못했던 탭은 다시 읽어 본다(그사이 파일이 생겼거나 잠금이 풀렸을 수 있다).
    if (tab.error && !tab.view) Object.assign(tab, { error: '', loaded: false, loading: null });
    renderTabs();
    renderTree();
    if (!tab.loaded) {
      showEditor(null, '읽는 중…');
      await load(tab);
    }
    if (current !== tab || disposed) return;
    showEditor(tab);
    if (focus) tab.view?.focus();
    hints.wake(tab);
    notifySoon(true);
  }

  /** 다른 탭으로 갈 때: 보던 자리를 적고, 자동 저장한다. */
  function leaveTab(tab) {
    rememberPlace(tab);
    autosaveTab(tab);
  }

  /** 새 파일의 줄 끝: 이 프로젝트의 열린 파일을 따르고, 없으면 LF. 읽기 전용(라이브러리 소스)은 이 프로젝트의 것이 아니라 뺀다. */
  const newEol = () => tabs.find((tab) => tab.view && !tab.readonly)?.eol || 'LF';

  function load(tab) {
    tab.loading ??= (async () => {
      let file, missing = false;
      try {
        if (tab.virtual) {
          const { text } = await readText(tab.path);
          file = { text, encoding: 'UTF-8', eol: 'LF', stamp: null, lossy: false, readonly: true };
          tab.decompiled = !!P.lsp.decompiled?.(text);
        } else {
          file = await invoke('rust_file_read', { root, path: tab.path });
        }
      } catch (err) {
        if (tab.virtual) { tab.error = String(err?.message || err); tab.loaded = true; return; }
        // 초안(저장하지 않은 글)이 있는데 파일이 없어졌으면(밖에서 지움·옮김) 초안을 버리지 않는다: 초안으로 편집기를 만들고
        // '지워짐'으로 보인다([저장해서 다시 만들기]·[탭 닫기]). 파일은 있는데 읽지 못한 것이면 초안을 그대로 쥔 채 까닭만 보인다.
        const [stamp] = typeof tab.draft?.text === 'string' ? await invoke('rust_stamps', { root, paths: [tab.path] }).catch(() => [undefined]) : [undefined];
        if (stamp !== null) {
          tab.error = String(err);
          tab.loaded = true;
          return;
        }
        missing = true;
        file = { text: '', encoding: 'UTF-8', eol: newEol(), stamp: null, lossy: false, readonly: false };
      }
      if (disposed || !tabs.includes(tab)) return;
      const draft = tab.draft;
      tab.draft = null;
      const text = typeof draft?.text === 'string' ? draft.text : file.text;
      tab.encoding = P.encodingOf?.(ph, tab.path, file) || file.encoding;
      // 빈 파일(방금 만든 파일)은 줄 끝을 알 수 없다: 이 프로젝트의 다른 파일을 따르고, 없으면 LF(cargo new가 쓰는 것).
      tab.eol = file.text ? file.eol : newEol();
      tab.stamp = file.stamp;
      tab.lossy = file.lossy;
      tab.readonly = file.readonly || file.lossy;
      tab.large = isLarge(text);
      tab.savedDoc = Text.of(file.text.split('\n'));
      tab.box = make('div', 'rust-editor');
      tab.box.hidden = true;
      editors.append(tab.box);
      const stateOf = () => createState({
        text, path: tab.path, readOnly: tab.readonly, large: tab.large,
        keys: [{ key: 'Mod-s', run: () => { save(tab, { explicit: true }); return true; }, preventDefault: true }, ...(tab.large ? [] : edit.keys)],
        onUpdate: (update) => updated(tab, update),
        // 분석 기능(완성·호버·정의로 가기·힌트 …). 너무 큰 파일은 분석하지 않으므로 붙이지 않는다.
        extra: tab.large ? [] : [...features.flatMap((feature) => feature.extensions?.(tab) || []), editorMenu(tab)],
      });
      let state;
      try {
        state = stateOf();
      } catch (err) {
        // 문법을 읽다가 예외가 나도 파일은 연다(강조·분석 없이).
        console.error(err);
        tab.large = true;
        state = stateOf();
      }
      tab.view = new EditorView({ state, parent: tab.box });
      tab.dirty = !!draft && !tab.view.state.doc.eq(tab.savedDoc);
      if (missing) { tab.deleted = true; tab.dirty = true; }
      // 초안을 적어 둔 뒤에 디스크의 파일이 바뀌었으면 덮지 않고 알린다.
      else if (draft && tab.dirty && draft.stamp != null && draft.stamp !== file.stamp) tab.conflict = file.stamp;
      wireEditor(tab);
      tab.loaded = true;
      syncOpen(tab);
      applyDiagnostics(tab);
      renderTabs();
    })();
    return tab.loading;
  }

  function wireEditor(tab) {
    const dom = tab.view.dom;
    // 편집기가 초점을 잃으면 자동 저장(편집기 안의 찾기 창으로 가는 것은 빼고).
    dom.addEventListener('focusout', (ev) => {
      if (ev.relatedTarget && dom.contains(ev.relatedTarget)) return;
      if (autosave && tab.dirty) saveSoon(tab);
    });
    // 조합이 끝나면 미뤄 둔 일(디스크에서 다시 읽기, 진단 그리기)을 한다.
    dom.addEventListener('compositionend', () => setTimeout(() => afterComposition(tab), 0));
  }

  function afterComposition(tab) {
    if (!tab.view || tab.view.composing) return;
    if (tab.pendingReload) { tab.pendingReload = false; reloadFromDisk(tab); }
    if (tab.diagPending) applyDiagnostics(tab);
  }

  function updated(tab, update) {
    if (update.docChanged) {
      if (lsp?.isOpen(tab.uri)) lsp.didChange(tab.uri, toContentChanges(update.startState.doc, update.changes));
      // 위치를 옮겨 줄 것들(완성 뒤에 넣을 자동 import 등)
      if (tab.trackers?.size) for (const tracker of tab.trackers) tracker.changes = tracker.changes ? tracker.changes.compose(update.changes) : update.changes;
      const dirty = !update.state.doc.eq(tab.savedDoc) || !!tab.reencoded;
      if (dirty !== tab.dirty) {
        tab.dirty = dirty;
        renderTabs();
        notifySoon();
      }
      if (dirty) draftSoon(update.state.doc);
    }
    if (tab === current && (update.docChanged || update.selectionSet)) statusSoon();
    // 되돌리기·다시 하기는 여러 줄을 한꺼번에 바꿔 그 자리의 진단 표시가 지워진다. 서버가 같은 진단을 다시 보내지 않으면
    // [문제]에만 남으므로, 쥐고 있는 진단을 다시 그린다(새 결과가 오면 그것으로 바뀐다). 갱신 중에는 편집기를 바꿀 수 없어 한 박자 뒤에.
    if (update.docChanged && update.transactions.some((tr) => tr.isUserEvent('undo') || tr.isUserEvent('redo'))) tab.diagPending = true;
    if ((tab.diagPending || tab.pendingReload) && !update.view.composing) setTimeout(() => afterComposition(tab), 0);
  }

  /**
   * 분석 서버에 이 탭을 연다(서버의 언어 파일(Rust: .rs, Java: .java)이고, 너무 크지 않고, 프로젝트 안이거나 라이브러리 소스일 때).
   * 라이브러리 소스(읽기 전용 탭)도 열어야 그 안에서 호버·정의로 가기가 된다. 서버가 준비되기 전에는 열지 않는다(준비되면 모두 연다).
   */
  function syncOpen(tab) {
    const language = P.lspLanguage(tab.path, langOf);
    if (!lsp || lsp.state !== 'ready' || server !== 'ready' || !tab.view || tab.large || !language) return;
    if (!within(root, tab.path) && !tab.readonly) return;
    lsp.didOpen(tab.uri, language, tab.view.state.doc.toString());
  }

  /** 탭을 보인다(없으면 안내 글). 다른 탭의 편집기는 숨긴다(지우지 않으므로 되돌리기 기록과 조합 중인 글이 남는다). */
  function showEditor(tab, note = '') {
    for (const each of tabs) if (each.box) each.box.hidden = each !== tab;
    if (tab && !tab.view) {
      noneEl.hidden = false;
      noneEl.textContent = tab.error ? `열 수 없습니다: ${tab.error}` : '읽는 중…';
    } else {
      noneEl.hidden = !!tab;
      noneEl.textContent = note || (root ? '왼쪽 트리에서 파일을 선택하세요.' : '');
    }
    if (tab?.view && tab.place) {
      tab.place = false;
      const doc = tab.view.state.doc;
      const sel = Math.min(doc.length, Math.max(0, tab.sel ?? 0));
      const top = tab.top != null ? Math.min(doc.length, Math.max(0, tab.top)) : sel;
      tab.view.dispatch({ selection: { anchor: sel }, effects: EditorView.scrollIntoView(top, { y: tab.top != null ? 'start' : 'center' }) });
    }
    paintBanner();
    paintStatus();
  }

  /** 보던 자리(커서, 맨 위 줄)를 적어 둔다. 보이는 편집기에서만 잴 수 있다. */
  function rememberPlace(tab) {
    if (!tab.view) return;
    tab.sel = tab.view.state.selection.main.head;
    if (!tab.box.hidden && shown && tab.view.scrollDOM.clientHeight > 0) {
      tab.top = tab.view.lineBlockAtHeight(tab.view.scrollDOM.scrollTop).from;
    }
  }

  function renderTabs() {
    const names = tabNames(tabs.map((tab) => tab.path));
    tabsEl.replaceChildren(...tabs.map((tab, at) => {
      const el = make('div', `code-tab rust-tab${tab === current ? ' on' : ''}${tab.dirty ? ' dirty' : ''}${tab.deleted ? ' gone' : ''}${tab.readonly ? ' readonly' : ''}${tab.preview ? ' preview' : ''}`);
      el.append(fileIcon(tab.path), make('span', '', `${names[at]}${tab.decompiled ? ' (디컴파일)' : ''}`));
      const close = make('span', 'close', tab.dirty ? '●' : '×');
      close.title = tab.dirty ? '저장하지 않은 변경 · 닫기' : '닫기';
      close.onclick = (ev) => { ev.stopPropagation(); closeTab(tab); };
      el.append(close);
      el.title = `${tab.path}${tab.dirty ? '\n저장하지 않은 변경이 있습니다' : ''}${tab.deleted ? '\n디스크에서 삭제되었습니다' : ''}${tab.readonly ? '\n읽기 전용' : ''}${tab.preview ? '\n미리보기: 다른 라이브러리 파일을 열면 바뀝니다(더블클릭하면 계속 열어 둡니다)' : ''}`;
      el.onclick = () => activate(tab, { focus: true });
      el.ondblclick = () => pinTab(tab);
      el.onmousedown = (ev) => { if (ev.button === 1) ev.preventDefault(); };
      el.onauxclick = (ev) => { if (ev.button === 1) { ev.preventDefault(); closeTab(tab); } };
      el.oncontextmenu = (ev) => {
        ev.preventDefault();
        api.showMenu(ev, [
          ...(tab.preview ? [{ label: '계속 열어 두기', action: () => pinTab(tab) }] : []),
          { label: '닫기', action: () => closeTab(tab) },
          { label: '다른 탭 모두 닫기', action: () => closeTabs(tabs.filter((other) => other !== tab)) },
          { label: '모두 닫기', action: () => closeTabs([...tabs]) },
          ...(tab.virtual ? [] : [{ label: '탐색기에서 보기', action: () => reveal(tab.path) }]),
        ]);
      };
      return el;
    }));
    showTab();
  }

  /** 지금 탭이 탭 줄에 보이게 스크롤한다. 가려진 동안에는 듣지 않으므로 다시 보일 때도 부른다(onShown). */
  const showTab = () => tabsEl.querySelector('.on')?.scrollIntoView({ block: 'nearest', inline: 'nearest' });

  /** 탭의 편집기와 분석 서버의 열림을 치운다(목록에서 빼는 것과 다음 탭 보이기는 부르는 쪽이 한다). */
  function dropTab(tab) {
    clearTimeout(tab.saveTimer);
    complete.forget(tab);
    if (lsp?.isOpen(tab.uri)) lsp.didClose(tab.uri);
    tab.view?.destroy();
    tab.box?.remove();
    tab.view = null;
  }

  /** 미리 보기 탭을 보통 탭으로(다른 라이브러리 파일을 열어도 남는다). */
  function pinTab(tab) {
    if (!tab.preview) return;
    tab.preview = false;
    renderTabs();
    notifySoon(true);
  }

  async function closeTabs(list) {
    for (const tab of list) if (!(await closeTab(tab))) return;
  }

  /** 탭을 닫는다. 저장하지 않은 것이 있으면 자동 저장(켜져 있으면)하거나 묻는다. discard면 묻지 않고 버린다. */
  async function closeTab(tab, { discard = false } = {}) {
    if (!discard && tab.view && tab.dirty && !tab.readonly) {
      const name = nameOf(tab.path);
      if (autosave && !tab.deleted && tab.conflict == null) {
        if (!(await save(tab)) && !confirm(`"${name}"을(를) 저장하지 못했습니다. 그래도 닫을까요? 수정한 내용은 사라집니다.`)) return false;
      } else if (confirm(`"${name}"에 저장하지 않은 변경이 있습니다. 저장하고 닫을까요?${tab.conflict != null ? '\n(디스크의 바뀐 내용을 덮어씁니다)' : tab.deleted ? '\n(삭제된 파일을 다시 만듭니다)' : ''}`)) {
        if (!(await save(tab, { force: true }))) return false;
      } else if (!confirm(`"${name}"을(를) 저장하지 않고 닫을까요? 수정한 내용은 사라집니다.`)) {
        return false;
      }
    }
    const index = tabs.indexOf(tab);
    if (index < 0) return true;
    tabs.splice(index, 1);
    dropTab(tab);
    if (current === tab) {
      current = null;
      const next = tabs[Math.min(index, tabs.length - 1)];
      if (next) await activate(next);
      else showEditor(null);
    }
    renderTabs();
    renderTree();
    notifySoon(true);
    return true;
  }

  // ───────── 저장 ─────────

  /**
   * 탭을 저장한다. 디스크가 그사이 바뀌었으면(밖에서 고침) 덮지 않고 띠로 알린다. explicit(Ctrl+S)이면 덮어쓸지 묻는다.
   * force면 묻지 않고 덮어쓴다. 저장했으면(또는 저장할 것이 없으면) 참.
   */
  async function save(tab, { explicit = false, force = false } = {}) {
    if (!tab.view || tab.readonly) return !tab.dirty;
    // 앞선 저장이 끝나기를 기다린다. 기다리는 사이 또 다른 저장이 시작됐을 수 있어 되풀이해 본다(둘이 같이 쓰면 가짜 충돌이 난다).
    while (tab.saving) await tab.saving;
    if (!tab.view) return false;
    if (!tab.dirty && !(explicit && tab.deleted)) return true;
    if (tab.conflict != null && !force) {
      if (!explicit || !confirm(`"${nameOf(tab.path)}"이(가) 디스크에서 바뀌었습니다(다른 곳에서 수정함).\n내 변경 내용으로 덮어쓸까요?`)) { paintBanner(); return false; }
      force = true;
    }
    // 지워진 파일: 사용자가 직접 저장(Ctrl+S, [저장해서 다시 만들기])할 때만 다시 만든다. 자동 저장은 지워진 탭을 건너뛴다.
    if (tab.deleted && explicit) force = true;
    tab.saveSeq = (tab.saveSeq || 0) + 1;
    tab.saving = (async () => {
      try {
        // 저장할 때 포맷(선택 사항, 기본 끔). 조합 중이면 하지 않는다. 포맷하지 못해도 저장은 한다.
        // 포맷도 저장 중(tab.saving) 안에서 해서, 그사이 다른 저장이 끼어들지 않게 한다.
        if (options.formatOnSave) {
          await edit.beforeSave(tab);
          if (!tab.view) return false;
        }
        const doc = tab.view.state.doc;
        const stamp = await invoke('rust_file_write', {
          root, path: tab.path, text: doc.toString(), encoding: tab.encoding, eol: tab.eol, expected: force ? null : tab.stamp,
        });
        tab.stamp = stamp;
        tab.savedDoc = doc;
        tab.conflict = null;
        tab.unreadable = null;
        // 지워진 파일을 다시 만들었으면 "지워져 저장하지 않았습니다" 상태 글이 남지 않게 알린다.
        if (tab.deleted) setStatus(`"${nameOf(tab.path)}"을(를) 다시 만들었습니다.`);
        tab.deleted = false;
        tab.reencoded = false;
        if (tab.view) tab.dirty = !tab.view.state.doc.eq(doc);
        lsp?.didSave(tab.uri);
        hints.saved(tab);
        return true;
      } catch (err) {
        const text = String(err);
        if (text.startsWith('changed-on-disk')) {
          const [now] = await invoke('rust_stamps', { root, paths: [tab.path] }).catch(() => [null]);
          tab.conflict = now ?? 0;
          setStatus(`"${nameOf(tab.path)}"이(가) 디스크에서 바뀌어 저장하지 않았습니다. 편집기 위의 알림에서 선택하세요.`);
        } else if (text.startsWith('deleted-on-disk')) {
          // 밖에서 지운 파일을 자동 저장이 말없이 되살리지 않는다: '지워짐' 띠로 알린다.
          tab.deleted = true;
          setStatus(`"${nameOf(tab.path)}"이(가) 디스크에서 삭제되어 저장하지 않았습니다. 다시 만들려면 편집기 위의 [저장해서 다시 만들기]를 누르세요.`);
        } else {
          setStatus(`"${nameOf(tab.path)}"을(를) 저장하지 못했습니다: ${text}`);
        }
        return false;
      } finally {
        tab.saving = null;
        tab.saveSeq += 1;
        if (!disposed) {
          renderTabs();
          renderTree();
          paintBanner();
          notifySoon();
        }
      }
    })();
    return tab.saving;
  }

  /** 자동 저장 한 번(켜져 있고, 고친 것이 있고, 디스크와 엇갈리지 않았고, 지워진 파일이 아닐 때). */
  function autosaveTab(tab) {
    if (!autosave || !tab.view || !tab.dirty || tab.readonly || tab.deleted || tab.conflict != null) return Promise.resolve(true);
    if (tab.view.composing) { saveSoon(tab); return Promise.resolve(false); }
    return save(tab);
  }

  /** 잠시 뒤 자동 저장(조합 중이면 조합이 끝날 때까지 미룬다). */
  function saveSoon(tab) {
    clearTimeout(tab.saveTimer);
    tab.saveTimer = setTimeout(() => {
      if (!tab.view || disposed) return;
      if (tab.view.composing) saveSoon(tab); else autosaveTab(tab);
    }, 300);
  }

  async function saveAll({ auto = false } = {}) {
    const list = tabs.filter((tab) => tab.view && tab.dirty && !tab.readonly);
    const results = await Promise.all(list.map((tab) => (auto ? autosaveTab(tab) : save(tab))));
    return results.every(Boolean);
  }

  // ───────── 밖에서 바뀐 파일 ─────────

  /** 연 파일들의 디스크 표를 보고, 바뀐 것은 다시 읽거나(고치지 않은 탭) 띠로 알린다(고친 탭). only: 그 파일만. */
  async function checkDisk(only = '') {
    const list = tabs.filter((tab) => tab.view && !tab.virtual && (!only || tab.key === lower(only)));
    if (!root || !list.length) return;
    // 표를 묻는 사이 저장이 시작되거나 끝난 탭은 그 답을 버린다(저장 전의 낡은 표로 가짜 충돌을 내지 않게).
    const seqs = list.map((tab) => tab.saveSeq || 0);
    let stamps;
    try { stamps = await invoke('rust_stamps', { root, paths: list.map((tab) => tab.path) }); } catch { return; }
    list.forEach((tab, index) => { if ((tab.saveSeq || 0) === seqs[index]) diskSeen(tab, stamps[index] ?? null); });
  }

  function diskSeen(tab, stamp) {
    if (!tab.view || tab.saving || disposed) return;
    if (stamp == null) {
      if (!tab.deleted) { tab.deleted = true; renderTabs(); paintBanner(); }
      return;
    }
    const revived = tab.deleted;
    tab.deleted = false;
    if (stamp === tab.stamp || stamp === tab.conflict) {
      if (revived || tab.unreadable) { tab.unreadable = null; renderTabs(); paintBanner(); }
      return;
    }
    if (!tab.dirty) {
      // 읽을 수 없던 그대로면(너무 큼, 이진 파일) 다시 읽지 않는다. 파일이 또 바뀌면(표가 다름) 읽어 본다.
      if (stamp !== tab.unreadable?.stamp) reloadFromDisk(tab, { stamp });
      else if (revived) { renderTabs(); paintBanner(); }
    } else {
      tab.conflict = stamp;
      renderTabs();
      paintBanner();
    }
  }

  /** 디스크의 내용을 다시 읽어 편집기에 넣는다(바뀐 부분만 바꿔 커서·스크롤이 흔들리지 않게). discard: 고친 것을 버리고 읽는다. stamp: 읽기로 한 디스크의 표. */
  async function reloadFromDisk(tab, { discard = false, stamp = null } = {}) {
    if (!tab.view || tab.reloading) return;
    if (tab.view.composing) { tab.pendingReload = true; return; }
    tab.reloading = true;
    try {
      const file = await invoke('rust_file_read', { root, path: tab.path });
      if (!tab.view || disposed) return;
      tab.unreadable = null;
      if (tab.view.composing) { tab.pendingReload = true; return; }
      // 읽는 사이에 사용자가 고치기 시작했으면 덮지 않고 알린다.
      if (tab.dirty && !discard) { tab.conflict = file.stamp; return; }
      tab.savedDoc = Text.of(file.text.split('\n'));
      tab.encoding = P.encodingOf?.(ph, tab.path, file) || file.encoding;
      tab.reencoded = false;
      tab.eol = file.eol;
      tab.stamp = file.stamp;
      tab.conflict = null;
      tab.deleted = false;
      // 다시 읽은 파일의 성질을 다시 정한다: 읽지 못한 글자가 생기면 읽기 전용으로(저장하면 깨진다), 아주 커졌으면
      // 문법 강조와 분석 서버 동기화를 끈다(넣기 전에 닫아 큰 글을 서버로 보내지 않는다). 작아진 큰 파일은 탭을 다시 열어야 분석한다.
      tab.lossy = file.lossy;
      tab.readonly = file.readonly || file.lossy;
      setReadOnly(tab.view, tab.readonly);
      if (!tab.large && isLarge(file.text)) {
        tab.large = true;
        if (lsp?.isOpen(tab.uri)) lsp.didClose(tab.uri);
        setLanguage(tab.view, tab.path, true);
      }
      replaceText(tab.view, file.text, { history: discard });
      tab.dirty = !tab.view.state.doc.eq(tab.savedDoc);
      // 바뀐 자리에 걸쳐 있던 진단 표시는 편집기가 지운다. 서버는 검사(cargo check) 결과를 다시 보내지 않을 수 있으므로
      // 쥐고 있는 진단을 다시 그린다([문제]에는 있는데 편집기에는 밑줄이 없는 일이 없게. 새 결과가 오면 그것으로 바뀐다).
      applyDiagnostics(tab);
      // 편집기의 글이 디스크와 같아졌다: 저장한 것과 같으므로 서버에 알려 검사(cargo check)를 다시 돌게 한다
      // (밖에서 고친 파일은 서버가 스스로 읽지만, 검사는 저장 알림이 있어야 돈다. 그대로 두면 낡은 오류가 남는다).
      if (!tab.dirty) lsp?.didSave(tab.uri);
    } catch (err) {
      // 계속 커지는 로그처럼 바뀔 때마다 실패하는 파일은 처음 한 번만 알린다(그 뒤로는 띠에 보인다).
      const told = tab.unreadable && !discard;
      if (stamp != null && UNREADABLE.test(String(err))) tab.unreadable = { stamp, why: String(err) };
      if (!told) setStatus(`"${nameOf(tab.path)}"을(를) 다시 읽지 못했습니다: ${err}`);
    } finally {
      tab.reloading = false;
      if (!disposed) {
        renderTabs();
        paintBanner();
        paintStatus();
      }
    }
  }

  /** 편집기 위의 띠: 지금 탭의 알릴 것(디스크와 엇갈림, 지워짐, 읽기 전용, 큰 파일). */
  function paintBanner() {
    const tab = current;
    const parts = [];
    let tone = '';
    if (tab?.view) {
      if (tab.conflict != null) {
        tone = 'warn';
        // 띠의 버튼을 누르면 띠가 다시 그려지며 초점이 BODY로 간다: 누른 뒤 편집기로 초점을 돌려준다(refocus).
        parts.push(make('span', '', '디스크의 파일이 바뀌었습니다(다른 곳에서 수정함). 이 탭에는 저장하지 않은 변경이 있습니다.'),
          button('디스크 내용 불러오기', '수정한 내용을 버리고 디스크의 내용을 불러옵니다(Ctrl+Z로 되돌릴 수 있습니다)', () => { reloadFromDisk(tab, { discard: true }).finally(refocus); }),
          button('내 변경 유지', '디스크의 내용을 무시하고, 다음에 저장할 때 내 변경 내용으로 덮어씁니다', () => {
            tab.stamp = tab.conflict;
            tab.conflict = null;
            paintBanner();
            autosaveTab(tab);
            refocus();
          }));
      } else if (tab.deleted) {
        tone = 'warn';
        parts.push(make('span', '', '디스크에서 삭제된 파일입니다.'),
          button('저장해서 다시 만들기', '', () => { save(tab, { explicit: true }).finally(refocus); }),
          button('탭 닫기', '', () => { closeTab(tab, { discard: true }).finally(refocus); }));
      } else if (tab.unreadable) {
        tone = 'warn';
        parts.push(make('span', '', `디스크의 파일이 바뀌었지만 읽을 수 없어 이전 내용을 표시합니다. ${tab.unreadable.why}`));
      } else if (tab.lossy) {
        parts.push(make('span', '', '읽지 못한 글자가 있어 읽기 전용으로 열었습니다.'));
      } else if (tab.readonly) {
        parts.push(make('span', '', P.texts.libraryBanner(tab)));
      } else if (tab.large) {
        parts.push(make('span', '', '큰 파일이라 구문 강조와 분석 없이 열었습니다.'));
      }
    }
    banner.hidden = !parts.length;
    banner.className = `rust-banner${tone ? ` ${tone}` : ''}`;
    banner.replaceChildren(...parts);
  }

  // ───────── 상태 줄 ─────────

  let statusFrame = 0;
  const statusSoon = () => { if (!statusFrame) statusFrame = requestAnimationFrame(() => { statusFrame = 0; paintStatus(); }); };
  function paintStatus() {
    const tab = current;
    if (!tab?.view) { statusEl.textContent = ''; return; }
    const { state } = tab.view;
    const range = state.selection.main;
    const line = state.doc.lineAt(range.head);
    const head = [`줄 ${line.number}, 열 ${range.head - line.from + 1}`];
    if (!range.empty) head.push(`${Math.abs(range.to - range.from)}자 선택`);
    const tail = [tab.eol, tab.large ? '텍스트' : LANG_NAME[langOf(tab.path)] || '텍스트'];
    if (tab.readonly) tail.push('읽기 전용');
    // 인코딩은 누를 수 있다: UTF-8이 아니면 [UTF-8로 바꾸기](CP949로 쓸 수 없는 글자가 있을 때 저장 실패 안내가 이것을 가리킨다).
    const encoding = make('span', 'rust-status-enc', tab.encoding);
    encoding.title = tab.encoding === 'UTF-8' ? '인코딩' : '인코딩 (눌러서 UTF-8로 바꾸기)';
    encoding.onclick = (ev) => encodingMenu(ev, tab);
    const rel = within(root, tab.path) ? tab.path.slice(norm(root).length + 1) : tab.path;
    const info = make('span');
    info.append(`${head.join(' · ')} · `, encoding, ` · ${tail.join(' · ')}`);
    statusEl.replaceChildren(make('span', 'rust-status-path', rel), make('span', 'rust-flex'), info);
  }

  /** 상태 줄의 인코딩을 눌렀을 때: UTF-8로 바꾸기(탭의 인코딩을 UTF-8로 하고 고친 상태로 둔다. 저장하면 UTF-8로 쓴다). */
  function encodingMenu(ev, tab) {
    const can = tab.view && !tab.readonly && tab.encoding !== 'UTF-8';
    const rect = ev.currentTarget.getBoundingClientRect();
    api.showMenu({ clientX: rect.left, clientY: rect.top - 4 }, [
      { caption: `지금 인코딩: ${tab.encoding}` },
      {
        label: 'UTF-8로 바꾸기',
        disabled: !can,
        action: () => {
          if (!tab.view || tab.readonly) return;
          tab.encoding = 'UTF-8';
          // 글은 그대로이고 저장할 때 쓰는 형식만 바뀐다: 저장할 때까지 고친 상태로 두어 자동 저장·Ctrl+S가 UTF-8로 쓰게 한다.
          tab.reencoded = true;
          tab.dirty = true;
          renderTabs();
          renderTree();
          paintStatus();
          notifySoon();
          setStatus(`"${nameOf(tab.path)}"을(를) 저장하면 UTF-8로 씁니다.`);
          if (autosave) saveSoon(tab);
          refocus();
        },
      },
    ]);
  }

  // ───────── 도구 줄 메뉴 ─────────

  function barMenu(ev) {
    const rect = ev.currentTarget.getBoundingClientRect();
    api.showMenu({ clientX: rect.left, clientY: rect.bottom + 2 }, [
      { label: '프로젝트 폴더를 탐색기에서 열기', action: () => invoke('link_open', { target: root, cwd: root, openFile: false, line: null, col: null }).catch(() => {}) },
      ...(editOnly ? [] : [
        analysis === 'on'
          ? { label: '분석 끄기', action: () => turnOff() }
          : { label: '분석 켜기', action: () => turnOn() },
        { label: '분석 서버 다시 시작', action: () => restartServer(), disabled: analysis !== 'on' || !isTrusted(root) },
      ]),
      { label: '모두 저장', action: () => saveAll() },
      { caption: '분석' },
      { label: `${options.inlayHints ? '✓ ' : ''}인레이 힌트 보기`, action: () => { options.inlayHints = !options.inlayHints; hints.hintsToggled(); notifySoon(true); } },
      { label: `${options.formatOnSave ? '✓ ' : ''}저장할 때 서식 지정`, action: () => { options.formatOnSave = !options.formatOnSave; notifySoon(true); } },
      { label: '파일 찾기…  (Ctrl+P)', action: () => nav.files() },
      { label: '심벌 찾기…  (Ctrl+T)', action: () => nav.symbols(current?.view || null), disabled: !ide.lsp() },
    ]);
  }

  // ───────── 크기 조절 ─────────

  function dragSize(grip, start, apply, done) {
    grip.addEventListener('mousedown', (ev) => {
      if (ev.button !== 0) return;
      ev.preventDefault();
      const base = start();
      const from = { x: ev.clientX, y: ev.clientY };
      const move = (e) => apply(base, e.clientX - from.x, e.clientY - from.y);
      const up = () => {
        window.removeEventListener('mousemove', move);
        window.removeEventListener('mouseup', up);
        done();
      };
      window.addEventListener('mousemove', move);
      window.addEventListener('mouseup', up);
    });
  }
  dragSize(sideGrip, () => sideWidth, (base, dx) => { sideWidth = clamp(base + dx, 140, 640, 230); side.style.width = `${sideWidth}px`; }, () => notifySoon(true));
  dragSize(panelGrip, () => panelHeight, (base, _dx, dy) => { panelHeight = clamp(base - dy, 70, Math.max(120, main.clientHeight - 80), 170); panel.style.height = `${panelHeight}px`; }, () => notifySoon(true));

  // Ctrl+S: 편집기 밖(나무, 아래 창)에서 눌러도 지금 파일을 저장한다. 조합 중의 글쇠(229)는 세지 않는다.
  // 파일 찾기(Ctrl+P)·심벌 찾기(Ctrl+T)·뒤로·앞으로(Alt+←/→)·구조(Ctrl+F12)도 편집기 밖에서 된다.
  rootEl.addEventListener('keydown', (ev) => {
    if (ev.defaultPrevented || ev.keyCode === 229 || ev.isComposing || !root) return;
    if (ev.ctrlKey && !ev.shiftKey && !ev.altKey && ev.key.toLowerCase() === 's') {
      ev.preventDefault();
      if (current) save(current, { explicit: true });
      return;
    }
    if (ev.target?.tagName === 'INPUT' || ev.target?.tagName === 'TEXTAREA') return;
    if (nav.keydown(ev)) { ev.preventDefault(); ev.stopPropagation(); }
  });
  // 마우스의 뒤로·앞으로 버튼: 건너오기 전의 자리로(Alt+←/→와 같다).
  rootEl.addEventListener('mouseup', (ev) => {
    if ((ev.button !== 3 && ev.button !== 4) || !root) return;
    ev.preventDefault();
    ev.stopPropagation();
    nav.travel(ev.button === 3 ? -1 : 1);
  });

  // ───────── 보임·가림, 주기 일 ─────────

  function startTick() { if (!tickTimer) tickTimer = setInterval(onTick, TICK_MS); }
  function stopTick() { clearInterval(tickTimer); tickTimer = 0; }
  async function onTick() {
    if (!root || document.hidden || ticking || disposed) return;
    ticking = true;
    try {
      await checkDisk();
      ticks += 1;
      if (ticks % 3 === 0) await relist();
    } finally {
      ticking = false;
    }
  }

  function onShown() {
    clearTimeout(restTimer);
    startTick();
    if (!root) return;
    checkDisk();
    relist();
    showTab();
    if (server === 'resting') server = 'idle';
    maybeStart();
    paintChip();
    // 가려져 있는 동안 묻지 않았던 것(인레이 힌트·▶)을 지금 탭에 대해 묻는다.
    if (current) hints.wake(current);
  }

  /** 오래 가려져 있었다: 분석 서버를 내린다(다시 보이면 onShown이 띄운다). 하던 cargo 실행은 건드리지 않는다. */
  function rest() {
    if (!shown && lsp) stopServer('resting').then(() => notifySoon());
  }

  function onHidden() {
    stopTick();
    if (current) rememberPlace(current);
    if (root) saveAll({ auto: true });
    clearTimeout(restTimer);
    restTimer = setTimeout(rest, REST_MS);
  }

  const observer = new ResizeObserver(() => {
    const now = rootEl.clientHeight > 0 && rootEl.clientWidth > 0;
    if (now === shown) return;
    shown = now;
    if (shown) onShown(); else onHidden();
  });
  observer.observe(rootEl);
  // 창이 최소화에서 돌아왔다: 그동안 묻지 않았던 것(인레이 힌트·▶)을 지금 탭에 대해 묻는다.
  const onVisibility = () => { if (!document.hidden && shown && current) hints.wake(current); };
  document.addEventListener('visibilitychange', onVisibility);

  let fileTimer = 0;
  const changedDirs = new Set();
  /** 밖에서 바뀐 파일 가운데 연 탭이 아닌 것(1초 모아 서버에 알린다). */
  const changedFiles = new Set();

  // ───────── 상태 저장 ─────────

  function draftsOf() {
    const out = [];
    let budget = DRAFT_BUDGET;
    for (const tab of tabs) {
      if (!tab.view || !tab.dirty || tab.readonly) continue;
      const doc = tab.view.state.doc;
      if (doc.length > budget) continue;
      if (tab.draftCache?.doc !== doc) tab.draftCache = { doc, text: doc.toString() };
      budget -= doc.length;
      out.push({ path: tab.path, text: tab.draftCache.text, stamp: tab.stamp });
    }
    // 아직 읽지 않은 탭이 가진 초안(지난번에서 넘어온 것)도 그대로 넘긴다.
    for (const tab of tabs) if (!tab.view && tab.draft && tab.draft.text.length <= budget) { budget -= tab.draft.text.length; out.push({ path: tab.path, ...tab.draft }); }
    return out;
  }

  // ───────── 되살리기 ─────────

  /** 되살리는 중인 프로젝트 폴더(열기를 마치기 전에도 같은 프로젝트의 항목을 또 만들지 않게). */
  let restoringRoot = '';

  async function restore() {
    const path = typeof saved.root === 'string' ? saved.root : '';
    if (!path) { renderEmpty(); return; }
    // 초안: 견주는 열쇠(소문자) → { path(원래 대소문자), draft }
    const drafts = new Map((Array.isArray(saved.drafts) ? saved.drafts : [])
      .filter((draft) => draft && typeof draft.path === 'string' && typeof draft.text === 'string' && absolute(norm(draft.path)))
      .map((draft) => [lower(draft.path), { path: norm(draft.path), draft: { text: draft.text, stamp: Number.isFinite(draft.stamp) ? draft.stamp : null } }]));
    // 탭은 자리만 만들어 두고, 파일은 그 탭을 볼 때 읽는다(한꺼번에 읽지 않게). 초안이 있는 탭만 바로 읽는다(아래).
    for (const entry of Array.isArray(saved.tabs) ? saved.tabs : []) {
      if (!entry || typeof entry.path !== 'string' || !absolute(norm(entry.path))) continue;
      if (tabs.some((tab) => tab.key === lower(entry.path))) continue;
      tabs.push(makeTab(entry.path, { sel: entry.sel, top: entry.top, draft: drafts.get(lower(entry.path))?.draft, preview: entry.preview === true && !tabs.some((tab) => tab.preview) }));
    }
    for (const [key, { path: draftPath, draft }] of drafts) if (!tabs.some((tab) => tab.key === key)) tabs.push(makeTab(draftPath, { draft }));
    // fresh: 다른 항목(코드 보기의 [Rust 프로젝트로 열기])이 폴더를 정해 새로 만든 것 — 처음 여는 것처럼 연다(첫 파일 열기).
    restoringRoot = norm(path);
    const opened = await openProject(path, { restoring: saved.fresh !== true }).finally(() => { restoringRoot = ''; });
    if (!opened) { tabs.length = 0; return; }
    // 초안이 있는 탭은 바로 읽는다(초안은 다 합쳐 256KB 안): 저장 안 한 표시(●·"저장 안 함")가 보이고, 탭·항목을 닫을 때 묻는다.
    // 파일이 그사이 지워졌으면 초안으로 편집기를 만들어 '지워짐'으로 보인다(load).
    await Promise.all(tabs.filter((tab) => tab.draft).map((tab) => load(tab)));
    if (disposed) return;
    renderTabs();
    notifySoon();
    const active = typeof saved.active === 'string' ? tabs.find((tab) => tab.key === lower(saved.active)) : null;
    const first = active || tabs[0];
    if (first) await activate(first);
  }

  const view = {
    ready: null,
    focus() {
      if (!root) { emptyFocus(); return; }
      if (current?.view) current.view.focus(); else treeEl.focus();
    },
    title: () => project || '',
    sub() {
      if (!root) return lostRoot ? '프로젝트 폴더를 찾을 수 없음' : '';
      const parts = [];
      const running = runner.sub();
      if (running) parts.push(running);
      if (counts.error) parts.push(`오류 ${counts.error}`);
      if (counts.warning) parts.push(`경고 ${counts.warning}`);
      const unsaved = tabs.filter((tab) => tab.dirty).length;
      if (unsaved) parts.push(`저장 안 됨 ${unsaved}`);
      if (server === 'starting') parts.push('분석 서버 시작 중');
      else if (busy()) parts.push(P.lsp.busyText(ph, lsp));
      else if (!parts.length) {
        if (editOnly) parts.push('편집만');
        else if (analysis === 'off') parts.push('분석 꺼짐');
        else if (!isTrusted(root)) parts.push('신뢰 확인 필요');
        else if (server === 'failed' || server === 'error') parts.push('분석 서버 중지됨');
        else if (server === 'resting') parts.push('분석 일시 중지');
        else if (server === 'ready') parts.push('문제 없음');
      }
      return parts.join(' · ');
    },
    tone() {
      if (!root) return '';
      const run = runner.tone();
      if (run === 'busy' || busy()) return 'busy';
      if (run === 'fail' || counts.error || server === 'failed' || server === 'error') return 'fail';
      return run === 'ok' ? 'ok' : '';
    },
    /** 닫으면 중지되는 일(없으면 빈 글). 분석은 다시 열면 이어지므로 세지 않는다. */
    work: () => (runner.busy() ? runner.sub() : ''),
    state() {
      // 되살리려던 폴더가 없으면(옮긴 드라이브 등) 받은 상태를 그대로 넘긴다: 폴더가 돌아오면 탭과 초안이 그대로 살아난다.
      if (!root) return lostRoot ? { ...saved, root: lostRoot } : { analysis, autosave, options: { ...options } };
      if (current) rememberPlace(current);
      return {
        root,
        analysis, autosave,
        options: { ...options },
        side: sideWidth,
        panel: { open: panelOpen, height: panelHeight },
        expanded: [...expanded].slice(0, 300),
        // 라이브러리 문서(jdt:)의 탭은 남기지 않는다(서버가 다시 떠야 읽을 수 있다).
        tabs: tabs.filter((tab) => !tab.virtual).map((tab) => ({ path: tab.path, sel: tab.sel ?? undefined, top: tab.top ?? undefined, preview: tab.preview || undefined })),
        active: current && !current.virtual ? current.path : undefined,
        drafts: draftsOf(),
        pane: paneOn,
        // 무엇을 돌렸는지만 남긴다(다시 켠 뒤 스스로 실행하지 않는다).
        run: runner.state(),
      };
    },
    /** 프로젝트 폴더(같은 폴더를 연 항목을 찾을 때). */
    root: () => root,
    /** 이 항목이 맡은 폴더: 연 폴더, 되살리는 중인 폴더, 찾지 못한 폴더(같은 프로젝트의 항목을 또 만들지 않게 견준다). */
    target: () => root || restoringRoot || lostRoot,
    /** 창을 닫기 전에: 자동 저장이 켜져 있으면 저장하고, 남은 것이 있으면 묻는다. 거짓이면 닫지 않는다. */
    async close() {
      if (!tabs.some((tab) => tab.view && tab.dirty && !tab.readonly)) return true;
      if (autosave) await saveAll({ auto: true });
      const left = tabs.filter((tab) => tab.view && tab.dirty && !tab.readonly);
      if (!left.length) return true;
      const names = left.slice(0, 5).map((tab) => nameOf(tab.path)).join(', ') + (left.length > 5 ? ' …' : '');
      // 저장하면 덮어쓰거나 다시 만드는 파일은 이름을 따로 적는다(말없이 덮지 않게).
      const list = (pick) => left.filter(pick).slice(0, 5).map((tab) => nameOf(tab.path)).join(', ');
      const overwrite = list((tab) => tab.conflict != null);
      const recreate = list((tab) => tab.deleted && tab.conflict == null);
      const notes = [overwrite && `\n· ${overwrite}: 디스크의 바뀐 내용을 덮어씁니다`, recreate && `\n· ${recreate}: 삭제된 파일을 다시 만듭니다`].filter(Boolean).join('');
      if (confirm(`저장하지 않은 파일이 ${left.length}개 있습니다(${names}).${notes}\n저장하고 닫을까요?`)) {
        const ok = (await Promise.all(left.map((tab) => save(tab, { force: true })))).every(Boolean);
        return ok || confirm('저장하지 못한 파일이 있습니다. 그래도 닫을까요? 수정한 내용은 사라집니다.');
      }
      return confirm('저장하지 않고 닫을까요? 수정한 내용은 사라집니다.');
    },
    dispose() {
      disposed = true;
      observer.disconnect();
      document.removeEventListener('visibilitychange', onVisibility);
      stopTick();
      clearTimeout(restTimer);
      clearTimeout(restartTimer);
      clearTimeout(readyTimer);
      clearTimeout(notifyTimer);
      clearTimeout(draftTimer);
      clearTimeout(progressTimer);
      clearTimeout(recountTimer);
      clearTimeout(fileTimer);
      unwatchFont();
      choosing?.(null); // 작업 공간을 고르던 중이면 그만둔다
      // 고르기 창(파일·심벌 찾기 등)은 한 번에 하나뿐이다: 이 항목에 떠 있을 때만 닫는다(다른 프로젝트 항목의 것을 닫지 않게).
      if (main.querySelector('.rust-pick')) closePick();
      edit.dispose();
      runner.dispose(); // 실행 중인 것(cargo 등)과 그것이 띄운 것을 끝낸다

      const client = lsp;
      lsp = null;
      client?.stop().catch(() => {});
      for (const tab of tabs) { clearTimeout(tab.saveTimer); tab.view?.destroy(); tab.view = null; }
      rootEl.remove();
    },
    /** 앱을 닫기 전에: 자동 저장이 켜져 있으면 저장한다(저장하지 못한 것은 state()의 초안으로 남는다). */
    flush() {
      if (!root || !autosave) return undefined;
      return saveAll({ auto: true });
    },
    /** 앱을 닫으면 사라질 저장 안 한 파일(초안 한도 256KB에 담기지 않는 것)의 이름. 앱을 닫기 전에 묻는 데 쓴다. */
    lostOnQuit() {
      if (!root) return [];
      const kept = new Set(draftsOf().map((draft) => lower(draft.path)));
      return tabs.filter((tab) => tab.view && tab.dirty && !tab.readonly && !kept.has(tab.key)).map((tab) => nameOf(tab.path));
    },
    /** 저장하지 않은 탭이 있는지(앱을 닫을 때 기다려 볼지 정한다). */
    hasUnsaved: () => tabs.some((tab) => tab.view && tab.dirty && !tab.readonly),
    /** Claude 세션 등이 고친 파일: 연 탭이면 바로 디스크를 보고, 나무는 잠시 모았다가 다시 읽는다. */
    fileChanged(path) {
      if (!root || typeof path !== 'string' || !within(root, path)) return;
      checkDisk(path);
      changedDirs.add(lower(dirOf(path)));
      const opened = tabs.some((tab) => tab.key === lower(path));
      if (!opened && changedFiles.size < 2000) changedFiles.add(norm(path));
      clearTimeout(fileTimer);
      fileTimer = setTimeout(() => {
        const touched = [...changedDirs].some((dir) => listed.has(dir));
        changedDirs.clear();
        if (touched) relist();
        // 연 탭이 아닌 파일이 바뀌었다: 서버에 알린다(Rust: 검사를 다시 돌린다, Java: 폴더 감시가 없을 때 바뀐 파일을 알린다).
        const files = [...changedFiles];
        changedFiles.clear();
        if (files.length) P.lsp.externalChange?.(ph, files);
      }, 1000);
    },
    freeze() { if (heldScroll == null && shown && current?.view && !current.box.hidden) heldScroll = current.view.scrollSnapshot(); },
    resync() {
      if (root && panelOpen && paneOn === 'output') runner.shown();
      if (heldScroll == null) return;
      const effect = heldScroll;
      heldScroll = null;
      if (current?.view) current.view.dispatch({ effects: effect });
    },
    /** 글을 지금 편집기의 커서 자리에 넣는다. */
    insert(text) {
      const target = current?.view;
      if (!target || current.readonly) return;
      target.dispatch(target.state.replaceSelection(String(text)));
      target.focus();
    },
    /** 프로젝트를 아직 정하지 않았으면 끌어다 놓은 폴더(파일이면 그 폴더)를 받는다. */
    wantsFile: () => !root,
    async takeFile(path) {
      const plain = norm(path);
      const ok = await P.projectInfo(invoke, plain).then(() => true, () => false);
      return openProject(ok ? plain : dirOf(plain));
    },
    /** 시험·문제 확인용. */
    /** 시험용: 30분을 기다리지 않고 가려진 항목의 서버를 내린다. */
    restNow: () => rest(),
    debug: () => ({
      root, server, analysis, autosave, shown, counts, options: { ...options },
      tabs: tabs.map((tab) => ({ path: tab.path, dirty: tab.dirty, deleted: tab.deleted, conflict: tab.conflict, loaded: tab.loaded, readonly: tab.readonly, virtual: tab.virtual, decompiled: tab.decompiled, error: tab.error || undefined, open: !!lsp?.isOpen(tab.uri), version: lsp?.version(tab.uri) ?? null })),
      kind: P.kind, data: ph.data,
      lsp, current: current?.path || null, pid: lsp?.process?.pid ?? null,
      nav: nav.debug(), hints: hints.debug(current), pane: panelOpen ? paneOn : null, run: runner.debug(),
      panes: Object.keys(PANES).filter((id) => !PANES[id].shown || PANES[id].shown()),
    }),
    /** F5(실행)·Shift+F5(멈춤): main.js의 앱 글쇠가 이 항목 안에서 눌린 것을 넘겨 준다. */
    runKey(ev) {
      if (!root) return;
      // 고치기(WorkspaceEdit)의 확인 창이 떠 있거나 적용하는 중에는 실행하지 않는다(실행 전 저장이 반쯤 바뀐 탭을 쓰지 않게). 멈춤은 된다.
      if (!ev.shiftKey && edit.busy?.()) return;
      runner.runKey(ev);
    },
    /** [출력] 창(MCP run_output, 시험). */
    runner: () => runner,
    /** MCP cypher_items에 적을 것. */
    summary: () => ({
      root, lostRoot, workspaceRoot, label: $kind.textContent, analysis: editOnly ? 'off' : analysis === 'on' ? (isTrusted(root) ? server : 'untrusted') : 'off',
      errors: counts.error, warnings: counts.warning, run: runner.command(), runState: runner.stateText(),
    }),
    /** 시험·확인용: 분석 기능 모듈. */
    features: () => ({ complete, nav, edit, hints, ide }),
    /** 시험·문제 확인용: 그 탭의 편집기. */
    editorOf: (path) => tabs.find((tab) => tab.key === lower(path))?.view || null,
  };
  view.ready = restore().catch((err) => { console.error(`${P.label}를 되살리지 못했습니다`, err); renderEmpty(String(err)); });
  return view;
}
