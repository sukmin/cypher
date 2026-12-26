// 프로젝트 항목의 [출력] 창: Rust는 cargo 실행(실행·테스트·검사·빌드·clippy·직접 입력), Java는 Maven 실행(java-run.js가 주는 꼴)과 그 출력.
// 언어마다 다른 것(프로그램 이름, 실행 구성, 띄우는 앱 명령, 출력의 위치 찾기·열기, ▶의 실행 꼴)은 ctx.spec에 있다. 주지 않으면 cargo(RUST).
//
// - 실행은 앱의 rust_run_start(rust_ide.rs)로 한다. 명령 항목(run_start)과 같은 가상 터미널 세션이라 입력·크기·흐름 멈춤은
//   세션 명령(session_write·session_resize·session_pause)을, 끝은 `session-exit` 사건을 그대로 쓴다. 다른 점은 셸을 거치지 않고
//   cargo를 인자 목록으로 바로 띄운다는 것(인자의 따옴표·`;`·`&`가 명령이 되지 않는다)과, cargo를 작업 개체에 넣어
//   [■ 멈춤]·항목 닫기·앱 종료 때 cargo가 띄운 것(rustc, 실행한 프로그램, 테스트)까지 끝낸다는 것이다(rust_run_stop).
//   Maven(java_run_start, java_ide.rs)도 같은 세션·작업 개체를 쓴다(멈춤·되살리기는 rust_run_stop·rust_run_reset). 다만 Maven은 배치 파일이라
//   명령 해석기를 거치므로 앱이 인자의 글자를 거르고, 한글이 깨지지 않게 코드 페이지를 UTF-8로 바꾼 뒤 띄운다.
// - 출력은 xterm.js에 명령 항목과 같은 설정(색, 한글 칸 너비, 조합 처리)으로 그린다. 화면이 못 따라가면 읽기를 멈춘다(2MB/256KB).
//   창이 가려져 있으면 xterm.js가 그리기를 쉰다. 주기 타이머는 없다(걸린 시간은 끝날 때 적는다).
// - 출력의 위치(`--> src\main.rs:3:5`, `panicked at src/lib.rs:10:9`, `src\lib.rs:7`)는 링크다: 누르면 편집기의 그 자리로 간다.
//   파일이 있는지와 열어도 되는지는 앱의 경로 검사(rust_stamps·rust_file_read: 프로젝트 안 또는 라이브러리 소스)가 정한다.
// - 한 항목에서 한 번에 하나만 돈다. 다시 켠 뒤에는 스스로 실행하지 않는다(무엇을 돌렸는지만 기억한다).
// - 출력의 글은 xterm.js가 그린다(DOM에 HTML로 넣지 않는다).

import { receipts } from './flow.js';
import { windowsPty, matchWidths } from './widths.js';
import { steadyComposition, clearHiddenInput, pasteText } from './term-ime.js';
import { runnableCommand, runnableTitle } from './rust-hints.js';

const live = new Map();   // 돌고 있는 cargo의 세션 번호 → 끝났을 때 부를 함수
const early = new Map();  // 번호를 돌려받기 전에 먼저 온 종료 알림(바로 끝나는 실행): 번호 → 종료 코드
const EARLY_KEEP_MS = 10000;
const FLOW_HIGH = 2 << 20;      // 화면에 못 그린 출력이 이만큼 쌓이면 읽기를 멈춘다.
const FLOW_LOW = 256 << 10;     // 이만큼으로 줄면 다시 읽는다.
const CLAUDE_LINES = 60;        // "Claude에 넣기"가 넣는 출력의 줄 수
const MAX_CUSTOM = 2000;        // 직접 적는 cargo 인자의 길이

/** 실행 구성. 직접 입력(custom)과 ▶로 돌린 것(recent)은 따로 다룬다. */
const PRESETS = [
  { id: 'run', label: '실행', args: ['run'] },
  { id: 'test', label: '테스트', args: ['test'] },
  { id: 'check', label: '검사', args: ['check'] },
  { id: 'build', label: '빌드', args: ['build'] },
  { id: 'clippy', label: 'clippy', args: ['clippy'], needs: 'clippy' },
];

let listening = false;

/** cargo의 꼴(기본). spec의 모양은 createRunner의 설명을 본다. */
const RUST = {
  program: 'cargo',
  label: 'Rust 프로젝트',
  presets: PRESETS,
  placeholder: 'cargo 인자 (예: run --release)',
  argsTip: 'cargo 뒤에 붙일 인자. 셸을 거치지 않고 그대로 넘깁니다. Enter: 실행',
  emptyHint: 'cargo 인자를 입력하세요(예: run --release).',
  stopTip: '실행 중인 cargo와 cargo가 실행한 프로그램을 중지합니다 (Shift+F5)',
  strip: /^cargo(\.exe)?$/i,
  start: (invoke, base) => invoke('rust_run_start', base),
  findLocations: (text) => findLocations(text),
  runnablePlan: (runnable, setStatus) => cargoPlan(runnable, setStatus),
};

