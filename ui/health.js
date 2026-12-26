// 헬스체크(L7 체크): 등록한 주소에 1분마다 GET을 보내 정상인지 확인하고, 실패하면 1분마다 알린다.
//
// 사이드바 항목이 아니라 앱 전체의 기능이다(도구 → 헬스체크…). 등록한 것과 마지막 결과는 이 컴퓨터에 기억한다(localStorage).
// 요청은 앱(health.rs)이 보낸다: 리다이렉트는 따라가지 않고, 정상으로 볼 상태 코드(기본 200~299)와 본문에 있어야 할 글(선택)로 판정한다.
// Cypher 창이 여럿이어도 한 번만 확인하게, 마지막으로 확인한 때를 함께 적어 두고 1분이 지났을 때만 확인한다.

const KEY = 'cypher.health';             // { paused, list: [{ id, name, url, expect, contains, timeout, insecure, paused }] }
const STATE_KEY = 'cypher.health.state'; // { ran(마지막으로 모두 확인한 때), results: { [id]: { ok, code, ms, problem, at, since, fails, history } } }
const PERIOD_MS = 60 * 1000;   // 확인 주기
const TICK_MS = 5000;          // 확인할 때가 됐는지 살피는 간격
const WAKE_STEP_MS = 30000;    // 앱이 대신 기다려 주는 한 번의 길이(창이 가려져 있으면 화면의 타이머가 늦어진다)
const SLEPT_MS = 90 * 1000;    // 살피는 간격이 이만큼 벌어졌으면 컴퓨터가 잠들었다 깬 것으로 본다
const SETTLE_MS = 15000;       // 깬 직후에는 네트워크가 돌아올 때까지 잠깐 기다린다(거짓 실패를 줄인다)
const MAX_CHECKS = 30;
const HISTORY = 30;            // 줄마다 보여 주는 지난 결과의 수
const DEFAULT_TIMEOUT = 10;

let api = null; // { invoke, make, openPopup, setStatus, alert({ failing, fresh }), recovered(list), onChange(), wake(ms) → Promise }
let running = false;
let lastTick = Date.now();
let holdUntil = 0;
let ticker = 0;
let waking = false;
let refreshOpen = null; // 열려 있는 관리 창을 다시 그리는 함수

const text = (value, max) => (typeof value === 'string' ? value : '').trim().slice(0, max);

function load() {
  let saved = null;
  try { saved = JSON.parse(localStorage.getItem(KEY) || 'null'); } catch { /* 깨진 기록은 버린다 */ }
  const list = (Array.isArray(saved?.list) ? saved.list : [])
    .filter((entry) => entry && typeof entry.id === 'string' && typeof entry.url === 'string' && entry.url.trim())
    .slice(0, MAX_CHECKS)
    .map((entry) => ({
      id: entry.id,
      name: text(entry.name, 60),
      url: text(entry.url, 2000),
      expect: text(entry.expect, 100),
      contains: text(entry.contains, 200),
      timeout: Number.isFinite(entry.timeout) ? Math.min(60, Math.max(1, Math.round(entry.timeout))) : DEFAULT_TIMEOUT,
      insecure: entry.insecure === true,
      paused: entry.paused === true,
    }));
  return { paused: saved?.paused === true, list };
}

function save(config) {
  try { localStorage.setItem(KEY, JSON.stringify(config)); } catch { /* 저장 공간 문제는 무시 */ }
}

function loadState() {
  let saved = null;
  try { saved = JSON.parse(localStorage.getItem(STATE_KEY) || 'null'); } catch { /* 깨진 기록은 버린다 */ }
  const results = saved && typeof saved.results === 'object' && saved.results ? saved.results : {};
  return { ran: Number.isFinite(saved?.ran) ? saved.ran : 0, results };
}

function saveState(state) {
  try { localStorage.setItem(STATE_KEY, JSON.stringify(state)); } catch { /* 저장 공간 문제는 무시 */ }
}

