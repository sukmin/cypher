// 명령 항목: 자주 돌리는 명령(시험, 빌드, 개발 서버 …)을 단추로 두고 실행해, 돌고 있는지·성공했는지·실패했는지를 본다.
//
// 명령 한 줄을 그 항목의 폴더에서 PowerShell로 실행한다(commands.rs의 run_start). 출력은 이 화면의 터미널에 보이고,
// 끝나면 종료 코드로 성공·실패를 가린다. 세션이 아니므로 셸 프롬프트가 남지 않고, 다시 실행하면 처음부터 돈다.
// 다시 시작한 뒤에는 명령만 되살리고 스스로 실행하지는 않는다(사용자가 ▶를 눌러야 돈다).

import { emptyZone } from './empty.js';
import { receipts } from './flow.js';
import { windowsPty, matchWidths } from './widths.js';
import { steadyComposition, clearHiddenInput, pasteText } from './term-ime.js';

let api = null; // { invoke, listen, make, setStatus, showMenu, Channel, look(), scrollback, toClaude(item, text, ev), finished(item, info) }

const live = new Map();   // 돌고 있는 프로세스의 번호 → 끝났을 때 부를 함수
const early = new Map();  // 번호를 돌려받기 전에 먼저 온 종료 알림(바로 끝나는 명령): 번호 → 종료 코드
const EARLY_KEEP_MS = 10000;
const FLOW_HIGH = 2 << 20;      // 화면에 못 그린 출력이 이만큼 쌓이면 읽기를 멈춘다.
const FLOW_LOW = 256 << 10;     // 이만큼으로 줄면 다시 읽는다.
const CLAUDE_LINES = 60;        // "Claude에 넣기"가 넣는 출력의 줄 수

export function initRun(given) {
  api = given;
  // 종료 알림은 세션의 것과 같은 사건으로 온다. 명령 항목이 띄운 프로세스의 것만 여기서 받는다.
  api.listen('session-exit', ({ payload }) => {
    const done = live.get(payload.id);
    if (done) {
      live.delete(payload.id);
      done(payload.code);
    } else {
      early.set(payload.id, payload.code);
      setTimeout(() => early.delete(payload.id), EARLY_KEEP_MS);
    }
  });
}

// 글자 단위로 자른다(UTF-16 단위로 자르면 이모지가 반으로 잘려 깨진 글자가 남고, 그 이름을 주소로 옮기다 오류가 난다).
const clip = (text, max = 40) => { const chars = Array.from(text); return chars.length > max ? `${chars.slice(0, max).join("")}…` : text; };
const two = (n) => String(n).padStart(2, '0');

/** 걸린 시간을 말로: 0.8초, 42초, 5분 12초, 1시간 3분. */
function duration(ms) {
  if (ms < 1000) return `${(ms / 1000).toFixed(1)}초`;
  const total = Math.round(ms / 1000);
  const hours = Math.floor(total / 3600), minutes = Math.floor((total % 3600) / 60), seconds = total % 60;
  if (hours) return `${hours}시간 ${minutes}분`;
  return minutes ? `${minutes}분 ${seconds}초` : `${seconds}초`;
}

/** 경과 시간을 시계 모양으로: 3:24, 1:02:07. */
function clock(ms) {
  const total = Math.max(0, Math.floor(ms / 1000));
  const hours = Math.floor(total / 3600), minutes = Math.floor((total % 3600) / 60), seconds = total % 60;
  return hours ? `${hours}:${two(minutes)}:${two(seconds)}` : `${minutes}:${two(seconds)}`;
}

/**
 * 명령 항목의 화면을 host 안에 만든다.
 * saved: { command(명령 한 줄), start(만들자마자 실행할지) }
 * 명령이 없으면 빈 영역으로 시작한다: 위 칸에 명령을 적거나, 실행할 파일을 끌어다 놓거나 고른다.
 */