/** rust-analyzer의 실행 가능한 것 → 실행할 것 { title, args, cwd, env }. 지원하지 않는 꼴이면 null. */
function cargoPlan(runnable, setStatus) {
  if (runnable?.kind && runnable.kind !== 'cargo') {
    setStatus(`이 실행 방식(${runnable.kind})은 지원하지 않습니다: ${runnable.label || ''}`);
    return null;
  }
  const a = runnable?.args || {};
  const cargo = [...(Array.isArray(a.cargoArgs) ? a.cargoArgs : []), ...(Array.isArray(a.cargoExtraArgs) ? a.cargoExtraArgs : [])].map(String);
  const exe = Array.isArray(a.executableArgs) ? a.executableArgs.map(String) : [];
  const args = [...cargo, ...(exe.length ? ['--', ...exe] : [])];
  if (!args.length) { setStatus(`실행할 cargo 명령이 없습니다: ${runnable?.label || ''}`); return null; }
  const env = a.environment && typeof a.environment === 'object' ? Object.fromEntries(Object.entries(a.environment).filter(([, v]) => typeof v === 'string')) : null;
  return { title: runnableTitle(runnable) || runnableCommand(runnable), args, cwd: typeof a.cwd === 'string' && a.cwd ? a.cwd : (typeof a.workspaceRoot === 'string' ? a.workspaceRoot : ''), env };
}

/** 앱이 뜰 때 한 번: 종료 알림을 받고, 화면이 다시 읽히기 전에 띄운 실행(주인 없음)을 끝낸다. */
export function initRunner({ listen, invoke }) {
  if (listening) return;
  listening = true;
  listen('session-exit', ({ payload }) => {
    const done = live.get(payload.id);
    if (done) {
      live.delete(payload.id);
      done(payload.code);
    } else {
      early.set(payload.id, payload.code);
      setTimeout(() => early.delete(payload.id), EARLY_KEEP_MS);
    }
  });
  invoke('rust_run_reset').catch(() => {});
}

const two = (n) => String(n).padStart(2, '0');

/** 걸린 시간을 말로: 0.8초, 42초, 5분 12초, 1시간 3분. */
function duration(ms) {
  if (ms < 1000) return `${(ms / 1000).toFixed(1)}초`;
  const total = Math.round(ms / 1000);
  const hours = Math.floor(total / 3600), minutes = Math.floor((total % 3600) / 60), seconds = total % 60;
  if (hours) return `${hours}시간 ${minutes}분`;
  return minutes ? `${minutes}분 ${seconds}초` : `${seconds}초`;
}

/**
 * 직접 적은 인자를 나눈다: 공백으로 나누고, 큰따옴표·작은따옴표로 감싼 것은 한 인자로 둔다. 맨 앞의 프로그램 이름(`strip`, 기본 `cargo`)은 뗀다.
 * 셸을 거치지 않으므로 그 밖의 글자(`;`, `&`, `|`, `$`)는 인자의 글자 그대로다(Maven은 앱이 명령 해석기에 맞지 않는 글자를 거른다).
 */
export function splitArgs(text, strip = /^cargo(\.exe)?$/i) {
  const out = [];
  let word = null, quote = '';
  for (const ch of String(text ?? '')) {
    if (quote) {
      if (ch === quote) quote = ''; else word += ch;
    } else if (ch === '"' || ch === "'") {
      quote = ch;
      word ??= '';
    } else if (/\s/.test(ch)) {
      if (word != null) { out.push(word); word = null; }
    } else {
      word = (word ?? '') + ch;
    }
  }
  if (word != null) out.push(word);
  if (strip.test(out[0] || '')) out.shift();
  return out;
}