/** 지금 확인하는 것들(전체 일시중지가 아니고, 그 줄이 일시중지가 아닌 것). */
const activeOf = (config) => (config.paused ? [] : config.list.filter((entry) => !entry.paused));

/** 목록에 보일 이름: 적은 이름, 없으면 주소의 호스트와 경로. */
export function healthLabel(entry) {
  if (entry.name) return entry.name;
  try {
    const url = new URL(entry.url);
    return `${url.host}${url.pathname === '/' ? '' : url.pathname}`;
  } catch { return entry.url; }
}

const two = (n) => String(n).padStart(2, '0');
function clock(at) {
  const d = new Date(at);
  return `${two(d.getHours())}:${two(d.getMinutes())}:${two(d.getSeconds())}`;
}

/** 지난 시간을 말로: "42초", "5분", "1시간 3분", "2일 4시간". */
export function spanText(ms) {
  const total = Math.max(0, Math.round(ms / 1000));
  const days = Math.floor(total / 86400), hours = Math.floor((total % 86400) / 3600), minutes = Math.floor((total % 3600) / 60);
  if (days) return `${days}일${hours ? ` ${hours}시간` : ''}`;
  if (hours) return `${hours}시간${minutes ? ` ${minutes}분` : ''}`;
  if (minutes) return `${minutes}분`;
  return `${total}초`;
}

/** 주소 하나를 확인한다. 요청 자체를 보내지 못한 것도 실패로 돌려준다. */
async function probe(entry) {
  try {
    const result = await api.invoke('health_check', {
      url: entry.url, expect: entry.expect, contains: entry.contains, timeoutSecs: entry.timeout, insecure: entry.insecure,
    });
    return { ok: !!result.ok, code: result.code ?? null, ms: result.ms || 0, problem: result.problem || '' };
  } catch (err) {
    return { ok: false, code: null, ms: 0, problem: String(err) };
  }
}

/** 결과를 기록에 넣는다. 앞선 상태(정상이었는지, 처음인지)를 돌려준다. */
function record(state, entry, result, now) {
  const before = state.results[entry.id];
  const same = before && before.ok === result.ok;
  state.results[entry.id] = {
    ok: result.ok, code: result.code, ms: result.ms, problem: result.problem, at: now,
    since: same && Number.isFinite(before.since) ? before.since : now,
    fails: result.ok ? 0 : (same ? (before.fails || 0) : 0) + 1,
    history: `${typeof before?.history === 'string' ? before.history : ''}${result.ok ? '1' : '0'}`.slice(-HISTORY),
  };
  return { wasOk: before ? before.ok : null, failedFor: before && !before.ok && Number.isFinite(before.since) ? now - before.since : 0 };
}

/** 지금 한 줄씩 확인하고 있는 것(runOne). */
const probing = new Set();
/** 방금(이 안에) 한 줄씩 확인한 것은 전체 확인에서 한 번 거른다. */
const JUST_NOW = 2000;