export function createRun(item, host, saved = {}, onChange = () => {}) {
  const { invoke, make, setStatus } = api;
  let command = typeof saved.command === 'string' ? saved.command.trim() : '';
  let phase = 'idle';          // idle(아직 실행하지 않음) | starting | running | ok | fail | stopped
  let code = null;             // 종료 코드(모르면 null)
  let pid = null;              // 돌고 있는 프로세스의 번호
  let startedAt = 0, took = 0;
  let stopping = false;        // 사용자가 멈춤을 눌렀다
  let runSeq = 0;              // 실행마다 하나씩 는다(지난 실행의 출력·종료 알림을 가려낸다)
  let queued = 0, paused = false;
  let pending = '', sending = false;
  let disposed = false;
  let clockTimer = 0;

  const button = (label, tip, action) => {
    const b = make('button', '', label);
    b.title = tip;
    b.onclick = action;
    return b;
  };
  // 한 단추가 실행과 멈춤을 번갈아 맡는다. 두 번 누르기의 둘째 누름은 버린다(실행하자마자 멈추거나, 멈추자마자 다시 실행하지 않게).
  const $go = button('▶ 실행', '', (ev) => { if (ev.detail > 1) return; if (busy()) stop(); else start(); });
  $go.classList.add('run-go');
  const $command = make('input', 'run-command');
  Object.assign($command, { value: command, placeholder: '실행할 명령 (예: cargo test)', spellcheck: false, autocomplete: 'off' });
  const $state = make('span', 'run-state');
  const bar = make('div', 'doc-bar');
  bar.append(
    $go, $command, $state,
    button('Claude에 넣기', '명령과 출력 끝부분을 Claude 입력창에 넣기', (ev) => api.toClaude?.(item, report(), ev)),
    button('출력 복사', '', () => {
      const text = term.getSelection() || output(Infinity);
      if (!text) return setStatus('복사할 출력이 없습니다.');
      return invoke('clipboard_write', { text }).then(() => setStatus('출력을 복사했습니다.')).catch((err) => setStatus(String(err)));
    }),
  );
  const $term = make('div', 'term run-term');
  // 명령을 아직 정하지 않은 동안의 빈 영역(출력 화면 위를 덮는다): 실행할 파일을 끌어다 놓거나 고르면 명령을 채워 준다.
  const zone = emptyZone(make, {
    title: '실행할 명령을 위 칸에 입력하고 Enter를 누르세요',
    hint: '스크립트나 실행 파일을 끌어다 놓거나 선택하면 명령을 채워 줍니다. 실행은 ▶ 실행으로 합니다.',
    pick: { label: '실행할 파일 선택…', action: () => pickFile() },
  });
  const $stage = make('div', 'run-stage');
  $stage.append($term, zone.node);
  const box = make('div', 'doc runner'); // `run`은 HTTP 항목의 실행 단추가 쓰는 이름이라 쓰지 않는다.
  box.append(bar, $stage);
  host.append(box);

  const look = api.look();
  const term = new window.Terminal({
    fontFamily: look.termFamily, fontSize: look.termPixels, theme: look.termTheme, minimumContrastRatio: look.contrast,
    cursorBlink: false, scrollback: api.scrollback, allowProposedApi: true, allowTransparency: look.rain, windowsPty: windowsPty(),
  });
  const fitAddon = new window.FitAddon.FitAddon();
  term.loadAddon(fitAddon);
  term.loadAddon(new window.Unicode11Addon.Unicode11Addon());
  term.unicode.activeVersion = '11';
  matchWidths(term); // 글자의 칸 수를 가상 터미널(conhost)과 같게 센다.
  term.open($term);
  steadyComposition(term); // 한글 조합을 타이머 없이 처리한다(term-ime.js).

  const busy = () => phase === 'starting' || phase === 'running';
  const title = () => clip(command) || '명령';

  /** 지금 상태를 말로. `brief`이면 사이드바 줄에 맞게 짧게. */
  function stateText(brief = false) {
    if (phase === 'idle') return brief ? (command ? '아직 실행하지 않음' : '') : (command ? '아직 실행하지 않음' : '명령을 입력하고 Enter');
    if (busy()) {
      const at = new Date(startedAt);
      return brief ? `실행 중 · ${two(at.getHours())}:${two(at.getMinutes())} 시작` : `실행 중 · ${clock(Date.now() - startedAt)}`;
    }
    if (phase === 'ok') return `성공 · ${duration(took)}`;
    if (phase === 'stopped') return `중지됨 · ${duration(took)}`;
    return code == null ? '시작하지 못함' : `실패 · 종료 코드 ${code} · ${duration(took)}`;
  }

  /** 명령을 아직 정하지 않았는지: 한 번도 실행하지 않았고 명령 칸이 비어 있다. */
  const blank = () => phase === 'idle' && !$command.value.trim();

  function refresh() {
    zone.node.hidden = !blank();
    $go.textContent = busy() ? '■ 중지' : phase === 'idle' ? '▶ 실행' : '▶ 다시 실행';
    $go.title = busy() ? '' : 'Ctrl+Enter';
    $go.classList.toggle('stop', busy());
    $command.readOnly = busy();
    $command.title = `폴더: ${item.cwd}`;
    $state.textContent = stateText();
    $state.className = `run-state ${busy() ? 'busy' : phase}`;
    clearInterval(clockTimer);
    clockTimer = busy() ? setInterval(() => { $state.textContent = stateText(); }, 1000) : 0;
  }

  function fit() {
    if (!$term.clientWidth || !$term.clientHeight) return;
    try { fitAddon.fit(); } catch { /* 아직 크기를 잴 수 없는 상태 */ }
  }

  function setPaused(value) {
    paused = value;
    if (pid != null) invoke('session_pause', { id: pid, paused: value }).catch(() => {});
  }

  /** 명령을 실행한다. 돌고 있으면 아무것도 하지 않는다. */
  async function start() {
    const line = $command.value.trim();
    if (busy()) return;
    if (!line) { $command.focus(); return setStatus('실행할 명령을 입력하세요.'); }
    command = line;
    $command.value = line;
    phase = 'starting';
    code = null;
    stopping = false;
    startedAt = Date.now();
    took = 0;
    queued = 0;
    paused = false;
    pending = '';
    const run = ++runSeq;
    // 앞 실행의 출력 가운데 아직 그리지 않은 것이 터미널의 쓰기 대기열에 남아 있을 수 있다(reset은 대기열을 비우지 않는다).
    // 그것까지 다 그린 뒤에 화면을 지워, 앞 실행의 끝부분이 새 실행의 머리말 뒤에 붙지 않게 한다.
    term.write('', () => { if (run === runSeq && !disposed) term.reset(); });
    // 명령에 든 제어 문자가 화면을 건드리지 않게 뺀 뒤 머리말로 적는다.
    term.write(`\x1b[90m${item.cwd}> ${line.replace(/[\x00-\x1f\x7f]/g, ' ')}\x1b[0m\r\n`);
    fit();
    refresh();
    onChange();
    const channel = new api.Channel();
    const flow = receipts(invoke);
    channel.onmessage = (data) => {
      const bytes = data instanceof ArrayBuffer ? new Uint8Array(data) : Uint8Array.from(data);
      flow.got(bytes.length);
      if (run !== runSeq || disposed) return;
      queued += bytes.length;
      term.write(bytes, () => {
        if (run !== runSeq) return; // 앞 실행의 것: 새 실행의 계수를 건드리지 않는다
        queued -= bytes.length;
        if (paused && queued < FLOW_LOW) setPaused(false);
      });
      if (!paused && queued > FLOW_HIGH) setPaused(true);
    };
    let id;
    try {
      id = await invoke('run_start', { cwd: item.cwd, command: line, cols: term.cols, rows: term.rows, onOutput: channel });
      flow.start(id);
    } catch (err) {
      if (run !== runSeq || disposed) return;
      phase = 'fail';
      term.write(`\x1b[31m명령을 시작하지 못했습니다: ${err}\x1b[0m\r\n`);
      refresh();
      onChange();
      return;
    }
    // 띄우는 사이에 항목을 닫았으면 방금 뜬 프로세스를 끝낸다.
    if (disposed || run !== runSeq) { invoke('session_close', { id }).catch(() => {}); return; }
    pid = id;
    phase = 'running';
    drain(); // 띄우는 사이에 모아 둔 입력(터미널이 스스로 보내는 답 포함)을 보낸다.
    const finish = (exit) => onExit(run, exit);
    if (early.has(id)) { const exit = early.get(id); early.delete(id); finish(exit); } else live.set(id, finish);
    if (stopping) invoke('session_close', { id }).catch(() => {}); // 띄우는 사이에 멈춤을 눌렀다.
    refresh();
    onChange();
  }

  /**
   * 그 파일을 실행하는 명령을 명령 칸에 채운다(고른 파일, 빈 영역에 끌어다 놓은 파일). 실행은 사용자가 ▶를 눌러야 한다.
   * 빈칸이나 한글이 든 경로는 PowerShell이 글자가 아니라 실행할 것으로 읽게 `& '경로'`로 적는다.
   */
  function takeFile(target) {
    if (busy()) { setStatus('실행 중에는 명령을 바꿀 수 없습니다.'); return false; }
    const line = /^[\w.:\\/-]+$/.test(target) ? target : `& '${target.replace(/'/g, "''")}'`;
    $command.value = line;
    command = line;
    refresh();
    onChange();
    $go.focus();
    setStatus(`명령을 채웠습니다: ${line}`);
    return true;
  }

  async function pickFile() {
    const chosen = await invoke('run_pick', { start: item.cwd || null }).catch((err) => { setStatus(String(err)); return null; });
    if (chosen && !disposed) takeFile(chosen);
  }

  /** 돌고 있는 명령을 멈춘다(프로세스를 끝낸다). */
  function stop() {
    if (!busy()) return;
    stopping = true;
    if (pid != null) invoke('session_close', { id: pid }).catch(() => {});
    setStatus(`중지하는 중: ${command}`);
  }

  function onExit(run, exit) {
    if (run !== runSeq || disposed) return;
    pid = null;
    pending = '';
    if (stopping) setStatus(`중지했습니다: ${command}`);
    took = Date.now() - startedAt;
    code = exit ?? null;
    phase = stopping ? 'stopped' : exit === 0 ? 'ok' : 'fail';
    const color = phase === 'ok' ? '32' : phase === 'fail' ? '31' : '90';
    // 남은 출력이 다 그려진 뒤에 끝 줄을 적는다.
    setTimeout(() => { if (run === runSeq && !disposed) term.write(`\r\n\x1b[${color}m[${stateText()}]\x1b[0m\r\n`); }, 80);
    refresh();
    onChange();
    if (!stopping) api.finished?.(item, { ok: phase === 'ok', code, took, command, text: stateText() });
  }

  /** 화면에 남아 있는 출력의 끝 `max`줄(빈 끝 줄은 뺀다). */
  function output(max = 80) {
    const buffer = term.buffer.active;
    const lines = [];
    for (let i = 0; i < buffer.length; i += 1) {
      const line = buffer.getLine(i);
      const words = line.translateToString(true);
      // 터미널 너비를 넘어 접힌 줄은 앞 줄에 이어 붙인다(긴 경로나 오류 글이 너비마다 끊겨 넘어가지 않게. 글을 골라 복사할 때와 같다).
      if (line.isWrapped && lines.length) lines[lines.length - 1] += words; else lines.push(words);
    }
    while (lines.length && !lines[lines.length - 1].trim()) lines.pop();
    return (Number.isFinite(max) ? lines.slice(-max) : lines).join('\n');
  }

  /** Claude 세션에 넘길 글: 명령, 폴더, 상태, 출력의 끝부분(고른 글이 있으면 그 글). */
  function report() {
    const picked = term.getSelection().trim();
    const body = picked || output(CLAUDE_LINES);
    return `명령 \`${command || $command.value.trim()}\` (폴더: ${item.cwd}) — ${stateText()}\n${picked ? '선택한 출력' : `출력의 끝부분(${CLAUDE_LINES}줄까지)`}:\n${body || '(출력 없음)'}\n`;
  }

  /**
   * 돌고 있는 명령에 입력을 순서대로 보낸다. 띄우는 중(프로세스 번호를 아직 모를 때)에 들어온 것은 모아 두었다가 보낸다.
   * 가상 터미널은 시작하자마자 커서 위치를 묻고 답이 올 때까지 프로그램을 진행시키지 않는데, 터미널이 스스로 내는 그 답이
   * 번호를 돌려받기 전에 나올 수 있다. 그 답을 버리면 명령이 "실행 중"에서 멈춘다.
   */
  function send(data) {
    if (!busy()) return;
    pending += data;
    drain();
  }

  async function drain() {
    if (sending || pid == null) return;
    sending = true;
    while (pending && pid != null) {
      const chunk = pending;
      pending = '';
      try { await invoke('session_write', { id: pid, data: chunk }); } catch { break; }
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

  term.onData((data) => send(data));
  term.onResize(({ cols, rows }) => { if (pid != null) invoke('session_resize', { id: pid, cols, rows }).catch(() => {}); });
  term.attachCustomKeyEventHandler((ev) => {
    if (ev.type !== 'keydown' || !ev.ctrlKey || ev.altKey) return true;
    const key = ev.key.toLowerCase();
    if (key === 'v') { ev.preventDefault(); paste(); return false; }
    if (key === 'c' && (ev.shiftKey || term.hasSelection())) { ev.preventDefault(); copy(); return false; }
    if (key === 'enter') return false; // Ctrl+Enter는 이 화면의 "실행"이다(아래에서 받는다).
    return true;
  });
  // 오른쪽 클릭: xterm.js에 닿기 전에 받는다. xterm.js는 오른쪽 클릭 때 숨은 입력칸에 고른 글을 채우고 통째로 골라 두는데,
  // 그대로 한글을 치면 조합 자리가 어긋나 첫 글자가 사라진다(세션의 터미널과 같은 문제. main.js의 wireTerminal 참고).
  $term.addEventListener('contextmenu', (ev) => {
    ev.preventDefault();
    ev.stopPropagation();
    term.focus();
    if (term.hasSelection()) copy(); else if (phase === 'running') paste();
    clearHiddenInput(term);
  }, true);
  $command.addEventListener('keydown', (ev) => {
    if (ev.key !== 'Enter') return;
    ev.preventDefault();
    ev.stopPropagation();
    if (busy()) setStatus('실행 중입니다. 먼저 [■ 중지]를 누르세요.'); else start();
  });
  $command.addEventListener('input', () => {
    if (busy()) return;
    command = $command.value.trim();
    zone.node.hidden = !blank(); // 명령을 적기 시작하면 빈 영역을 걷고, 다 지우면 다시 보인다.
    onChange();
  });
  box.addEventListener('keydown', (ev) => {
    if (ev.key === 'Enter' && ev.ctrlKey && !ev.altKey && !ev.shiftKey) {
      ev.preventDefault();
      ev.stopPropagation();
      if (!busy()) start();
    }
  });

  const resize = new ResizeObserver(fit);
  resize.observe($term);
  const relook = () => {
    if (disposed) return;
    const now = api.look();
    Object.assign(term.options, { theme: now.termTheme, fontFamily: now.termFamily, fontSize: now.termPixels, minimumContrastRatio: now.contrast });
    requestAnimationFrame(fit);
  };
  window.addEventListener('cypher-look', relook);

  refresh();
  // 만들자마자 실행하라고 한 항목(saved.start)은 바로 실행한다(화면에 놓여 크기가 잡힌 뒤에).
  const ready = Promise.resolve().then(() => {
    if (saved.start === true && command) requestAnimationFrame(() => { if (!disposed) start(); });
  });

  return {
    ready,
    focus: () => { fit(); if (busy()) term.focus(); else if (command) $go.focus(); else $command.focus(); },
    title,
    /** 명령을 아직 정하지 않았는지(이 창에 끌어다 놓은 파일을 받아 명령으로 채운다). */
    wantsFile: blank,
    takeFile,
    state: () => ({ command }),
    close: () => Promise.resolve(true),
    /**
     * 숨겨졌다 다시 보일 때(또는 배치가 다시 지어질 때) 스크롤 막대를 터미널이 기억하는 자리에 다시 맞춘다.
     * 숨긴 동안 브라우저가 막대를 맨 위로 되돌려 두어, 그대로 두면 휠을 굴릴 때 출력 맨 위로 튄다(세션 터미널과 같은 처리).
     */
    resync: () => {
      if (disposed) return;
      const buffer = term.buffer.active;
      const bar = $term.querySelector('.xterm-viewport');
      if (!bar || buffer.viewportY === 0 || bar.scrollTop > 0) return; // 어긋나지 않았다
      const y = buffer.viewportY;
      term.scrollLines(-1);
      if (y >= buffer.baseY) term.scrollToBottom(); else term.scrollToLine(y);
    },
    dispose: () => {
      disposed = true;
      clearInterval(clockTimer);
      resize.disconnect();
      window.removeEventListener('cypher-look', relook);
      if (pid != null) { live.delete(pid); invoke('session_close', { id: pid }).catch(() => {}); }
      term.dispose();
    },
    /** 명령 한 줄. */
    command: () => command,
    /** idle | starting | running | ok | fail | stopped */
    phase: () => phase,
    exitCode: () => code,
    stateText: () => stateText(),
    /** 사이드바 줄 아래에 보일 글. */
    sub: () => stateText(true),
    /** 닫으면 중지되는 일(없으면 빈 글). */
    work: () => (busy() ? '명령 실행 중' : ''),
    /** 사이드바 줄의 상태(색): 'busy' | 'ok' | 'fail' | ''. */
    tone: () => (busy() ? 'busy' : phase === 'ok' ? 'ok' : phase === 'fail' ? 'fail' : ''),
    output,
    start,
    stop,
  };
}