/** 인자들을 사람이 읽는 한 줄로(공백이 든 것은 따옴표로 감싼다). 제어 문자는 뺀다. */
export function argsLine(args) {
  return args.map((arg) => {
    const plain = String(arg).replace(/[\x00-\x1f\x7f]/g, ' ');
    return plain === '' || /[\s"']/.test(plain) ? `"${plain.replace(/"/g, '\\"')}"` : plain;
  }).join(' ');
}

// ───────────────────────── 출력의 위치 ─────────────────────────

// 경로의 길이는 이만큼까지만 본다(빈칸 없는 아주 긴 줄에서 정규식이 줄 길이의 제곱만큼 돌지 않게).
const ARROW = /-->\s*(.{1,500}?):(\d+):(\d+)\s*$/d;          // rustc: "  --> src\main.rs:3:5" (공백이 든 경로도)
const PANIC = /panicked at (.{1,500}?):(\d+):(\d+)/d;        // "thread 'main' panicked at src\main.rs:12:5:"
// 그 밖의 위치(`src\lib.rs:7`)는 `.rs:줄`·`.toml:줄` 자리를 찾은 뒤 앞으로 경로에 쓰는 글자를 거슬러 간다(한 번 훑기).
const TAIL = /\.(?:rs|toml):(\d+)(?::(\d+))?/g;
const STOP = /[\s:"'<>|*?(),;[\]{}`]/;
const MAX_PATH = 500;

/**
 * 링크로 만들지 않을 경로: 공유 폴더(`\\서버\…`·`//서버/…`, 누르면 그 서버에 접속한다), 웹 주소(`https://…`),
 * 드라이브 글자 뒤가 `\`·`/`가 아닌 것(`C:x.rs`, 드라이브마다의 현재 폴더 기준이라 엉뚱한 파일이 된다).
 * 긴 경로 표기(`\\?\C:\…`)는 이 컴퓨터의 드라이브라 된다.
 */
function unsafePath(path) {
  const plain = path.replace(/^\\\\\?\\(?=[A-Za-z]:[\\/])/, '');
  return /^[\\/]{2}/.test(plain) || plain.includes('://') || /^[A-Za-z]:(?![\\/])/.test(plain);
}

/** 줄에서 파일 위치를 찾는다: [{ start, end, path, line, col }] (start·end는 글자 자리). */
export function findLocations(text) {
  const found = [];
  const overlaps = (start, end) => found.some((f) => start < f.end && f.start < end);
  for (const pattern of [ARROW, PANIC]) {
    const m = pattern.exec(text);
    if (!m || !m.indices) continue;
    const start = m.indices[1][0], end = m.indices[3][1];
    if (!overlaps(start, end)) found.push({ start, end, path: m[1].trim(), line: Number(m[2]), col: Number(m[3]) });
  }
  TAIL.lastIndex = 0;
  for (let m = TAIL.exec(text); m; m = TAIL.exec(text)) {
    const dot = m.index;
    // 이름의 마지막 글자(점 바로 앞)는 경로 글자여야 하고 점이 아니어야 한다(`x..rs`·`:.rs` 아님).
    if (dot === 0 || STOP.test(text[dot - 1]) || text[dot - 1] === '.') continue;
    let start = dot;
    while (start > 0 && dot - start < MAX_PATH && !STOP.test(text[start - 1])) start -= 1;
    if (start > 0 && !STOP.test(text[start - 1])) continue; // 너무 긴 덩어리: 경로로 보지 않는다
    // 드라이브 글자(`C:`): 그 앞이 글자·숫자면(`https:`의 `s:`) 드라이브가 아니다.
    if (start >= 2 && text[start - 1] === ':' && /[A-Za-z]/.test(text[start - 2]) && !(start >= 3 && /[A-Za-z0-9]/.test(text[start - 3]))) start -= 2;
    const end = m.index + m[0].length;
    if (!overlaps(start, end)) found.push({ start, end, path: text.slice(start, dot) + m[0].slice(0, m[0].indexOf(':')), line: Number(m[1]), col: m[2] ? Number(m[2]) : 1 });
  }
  return found.filter((f) => f.line > 0 && f.path && !unsafePath(f.path)).sort((a, b) => a.start - b.start);
}

/** 경로 조각의 `.`·`..`를 푼다(앱은 `.`·`..`가 든 경로를 받지 않는다). */
function tidy(path) {
  const plain = String(path).replace(/\//g, '\\');
  const unc = plain.startsWith('\\\\');
  const parts = [];
  for (const part of plain.split('\\')) {
    if (part === '' || part === '.') continue;
    if (part === '..') { if (parts.length > 1) parts.pop(); continue; }
    parts.push(part);
  }
  return (unc ? '\\\\' : '') + parts.join('\\');
}
const isAbsolute = (path) => /^(?:[A-Za-z]:[\\/]|\\\\[^\\])/.test(path);

/** xterm 화면의 한 줄(접혀 이어진 줄은 하나로)과 글자마다의 칸 자리. 세션 터미널의 링크 찾기(main.js)와 같다. */
function readLine(term, y) {
  const buffer = term.buffer.active;
  let top = y - 1;
  while (top > 0 && buffer.getLine(top)?.isWrapped && y - 1 - top < 20) top -= 1;
  let text = '';
  const first = [], last = [];
  for (let row = top; row < buffer.length && row - top < 40; row += 1) {
    const line = buffer.getLine(row);
    if (!line || (row > top && !line.isWrapped)) break;
    for (let x = 0; x < line.length; x += 1) {
      const cell = line.getCell(x);
      const width = cell?.getWidth() ?? 0;
      if (!width) continue; // 두 칸 글자의 뒤쪽 칸
      if (x === line.length - 1 && !cell.getChars() && buffer.getLine(row + 1)?.isWrapped && buffer.getLine(row + 1).getCell(0)?.getWidth() === 2) continue;
      const chars = cell.getChars() || ' ';
      for (let i = 0; i < chars.length; i += 1) {
        first.push({ x: x + 1, y: row + 1 });
        last.push({ x: x + width, y: row + 1 });
      }
      text += chars;
    }
  }
  return { text, first, last };
}

// ───────────────────────── 실행 창 ─────────────────────────

/**
 * [출력] 창을 만든다. ctx: rust.js가 주는 창구
 *   make, invoke, setStatus, showMenu, Channel, look(), scrollback
 *   root() — 프로젝트 폴더 · workspaceRoot() — Cargo 작업 공간의 폴더(있으면) · cwd() — 항목의 워크스페이스 폴더
 *   prepare() — 실행 전에 저장·신뢰 확인(거짓이면 실행하지 않는다) · showOutput() — 아래 창을 [출력]으로
 *   openAt(path, line, character) — 그 자리를 편집기로 연다(열 수 없는 경로면 거짓)
 *   toClaude(text, ev) · linkOpen(url) — 웹 주소를 바깥 브라우저로 · changed(force) — 사이드바·상태 저장 알림
 *   finished(info) — 끝남 알림(명령 항목과 같다)
 *   clippy() — clippy를 쓸 수 있는지(약속)
 *   spec — 언어의 꼴(없으면 cargo): { program, label, presets: [{ id, label, args, needs?, hint?(), plan?() — 약속, 실행할 것이나 null }],
 *       (preset은 text?(고르는 칸의 글), controls?()(고른 동안 도구 줄에 보일 노드. 'rust-run-start' 사건을 내면 실행한다)도 줄 수 있다),
 *     initial? — 사용자가 고르기 전의 구성(기본 'run'),
 *     placeholder, argsTip, emptyHint, stopTip, strip, start(invoke, base, plan) — 앱의 실행 명령, findLocations(text),
 *     open?(found, { runCwd, openAt, openUri }) — 위치 열기(없으면 경로로 연다), runnablePlan(runnable, setStatus),
 *     failed?(err, { write }) — 띄우지 못했을 때(참을 돌려주면 다시 실행한다: Maven을 설치한 뒤 등) }
 *   실행할 것(plan): { title, args, cwd, env, line? — 명령 대신 보일 글, url? — 서버의 주소(도는 동안 도구 줄에 버튼으로 보인다),
 *     ready? — 다 뜬 것을 알아보는 무늬(못 본 채 끝나면 종료 코드와 상관없이 실패다), broken?·brokenText? — 떴지만 쓸 수 없는 것,
 *     failText? — 뜨지 못하고 끝났을 때 출력 끝에 덧붙일 글(start가 채워도 된다) }
 * saved: { config, picked, custom, recent: { title, args, cwd, env } }
 */
export function createRunner(ctx, saved = {}) {
  const { make, invoke } = ctx;
  const spec = ctx.spec || RUST;
  // Java는 프로젝트를 연 뒤 종류(Maven·순수 자바·Eclipse)가 정해진다: 쓸 때마다 읽는다.
  const programName = () => spec.program;
  const setStatus = (text) => ctx.setStatus(text);
  let config = typeof saved.config === 'string' ? saved.config : 'run';
  // 사용자가 구성을 고른 적이 있는지: 없으면 프로젝트에 맞는 기본(웹 프로젝트는 "톰캣에서 실행")을 쓴다. 예전 상태에는 없다.
  let picked = typeof saved.picked === 'boolean' ? saved.picked : config !== 'run';
  let custom = typeof saved.custom === 'string' ? saved.custom.slice(0, MAX_CUSTOM) : '';
  let recent = validRecent(saved.recent);
  if (config === 'recent' && !recent) config = 'run';
  let clippy = config === 'clippy';
  let phase = 'idle';          // idle | starting | running | ok | fail | stopped
  let code = null, id = null, startedAt = 0, took = 0, stopping = false, runSeq = 0;
  let plan = null;             // 지금(또는 마지막에) 돌린 것: { title, args, cwd, env }
  let runCwd = '';             // 앱이 실제로 쓴 작업 폴더(상대 경로 위치를 풀 때)
  let queued = 0, paused = false, pending = '', sending = false, disposed = false;
  let watch = null;            // 서버가 다 떴는지 볼 동안의 출력: { decoder, tail }
  let up = '';                 // 서버의 상태: '' | 'ready' | 'broken'
  let planning = false;        // 실행할 것을 정하는 중(포트를 물을 수 있다)

  // ── 도구 줄 ──
  const $pick = make('select', 'rust-run-pick');
  $pick.title = '실행 구성';
  const $args = make('input', 'rust-run-args');
  Object.assign($args, { value: custom, placeholder: spec.placeholder, spellcheck: false, autocomplete: 'off', maxLength: MAX_CUSTOM });
  $args.title = spec.argsTip;
  const $go = make('button', 'rust-run-go', '▶ 실행');
  // 두 번 누르기의 둘째 누름은 버린다(실행하자마자 멈추거나, 멈추자마자 다시 실행하지 않게).
  $go.onkeydown = (ev) => { if (ev.repeat && ev.key === 'Enter') ev.preventDefault(); }; // 누르고 있는 Enter가 방금 시작한 것을 멈추지 않게
  $go.onclick = (ev) => { if (ev.detail > 1) return; if (busy()) stop(); else start(); };
  const $extra = make('span', 'rust-run-extra');
  $extra.addEventListener('rust-run-start', () => { if (busy()) setStatus('실행 중입니다. 먼저 [■ 중지]를 누르세요.'); else start(); });
  const $open = make('button', 'rust-run-open');
  $open.onclick = () => { if (plan?.url) ctx.linkOpen?.(plan.url); };
  const controls = [$pick, $extra, $args, $open, $go];

  // ── 출력 ──
  const host = make('div', 'rust-out');
  const $term = make('div', 'rust-term');
  host.append($term);
  const $state = make('span', 'rust-run-state');
  const actionButton = (label, tip, action) => {
    const node = make('button', 'rust-pact', label);
    node.title = tip;
    node.onclick = action;
    return node;
  };
  const $toClaude = actionButton('Claude에 넣기', '실행한 명령과 출력의 끝부분(선택한 텍스트가 있으면 그 텍스트)을 Claude 세션 입력창에 넣기', (ev) => ctx.toClaude(report(), ev));
  const $clear = actionButton('지우기', '출력 지우기', () => { term.clear(); });

  const look = ctx.look();
  const term = new window.Terminal({
    fontFamily: look.termFamily, fontSize: look.termPixels, theme: look.termTheme, minimumContrastRatio: look.contrast,
    cursorBlink: false, scrollback: ctx.scrollback, allowProposedApi: true, allowTransparency: look.rain, windowsPty: windowsPty(),
  });
  const fitAddon = new window.FitAddon.FitAddon();
  term.loadAddon(fitAddon);
  term.loadAddon(new window.Unicode11Addon.Unicode11Addon());
  term.unicode.activeVersion = '11';
  matchWidths(term);
  term.open($term);
  steadyComposition(term);

  const busy = () => phase === 'starting' || phase === 'running';
  /** 실행한 것을 사람이 읽는 한 줄로. */
  const lineOf = (what) => String(what.line || `${programName()} ${argsLine(what.args)}`).replace(/[\x00-\x1f\x7f]/g, ' ');

  /** 화면에 적을 글: 제어 문자를 빼고 줄바꿈을 터미널의 것으로. */
  const plain = (text) => String(text).replace(/[\x00-\x09\x0b-\x1f\x7f]/g, ' ').replace(/\n/g, '\r\n');

  function validRecent(value) {
    if (!value || typeof value !== 'object' || !Array.isArray(value.args) || !value.args.length) return null;
    const args = value.args.filter((arg) => typeof arg === 'string').slice(0, 64);
    if (!args.length) return null;
    const env = value.env && typeof value.env === 'object' ? Object.fromEntries(Object.entries(value.env).filter(([k, v]) => typeof k === 'string' && typeof v === 'string').slice(0, 32)) : null;
    return { title: typeof value.title === 'string' ? value.title.slice(0, 200) : `${programName()} ${argsLine(args)}`, args, cwd: typeof value.cwd === 'string' ? value.cwd : '', env };
  }

  function fillPick() {
    if (!picked) config = spec.initial || 'run';
    const options = [];
    if (recent) options.push(['recent', `▶ ${recent.title}`]);
    for (const preset of spec.presets) {
      if (preset.needs === 'clippy' && !clippy) continue;
      options.push([preset.id, preset.text || `${preset.label} (${programName()} ${preset.hint ? preset.hint() : preset.args.join(' ')})`]);
    }
    options.push(['custom', '직접 입력…']);
    $pick.replaceChildren(...options.map(([value, text]) => {
      const option = make('option', '', text);
      option.value = value;
      return option;
    }));
    // 프로젝트를 열기 전에는 무엇을 고를 수 있는지 모른다: 되살린 구성을 그대로 둔다.
    if (ctx.root() && !options.some(([value]) => value === config)) config = spec.initial || 'run';
    $pick.value = config;
    $pick.title = config === 'recent' && recent ? `${recent.title}\n${programName()} ${argsLine(recent.args)}` : '실행 구성';
  }

  /** 고른 구성으로 실행할 것(약속). 직접 입력이 비어 있으면 null, 구성이 정하지 못하면 { error }. */
  async function planOf(which = config) {
    if (which === 'custom') {
      const args = splitArgs($args.value, spec.strip);
      return args.length ? { title: `${programName()} ${argsLine(args)}`, args, cwd: '', env: null } : null;
    }
    if (which === 'recent' && recent) return { ...recent };
    const preset = spec.presets.find((each) => each.id === which) || spec.presets[0];
    if (preset.plan) return preset.plan();
    return { title: `${programName()} ${preset.args.join(' ')}`, args: [...preset.args], cwd: '', env: null };
  }

  /** 지금 상태를 말로. brief면 사이드바 줄에 맞게 짧게. */
  function stateText(brief = false) {
    if (phase === 'idle') return brief ? '' : '실행하지 않음';
    if (phase === 'starting') return '시작하는 중…';
    if (phase === 'running') {
      const at = new Date(startedAt);
      return `실행 중 · ${two(at.getHours())}:${two(at.getMinutes())} 시작`;
    }
    if (phase === 'ok') return `성공 · ${duration(took)}`;
    if (phase === 'stopped') return `중지됨 · ${duration(took)}`;
    return code == null ? '시작하지 못함' : `실패 · 종료 코드 ${code} · ${duration(took)}`;
  }

  function refresh() {
    const held = controls.find((node) => node !== $go && node.contains(document.activeElement));
    $go.textContent = busy() ? '■ 중지' : '▶ 실행';
    $go.title = busy() ? spec.stopTip : '선택한 구성으로 실행 (F5)';
    $go.classList.toggle('stop', busy());
    $pick.disabled = busy();
    $args.hidden = config !== 'custom';
    $args.readOnly = busy();
    const extra = (!busy() && spec.presets.find((each) => each.id === config)?.controls?.()) || null;
    if ($extra.firstChild !== extra) $extra.replaceChildren(...(extra ? [extra] : []));
    $extra.hidden = !extra;
    $open.hidden = phase !== 'running' || !plan?.url;
    if (!$open.hidden) {
      let shown = plan.url;
      try { shown = decodeURI(plan.url); } catch { /* 그대로 */ }
      $open.textContent = shown.replace(/^https?:\/\//, '');
      $open.title = up === 'broken' ? `${plan.brokenText || ''}\n${shown}` : up ? `기본 브라우저로 열기: ${shown}` : `시작하는 중입니다: ${shown}`;
      $open.className = `rust-run-open ${up}`;
    }
    $state.textContent = plan ? `${plan.title} — ${stateText()}` : stateText();
    $state.className = `rust-run-state ${busy() ? 'busy' : phase}`;
    // 초점이 있던 칸이 사라지거나 꺼지면 초점이 BODY로 가 F5·Shift+F5가 먹지 않는다: 실행 버튼으로 옮긴다.
    if (held && (held.hidden || held.disabled || !held.contains(document.activeElement))) $go.focus({ preventScroll: true });
    $state.title = plan ? `${lineOf(plan)}${runCwd ? `\n폴더: ${runCwd}` : ''}` : '';
    ctx.changed(false);
  }

  function fit() {
    if (!$term.clientWidth || !$term.clientHeight) return;
    try { fitAddon.fit(); } catch { /* 아직 크기를 잴 수 없는 상태 */ }
  }

  function setPaused(value) {
    paused = value;
    if (id != null) invoke('session_pause', { id, paused: value }).catch(() => {});
  }

  /** 실행한다(plan을 주지 않으면 고른 구성). 돌고 있으면 하지 않는다. 시작했으면 참. */
  async function start(given = null) {
    if (disposed) return false;
    if (busy()) { setStatus('이미 실행 중입니다. 먼저 [■ 중지]를 누르세요.'); return false; }
    let next = given;
    if (!next) {
      if (planning) return false; // 거듭 누름: 같은 것을 두 번 묻지 않는다
      planning = true;
      try { next = await planOf(); } catch (err) { next = { error: String(err?.message || err) }; } finally { planning = false; }
      if (disposed || busy()) return false;
    }
    if (next?.error) { setStatus(next.error); return false; }
    if (!next) {
      $args.hidden = false;
      $args.focus();
      setStatus(spec.emptyHint);
      return false;
    }
    const root = ctx.root();
    if (!root) return false;
    const before = phase;
    phase = 'starting';
    stopping = false;
    refresh();
    let ready = false;
    try { ready = await ctx.prepare(); } catch (err) { setStatus(String(err)); }
    if (disposed) return false;
    if (!ready || stopping) {
      phase = before;
      refresh();
      return false;
    }
    plan = next;
    code = null;
    startedAt = Date.now();
    took = 0;
    queued = 0;
    paused = false;
    pending = '';
    runCwd = '';
    up = '';
    watch = next.url && next.ready ? { decoder: new TextDecoder(), tail: '' } : null;
    const run = ++runSeq;
    ctx.showOutput();
    // 앞 실행의 출력 가운데 아직 그리지 않은 것까지 다 그린 뒤에 화면을 지운다(명령 항목과 같다).
    term.write('', () => { if (run === runSeq && !disposed) term.reset(); });
    term.write(`\x1b[90m${String(next.cwd || root).replace(/[\x00-\x1f\x7f]/g, ' ')}> ${lineOf(next)}${next.url ? ` → \x1b]8;;${next.url}\x1b\\${next.url}\x1b]8;;\x1b\\` : ''}\x1b[0m\r\n`);
    fit();
    refresh();
    ctx.changed(true);
    const channel = new ctx.Channel();
    const flow = receipts(invoke);
    channel.onmessage = (data) => {
      const bytes = data instanceof ArrayBuffer ? new Uint8Array(data) : Uint8Array.from(data);
      flow.got(bytes.length);
      if (run !== runSeq || disposed) return;
      queued += bytes.length;
      if (watch) watchReady(bytes);
      term.write(bytes, () => {
        if (run !== runSeq) return;
        queued -= bytes.length;
        if (paused && queued < FLOW_LOW) setPaused(false);
      });
      if (!paused && queued > FLOW_HIGH) setPaused(true);
    };
    let started;
    try {
      started = await spec.start(invoke, {
        root, cwd: next.cwd || null, args: next.args, env: next.env || null, cols: term.cols, rows: term.rows, onOutput: channel,
      }, next);
      flow.start(started.id);
    } catch (err) {
      if (run !== runSeq || disposed) return false;
      phase = 'fail';
      code = null;
      const shown = String(err).replace(/^no-(?:maven|jdk|tomcat):\s*/, '');
      term.write(`\x1b[31m실행하지 못했습니다: ${shown.replace(/[\x00-\x08\x0b-\x1f\x7f]/g, ' ')}\x1b[0m\r\n`);
      refresh();
      ctx.changed(true);
      // 언어가 고칠 수 있는 실패(Maven이 없음 → 설치)면 고친 뒤 같은 것을 다시 실행한다.
      const write = (text) => { if (run === runSeq && !disposed) term.write(`${String(text).replace(/[\x00-\x08\x0b-\x1f\x7f]/g, ' ')}\r\n`); };
      const again = spec.failed ? await Promise.resolve(spec.failed(String(err), { write })).catch(() => false) : false;
      if (again && run === runSeq && !disposed && !busy()) return start(next);
      return false;
    }
    // 띄우는 사이에 항목을 닫았으면 방금 뜬 cargo를 끝낸다.
    if (disposed || run !== runSeq) { invoke('rust_run_stop', { id: started.id }).catch(() => {}); return false; }
    id = started.id;
    runCwd = started.cwd || '';
    phase = 'running';
    drain(); // 띄우는 사이에 모아 둔 입력(가상 터미널이 묻는 커서 위치의 답 포함)을 보낸다.
    const finish = (exit) => onExit(run, exit);
    if (early.has(id)) { const exit = early.get(id); early.delete(id); finish(exit); } else live.set(id, finish);
    if (stopping && id != null) invoke('rust_run_stop', { id }).catch(() => {}); // 띄우는 사이에 멈춤을 눌렀다.
    refresh();
    ctx.changed(true);
    return true;
  }

  /** 출력에서 서버가 다 떴는지 본다(색·커서 옮기기 부호는 떼고). 떴으면 그만 본다. */
  function watchReady(bytes) {
    // eslint-disable-next-line no-control-regex
    const text = (watch.tail + watch.decoder.decode(bytes, { stream: true })).replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b\[[0-?]*[ -/]*[@-~]/g, '');
    watch.tail = text.slice(-3000);
    if (up !== 'broken' && plan.broken?.test(text)) { up = 'broken'; setStatus(plan.brokenText || ''); refresh(); }
    if (plan.ready.test(text)) {
      watch = null;
      up ||= 'ready';
      if (up === 'broken' && plan.failText) term.write(`\r\n\x1b[33m${plain(plan.failText)}\x1b[0m\r\n`);
      refresh();
    }
  }

  /** ▶(실행 가능한 것): 그 인자·폴더·환경으로 실행하고, 실행 구성의 맨 위("▶ …")에 남겨 다시 돌릴 수 있게 한다. */
  function runRunnable(runnable) {
    const made = spec.runnablePlan(runnable, setStatus);
    const next = made ? validRecent(made) : null;
    if (!next) return false;
    if (busy()) { setStatus('이미 실행 중입니다. 먼저 [■ 중지]를 누르세요.'); return false; }
    recent = next;
    config = 'recent';
    picked = true;
    fillPick();
    refresh();
    ctx.changed(true);
    return start({ ...next });
  }

  /** 돌고 있는 실행을 멈춘다(cargo와 그것이 띄운 것을 모두 끝낸다). */
  function stop() {
    if (!busy()) return;
    stopping = true;
    if (id != null) invoke('rust_run_stop', { id }).catch(() => {});
    setStatus(`중지하는 중: ${plan?.title || programName()}`);
  }

  function onExit(run, exit) {
    if (run !== runSeq || disposed) return;
    id = null;
    pending = '';
    if (stopping) setStatus(`중지했습니다: ${plan?.title || programName()}`);
    took = Date.now() - startedAt;
    // 톰캣은 뜨지 못해도 종료 코드 0으로 끝날 때가 있다: 다 떴다는 줄을 보지 못했으면 성공이 아니다.
    const unborn = !stopping && exit === 0 && !!plan?.ready && up !== 'ready';
    code = unborn ? null : exit ?? null;
    phase = stopping ? 'stopped' : exit === 0 && !unborn ? 'ok' : 'fail';
    const color = phase === 'ok' ? '32' : phase === 'fail' ? '31' : '90';
    const why = unborn && plan.failText ? `${plain(plan.failText)}\r\n` : '';
    // 남은 출력이 다 그려진 뒤에 끝 줄을 적는다.
    term.write('', () => { if (run === runSeq && !disposed) term.write(`\r\n\x1b[${color}m[${stateText()}]\x1b[0m\r\n${why}`); });
    refresh();
    ctx.changed(true);
    if (!stopping) ctx.finished({ ok: phase === 'ok', code, took, command: plan ? lineOf(plan) : programName(), text: `${plan?.title || programName()} — ${stateText()}` });
  }

  /** 화면에 남아 있는 출력의 끝 max줄(빈 끝 줄은 뺀다). */
  function output(max = 80) {
    const buffer = term.buffer.active;
    const lines = [];
    for (let i = 0; i < buffer.length; i += 1) {
      const line = buffer.getLine(i);
      const words = line.translateToString(true);
      if (line.isWrapped && lines.length) lines[lines.length - 1] += words; else lines.push(words);
    }
    while (lines.length && !lines[lines.length - 1].trim()) lines.pop();
    return (Number.isFinite(max) ? lines.slice(-max) : lines).join('\n');
  }

  /** Claude 세션에 넘길 글: 명령, 폴더, 상태, 출력의 끝부분(고른 글이 있으면 그 글). */
  function report() {
    const picked = term.getSelection().trim();
    const body = picked || output(CLAUDE_LINES);
    // 이번 세션에서 아직 실행하지 않았으면(다시 켠 뒤 등) 명령 없이 출력만 넘긴다.
    const head = plan ? `${spec.label} ${ctx.root()}에서 \`${lineOf(plan)}\`${runCwd ? ` (폴더: ${runCwd})` : ''} — ${stateText()}` : `${spec.label} ${ctx.root()}의 ${programName()} 출력`;
    return `${head}\n${picked ? '선택한 출력' : `출력의 끝부분(${CLAUDE_LINES}줄까지)`}:\n${body || '(출력 없음)'}\n`;
  }

  function send(data) {
    if (!busy()) return;
    pending += data;
    drain();
  }

  async function drain() {
    if (sending || id == null) return;
    sending = true;
    while (pending && id != null) {
      const chunk = pending;
      pending = '';
      try { await invoke('session_write', { id, data: chunk }); } catch { break; }
    }
    sending = false;
  }

  async function paste() {
    try {
      const found = await invoke('clipboard_read');
      if (found.kind === 'text' || (found.kind !== 'empty' && found.kind !== 'image' && found.text)) pasteText(term, found.text);
    } catch (err) {
      setStatus(`붙여넣기 실패: ${err}`);
    }
  }

  function copy() {
    const text = term.getSelection();
    if (text) invoke('clipboard_write', { text }).catch(() => {});
    term.clearSelection();
  }

  /** 출력의 위치를 연다: 전체 경로면 그대로, 상대 경로면 실행 폴더·작업 공간·프로젝트 폴더 순서로 맞춰 본다. */
  async function openLocation(found) {
    if (spec.open) {
      if (await spec.open(found, { runCwd, openAt: ctx.openAt, openUri: ctx.openUri })) return;
      setStatus(`열 수 없는 위치입니다: ${found.path || found.file || found.cls || ''}${found.line ? `:${found.line}` : ''} (프로젝트에서 찾지 못했습니다)`);
      return;
    }
    const bases = [runCwd, ctx.workspaceRoot(), ctx.root()].filter(Boolean);
    const raw = found.path.replace(/^\\\\\?\\/, '');
    const candidates = isAbsolute(raw) ? [tidy(raw)] : bases.map((base) => tidy(`${base}\\${raw}`));
    const seen = new Set();
    for (const path of candidates) {
      const key = path.toLowerCase();
      if (seen.has(key)) continue;
      seen.add(key);
      if (await ctx.openAt(path, found.line - 1, Math.max(0, found.col - 1))) return;
    }
    setStatus(`열 수 없는 위치입니다: ${found.path}:${found.line} (파일이 없거나, 프로젝트와 라이브러리 소스 밖입니다)`);
  }

  term.registerLinkProvider({
    provideLinks(y, callback) {
      const row = readLine(term, y);
      if (!row.text.trim()) return callback(undefined);
      const links = spec.findLocations(row.text)
        .filter((f) => f.end > f.start && f.end <= row.first.length)
        .map((f) => ({
          range: { start: row.first[f.start], end: row.last[f.end - 1] },
          text: row.text.slice(f.start, f.end),
          activate: (ev) => { if (!ev || ev.button === 0) openLocation(f); },
        }))
        .filter((link) => link.range.start.y <= y && y <= link.range.end.y);
      return callback(links.length ? links : undefined);
    },
  });

  // 프로그램이 심은 링크(OSC 8, cargo가 문서 주소에 단다): 웹 주소만 바깥 브라우저로 연다(페이지 안에서 새 창을 열지 않는다).
  term.options.linkHandler = {
    allowNonHttpProtocols: false,
    activate: (_ev, uri) => { if (/^https?:\/\//i.test(uri)) ctx.linkOpen?.(uri); },
  };
  term.onData((data) => send(data));
  term.onResize(({ cols, rows }) => { if (id != null) invoke('session_resize', { id, cols, rows }).catch(() => {}); });
  term.attachCustomKeyEventHandler((ev) => {
    if (ev.type !== 'keydown' || !ev.ctrlKey || ev.altKey) return true;
    const key = ev.key.toLowerCase();
    if (key === 'v') { ev.preventDefault(); paste(); return false; }
    if (key === 'c' && (ev.shiftKey || term.hasSelection())) { ev.preventDefault(); copy(); return false; }
    return true;
  });
  // 오른쪽 클릭: xterm.js에 닿기 전에 받는다(숨은 입력칸에 고른 글이 채워져 한글 조합 자리가 어긋나지 않게. 명령 항목과 같다).
  $term.addEventListener('contextmenu', (ev) => {
    ev.preventDefault();
    ev.stopPropagation();
    const picked = term.hasSelection();
    ctx.showMenu(ev, [
      { label: '복사', action: () => copy(), disabled: !picked },
      { label: '붙여넣기', action: () => paste(), disabled: phase !== 'running' },
      { label: 'Claude에 넣기', action: () => ctx.toClaude(report(), ev) },
      { label: '지우기', action: () => term.clear() },
    ]);
    clearHiddenInput(term);
  }, true);

  $pick.addEventListener('change', () => {
    config = $pick.value;
    picked = true;
    $pick.title = config === 'recent' && recent ? `${recent.title}\n${programName()} ${argsLine(recent.args)}` : '실행 구성';
    refresh();
    ctx.changed(true);
    if (config === 'custom') $args.focus();
  });
  $args.addEventListener('keydown', (ev) => {
    // 한글 조합 중의 Enter는 글자를 확정하는 것이다(실행하지 않는다).
    if (ev.key !== 'Enter' || ev.isComposing || ev.keyCode === 229) return;
    ev.preventDefault();
    ev.stopPropagation();
    if (busy()) setStatus('실행 중입니다. 먼저 [■ 중지]를 누르세요.'); else start();
  });
  $args.addEventListener('input', () => {
    custom = $args.value.slice(0, MAX_CUSTOM);
    ctx.changed(true);
  });

  const resize = new ResizeObserver(() => fit());
  resize.observe($term);
  const relook = () => {
    if (disposed) return;
    const now = ctx.look();
    Object.assign(term.options, { theme: now.termTheme, fontFamily: now.termFamily, fontSize: now.termPixels, minimumContrastRatio: now.contrast });
    requestAnimationFrame(fit);
  };
  window.addEventListener('cypher-look', relook);

  fillPick();
  refresh();
  Promise.resolve(ctx.clippy?.()).then((has) => {
    if (disposed || !has || clippy) return;
    clippy = true;
    fillPick();
  }).catch(() => {});

  return {
    controls,
    host,
    /** 아래 창 머리에 둘 것([출력]을 보고 있을 때). */
    actions: () => [$state, $toClaude, $clear],
    /** [출력]이 보이게 됐다: 크기를 맞추고 스크롤을 바로잡는다. */
    shown() {
      requestAnimationFrame(() => {
        if (disposed) return;
        fit();
        const buffer = term.buffer.active;
        const bar = $term.querySelector('.xterm-viewport');
        if (!bar || buffer.viewportY === 0 || bar.scrollTop > 0) return;
        const y = buffer.viewportY;
        term.scrollLines(-1);
        if (y >= buffer.baseY) term.scrollToBottom(); else term.scrollToLine(y);
      });
    },
    focus: () => term.focus(),
    /** 프로젝트를 열었다: 실행 구성의 이름(Java의 "실행"은 Spring Boot인지에 따라 다르다)을 다시 적는다. */
    relabel() {
      Object.assign($args, { placeholder: spec.placeholder, title: spec.argsTip });
      if (!busy()) fillPick();
      refresh();
    },
    start: () => start(),
    stop,
    runRunnable,
    /** F5: 실행, Shift+F5: 멈춤(main.js의 앱 글쇠가 넘겨 준다). */
    runKey(ev) {
      if (ev.keyCode === 229 || ev.isComposing) return;
      if (ev.shiftKey) stop(); else if (!busy()) start(); else setStatus('이미 실행 중입니다. 중지하려면 Shift+F5를 누르세요.');
    },
    busy,
    phase: () => phase,
    stateText: () => stateText(),
    /** 사이드바 줄에 넣을 것: "cargo test 실행 중", "cargo test 실패". 성공·멈춤·아직 실행하지 않음이면 빈 글. */
    sub() {
      if (!plan) return '';
      if (busy()) return `${plan.title} 실행 중`;
      if (phase === 'fail') return `${plan.title} 실패`;
      return '';
    },
    tone: () => (busy() ? 'busy' : phase === 'fail' ? 'fail' : phase === 'ok' ? 'ok' : ''),
    command: () => (plan ? lineOf(plan) : ''),
    output,
    report,
    state: () => ({ config, picked, custom, recent }),
    dispose() {
      disposed = true;
      resize.disconnect();
      window.removeEventListener('cypher-look', relook);
      if (id != null) { live.delete(id); invoke('rust_run_stop', { id }).catch(() => {}); }
      term.dispose();
    },
    debug: () => ({ phase, code, id, config, picked, custom, recent, plan, up, runCwd, cols: term.cols, rows: term.rows, queued, paused }),
    /** 시험용: 출력의 위치를 찾는 것, 터미널. */
    findLocations: (text) => spec.findLocations(text),
    terminal: () => term,
  };
}