/** 지금 확인하는 것을 모두 확인하고, 실패한 것과 되살아난 것을 알린다. */
async function runAll() {
  if (running) return;
  const all = activeOf(load());
  if (!all.length) return;
  // 추가하거나 다시 시작한 것은 바로 확인한다(runOne): 때가 겹치면 같은 주소에 거듭 보내지 않는다.
  const { results: last } = loadState();
  const targets = all.filter((entry) => !probing.has(entry.id) && !(Math.abs(Date.now() - (last[entry.id]?.at || 0)) < JUST_NOW));
  running = true;
  try {
    // 확인을 시작한 때를 먼저 적는다: 다른 Cypher 창이 같은 때에 또 확인하지 않게 한다.
    const claim = loadState();
    claim.ran = Date.now();
    saveState(claim);
    const results = await Promise.all(targets.map(probe));
    const now = Date.now();
    // 기다리는 사이 지우거나 일시중지한 것은 기록하지도 알리지도 않는다.
    const config = load();
    const still = new Map(activeOf(config).map((entry) => [entry.id, entry]));
    const state = loadState();
    const failing = [], fresh = [], recovered = [];
    targets.forEach((target, index) => {
      const entry = still.get(target.id);
      if (!entry || entry.url !== target.url) return;
      const result = results[index];
      const { wasOk, failedFor } = record(state, entry, result, now);
      const row = { entry, result: state.results[entry.id] };
      if (!result.ok) {
        failing.push(row);
        if (wasOk !== false) fresh.push(row);
      } else if (wasOk === false) {
        recovered.push({ ...row, failedFor });
      }
    });
    prune(state, config);
    saveState(state);
    changed();
    if (recovered.length) api.recovered?.(recovered);
    if (failing.length) api.alert?.({ failing, fresh });
  } finally {
    running = false;
  }
}

/** 한 줄만 바로 확인한다(추가·고침 직후, [지금 확인], 다시 시작). 알리지는 않는다(창에서 보고 있다). */
async function runOne(id) {
  const entry = load().list.find((other) => other.id === id);
  if (!entry) return;
  probing.add(id);
  const result = await probe(entry).finally(() => probing.delete(id));
  const now = Date.now();
  const again = load().list.find((other) => other.id === id);
  if (!again || again.url !== entry.url) return;
  const state = loadState();
  record(state, again, result, now);
  saveState(state);
  changed();
}

/** 목록에 없는 것의 결과를 치운다. */
function prune(state, config) {
  const ids = new Set(config.list.map((entry) => entry.id));
  for (const id of Object.keys(state.results)) if (!ids.has(id)) delete state.results[id];
}

function changed() {
  api?.onChange?.();
  refreshOpen?.();
}

/** 확인할 때가 됐으면 확인한다. 5초마다, 그리고 앱이 깨워 줄 때 부른다. */
function tick() {
  const now = Date.now();
  if (now - lastTick > SLEPT_MS) holdUntil = now + SETTLE_MS;
  lastTick = now;
  wakeForNext();
  if (running || now < holdUntil) return;
  if (!activeOf(load()).length) return;
  // 시계가 뒤로 고쳐졌으면 지난번 확인이 앞날의 일이 된다: 시계가 따라잡을 때까지 멈추지 않게 다시 확인한다.
  const passed = now - loadState().ran;
  if (passed >= 0 && passed < PERIOD_MS) return;
  runAll();
}

// 창이 가려지거나 내려가 있으면 브라우저가 화면의 타이머를 늦춘다(오래 가려져 있으면 1분에 한 번). 확인이 그만큼 밀리지 않게,
// 다음에 확인할 때까지(길면 30초씩 끊어) 앱이 대신 기다렸다가 알려 주게 한다. 확인하는 것이 없으면 걸어 두지 않는다.
function wakeForNext() {
  if (waking || !api?.wake || !activeOf(load()).length) return;
  waking = true;
  const wait = Math.max(1000, Math.min(WAKE_STEP_MS, loadState().ran + PERIOD_MS - Date.now() + 50));
  Promise.resolve().then(() => api.wake(wait)).then(() => {
    waking = false;
    tick();
  }, () => {
    // 앱이 기다려 주지 못하면 더 청하지 않는다(5초마다 살피는 것으로 족하다).
    waking = false;
    api.wake = null;
  });
}

export function initHealth(given) {
  api = given;
  lastTick = Date.now();
  clearInterval(ticker);
  ticker = setInterval(tick, TICK_MS);
  // 다른 Cypher 창이 목록이나 결과를 바꾸면 이 창의 표시도 따라간다.
  window.addEventListener('storage', (ev) => { if (ev.key === KEY || ev.key === STATE_KEY) changed(); });
  wakeForNext();
  api.onChange?.();
}

/**
 * 사이드바 버튼과 빠른 이동에 보일 요약. count: 등록한 수, active: 지금 확인하는 수, ok·failing: 그 가운데 정상·실패,
 * paused: 전체 일시중지인지, failed: 실패한 것들의 이름과 까닭.
 */
export function healthSummary() {
  const config = load();
  const state = loadState();
  const active = activeOf(config);
  const failed = active.filter((entry) => state.results[entry.id] && !state.results[entry.id].ok)
    .map((entry) => ({ name: healthLabel(entry), problem: state.results[entry.id].problem }));
  const ok = active.filter((entry) => state.results[entry.id]?.ok).length;
  return { count: config.list.length, active: active.length, ok, failing: failed.length, paused: config.paused, failed };
}

/** 전체 일시중지를 켜거나 끈다. */
export function setHealthPaused(on) {
  const config = load();
  config.paused = !!on;
  save(config);
  changed();
  if (!config.paused) { wakeForNext(); tick(); }
}

/** 헬스체크 관리 창: 등록한 것의 상태를 보고, 추가·고침·삭제·일시중지한다. */
export function showHealth() {
  const { make, openPopup, setStatus } = api;
  const $list = make('div', 'health-list');
  const $top = make('div', 'health-top');
  const problem = make('p', 'form-problem', '');
  let editing = null; // 고치는 중인 줄의 id(새로 추가하는 중이면 null)

  const field = (placeholder, title, cls = '') => {
    const input = make('input', `timer-input ${cls}`.trim());
    Object.assign(input, { placeholder, title, spellcheck: false, autocomplete: 'off' });
    return input;
  };
  const $name = field('(선택) 예: 주문 API', '목록에 표시할 이름');
  const $url = field('https://example.com/health', 'GET으로 확인할 주소(http·https)');
  const $expect = field('200-299', '정상으로 판정할 상태 코드. 예: 200 · 200-299 · 200,204 · 200-399\n비우면 200~299. 리다이렉트는 따라가지 않습니다.', 'health-short');
  const $contains = field('(선택) 예: "status":"UP"', '응답 본문에 이 텍스트가 있어야 정상으로 판정합니다(앞부분 1MB만 확인)');
  const $timeout = field(String(DEFAULT_TIMEOUT), '제한 시간(초, 1~60). 넘으면 실패로 판정합니다.', 'health-short');
  const $insecure = make('input');
  $insecure.type = 'checkbox';
  const insecureLabel = make('label', 'timer-sound');
  insecureLabel.append($insecure, ' 인증서 확인 안 함');
  insecureLabel.title = '사설 인증서를 쓰는 https 주소에만 켭니다';
  const $save = make('button', '', '추가');
  const $cancel = make('button', '', '취소');
  $cancel.hidden = true;

  const line = (caption, ...nodes) => {
    const row = make('div', 'timer-line health-line');
    row.append(make('span', '', caption), ...nodes);
    return row;
  };
  const caption = make('div', 'menu-caption', '새로 추가');

  const fill = (entry) => {
    editing = entry ? entry.id : null;
    $name.value = entry?.name || '';
    $url.value = entry?.url || '';
    $expect.value = entry?.expect || '';
    $contains.value = entry?.contains || '';
    $timeout.value = entry && entry.timeout !== DEFAULT_TIMEOUT ? String(entry.timeout) : '';
    $insecure.checked = !!entry?.insecure;
    $save.textContent = entry ? '저장' : '추가';
    $cancel.hidden = !entry;
    caption.textContent = entry ? `편집: ${healthLabel(entry)}` : '새로 추가';
    problem.textContent = '';
  };

  const submit = async () => {
    const url = $url.value.trim();
    const expect = $expect.value.trim();
    const seconds = $timeout.value.trim() ? Number($timeout.value.trim()) : DEFAULT_TIMEOUT;
    if (!Number.isInteger(seconds) || seconds < 1 || seconds > 60) { problem.textContent = '제한 시간은 1~60초로 입력하세요.'; $timeout.focus(); return; }
    try {
      await api.invoke('health_validate', { url, expect });
    } catch (err) {
      problem.textContent = String(err);
      (/상태 코드|범위/.test(String(err)) ? $expect : $url).focus();
      return;
    }
    const config = load();
    const values = { name: text($name.value, 60), url, expect, contains: text($contains.value, 200), timeout: seconds, insecure: $insecure.checked };
    let id = editing;
    if (id) {
      const entry = config.list.find((other) => other.id === id);
      if (!entry) { problem.textContent = '편집하던 헬스체크가 삭제되었습니다.'; fill(null); draw(); return; }
      const moved = entry.url !== url || entry.expect !== expect || entry.contains !== values.contains;
      Object.assign(entry, values);
      save(config);
      if (moved) {
        // 확인하는 것이 달라졌으니 지난 결과는 버린다.
        const state = loadState();
        delete state.results[id];
        saveState(state);
      }
      setStatus(`헬스체크를 수정했습니다: ${healthLabel(entry)}`);
    } else {
      if (config.list.length >= MAX_CHECKS) { problem.textContent = `${MAX_CHECKS}개까지 등록할 수 있습니다.`; return; }
      if (config.list.some((other) => other.url === url)) { problem.textContent = '이미 등록한 주소입니다.'; $url.focus(); return; }
      id = `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 8)}`;
      config.list.push({ id, ...values, paused: false });
      save(config);
      setStatus(`헬스체크를 추가했습니다: ${healthLabel({ ...values })} — 1분마다 확인합니다.`);
    }
    fill(null);
    changed();
    wakeForNext();
    runOne(id); // 바로 한 번 확인해 결과를 보여 준다.
    $url.focus();
  };
  $save.onclick = submit;
  $cancel.onclick = () => { fill(null); $url.focus(); };
  for (const input of [$name, $url, $expect, $contains, $timeout]) {
    input.addEventListener('keydown', (ev) => { if (ev.key === 'Enter' && !ev.isComposing) { ev.preventDefault(); submit(); } });
  }

  const resultText = (entry, result, config, now) => {
    if (config.paused || entry.paused) return '일시 중지';
    if (!result) return '확인 중…';
    const when = `${clock(result.at)} 확인`;
    if (result.ok) return `정상 · HTTP ${result.code} · ${result.ms}ms · ${when}`;
    return `실패: ${result.problem || '알 수 없음'}${now - result.since >= PERIOD_MS ? ` · ${spanText(now - result.since)}째` : ''} · ${when}`;
  };

  const draw = () => {
    const config = load();
    const state = loadState();
    const now = Date.now();
    const pauseAll = make('button', '', config.paused ? '▶ 모두 다시 시작' : '⏸ 모두 일시 중지');
    pauseAll.title = config.paused ? '확인과 알림을 다시 시작합니다' : '모든 확인과 알림을 일시 중지합니다';
    pauseAll.onclick = () => { setHealthPaused(!load().paused); setStatus(load().paused ? '헬스체크를 모두 일시 중지했습니다.' : '헬스체크를 다시 시작했습니다.'); };
    pauseAll.disabled = !config.list.length;
    const summary = healthSummary();
    const head = !config.list.length ? '등록한 헬스체크가 없습니다.'
      : config.paused ? `모두 일시 중지 (${config.list.length}개)`
      : summary.failing ? `실패 ${summary.failing}개 · 확인 중 ${summary.active}개`
      : `정상 ${summary.ok}개${summary.active > summary.ok ? ` · 확인 전 ${summary.active - summary.ok}개` : ''}${config.list.length > summary.active ? ` · 일시 중지 ${config.list.length - summary.active}개` : ''}`;
    $top.replaceChildren(make('span', `health-head${summary.failing && !config.paused ? ' bad' : ''}`, head), pauseAll);

    $list.replaceChildren(...config.list.map((entry) => {
      const result = state.results[entry.id];
      const off = config.paused || entry.paused;
      const tone = off ? 'off' : !result ? 'wait' : result.ok ? 'ok' : 'bad';
      const row = make('div', `row health-row ${tone}`);
      const main = make('div', 'health-main');
      const first = make('div', 'health-first');
      first.append(make('span', 'health-dot', '●'), make('b', '', healthLabel(entry)));
      if (entry.name) first.append(make('span', 'health-url', entry.url));
      const second = make('div', 'health-second', resultText(entry, result, config, now));
      const strip = make('div', 'health-strip');
      for (const mark of (result?.history || '')) strip.append(make('i', mark === '1' ? 'ok' : 'bad'));
      strip.title = `최근 ${Math.min(HISTORY, (result?.history || '').length)}번의 결과(오른쪽이 최근)`;
      main.append(first, second, strip);
      main.title = `${entry.url}\n정상 상태 코드: ${entry.expect || '200-299'}${entry.contains ? `\n본문에 있어야 할 텍스트: ${entry.contains}` : ''}\n제한 시간: ${entry.timeout}초${entry.insecure ? '\n인증서 확인 안 함' : ''}`;

      const buttons = make('div', 'health-buttons');
      const pause = make('button', '', entry.paused ? '▶' : '⏸');
      pause.title = entry.paused ? '다시 시작' : '확인과 알림 일시 중지';
      pause.onclick = () => {
        const fresh = load();
        const target = fresh.list.find((other) => other.id === entry.id);
        if (!target) return draw();
        target.paused = !target.paused;
        save(fresh);
        changed();
        if (!target.paused && !fresh.paused) { wakeForNext(); runOne(target.id); }
      };
      const now1 = make('button', '', '↻');
      now1.title = '지금 확인';
      now1.disabled = off;
      now1.onclick = async () => { now1.disabled = true; await runOne(entry.id); };
      const edit = make('button', '', '✎');
      edit.title = '편집';
      edit.onclick = () => { fill(entry); $url.focus(); };
      const remove = make('button', 'close', '×');
      remove.title = '삭제';
      remove.onclick = () => {
        const fresh = load();
        fresh.list = fresh.list.filter((other) => other.id !== entry.id);
        save(fresh);
        const freshState = loadState();
        prune(freshState, fresh);
        saveState(freshState);
        if (editing === entry.id) fill(null);
        setStatus(`헬스체크를 삭제했습니다: ${healthLabel(entry)}`);
        changed();
      };
      buttons.append(pause, now1, edit, remove);
      row.append(main, buttons);
      return row;
    }));
  };

  const close = openPopup('헬스체크', [
    $top, $list, caption,
    line('주소', $url),
    line('이름', $name),
    line('정상 코드', $expect, make('span', 'health-unit', '제한'), $timeout, make('span', 'health-unit', '초'), insecureLabel),
    line('본문 확인', $contains),
    (() => { const row = make('div', 'health-actions'); row.append($cancel, $save); return row; })(),
    problem,
    make('p', 'note', '1분마다 GET을 보내 확인하고, 실패하면 1분마다 알립니다. 리다이렉트는 따라가지 않습니다. Cypher가 실행 중일 때만 확인합니다.'),
  ]);
  draw();
  refreshOpen = draw;
  const dialog = document.getElementById('popup');
  dialog.classList.add('health-wide');
  // "N분째" 표시가 낡지 않게 가끔 다시 그린다.
  const timer = setInterval(() => { if (!dialog.open || !$list.isConnected) done(); else draw(); }, 20000);
  const done = () => {
    if (refreshOpen === draw) refreshOpen = null;
    clearInterval(timer);
    dialog.removeEventListener('close', done);
    dialog.classList.remove('health-wide');
  };
  dialog.addEventListener('close', done);
  $url.focus();
  return close;
}
