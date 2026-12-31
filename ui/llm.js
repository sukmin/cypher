// 로컬 LLM 항목: 이 PC에서 도는 모델과 대화하며 프로젝트의 파일을 읽고 고치고 명령을 실행한다. 쓰는 방식은 Claude Code를 따른다
// (`/` 명령, `@파일`, `!명령`, Shift+Tab 모드, Esc 중지, 숫자로 허용·거절, ●와 ⎿로 보이는 진행).
//
// - Claude Code와는 상관없는 Cypher의 것이다: claude 프로그램도, 그 설정·로그인·사용량도 쓰지 않는다.
// - 대화를 돌리는 일(모델 서버, 도구, 허용 규칙, 저장)은 앱(llm.rs, llm_agent.rs)이 한다. 이 화면은 보여 주고 묻기만 한다.
// - 모델이 쓴 글은 믿지 않는 글이다: 글자는 이스케이프하고(renderMarkdown), 링크는 사용자가 누를 때만 연다.
// - 모델을 고르고 받는 화면은 llm-models.js.

import { renderMarkdown } from './reader.js';
import { createModels, downloading, initModels, keeps, memory, setKeep } from './llm-models.js';
export { downloading };

let api = null; // { invoke, listen, make, setStatus, showMenu, Channel, finished(item, info) }

export function initLlm(given) {
  api = given;
  initModels(given);
  // 화면을 새로 읽었으면 앞선 화면의 자리를 비운다(되살아나는 항목이 자기 대화에 다시 붙게).
  api.ready = api.invoke('llm_reset').catch(() => {}).then(() => setKeep());
}

const TOOL_NAMES = { list_files: '목록', search: '찾기', read_file: '읽기', edit_file: '수정', write_file: '쓰기', run_command: '실행' };
const MODES = [
  { id: 'ask', name: '편집·실행 전에 묻기', mark: '' },
  { id: 'edit', name: '편집 자동 허용', mark: '⏵⏵ ' },
  { id: 'plan', name: '읽기 전용', mark: '⏸ ' },
];
const COMMANDS = [
  ['/clear', '새 대화 시작'],
  ['/model', '모델 바꾸기, 다운로드'],
  ['/resume', '이전 대화 이어서 하기'],
  ['/compact', '대화를 요약해 컨텍스트 비우기'],
  ['/context', '컨텍스트 사용량 보기'],
  ['/think', '생각 켜기, 끄기'],
  ['/keep', '답변 후에도 모델을 메모리에 유지'],
  ['/copy', '마지막 답변 복사'],
  ['/init', '프로젝트를 살펴보고 AGENTS.md 만들기'],
  ['/help', '사용법'],
];
const INIT_TEXT = '이 프로젝트를 살펴보고 AGENTS.md를 만들어 주세요. 무엇을 하는 프로젝트인지, 폴더 구조, 빌드·시험·실행 명령, 코드를 고칠 때 지킬 점을 짧게 적습니다. 파일에서 확인한 것만 적으세요. AGENTS.md가 이미 있으면 읽고 틀린 것만 고치세요.';
const SHOWN = 200;          // 한 번에 그리는 기록 수
const OUT_LINES = 4;        // 접어 둔 명령 출력에서 보이는 끝줄 수
const DIFF_ROWS = 24;       // 접어 둔 변경에서 보이는 줄 수
const HISTORY_KEY = 'cypher.llm.history';
const KEY_GUARD_MS = 600;   // 물음이 뜬 뒤 이만큼은 답을 받지 않는다(앞의 물음에 답하던 글쇠나 두 번 누르기가 새 물음의 답이 되지 않게)

const count = (n) => Number(n || 0).toLocaleString('ko-KR');
const tokens = (n) => (n >= 1000 ? `${(n / 1000).toFixed(n >= 10000 ? 0 : 1)}K` : String(n || 0));
const composing = (ev) => ev.isComposing || ev.keyCode === 229;
const clip = (text, max) => { const all = Array.from(String(text ?? '')); return all.length > max ? `${all.slice(0, max).join('')}…` : all.join(''); };
const time = (seconds) => (seconds >= 60 ? `${Math.floor(seconds / 60)}분 ${seconds % 60}초` : `${seconds}초`);
let seats = 0;

function loadHistory() {
  try { const list = JSON.parse(localStorage.getItem(HISTORY_KEY) || '[]'); return Array.isArray(list) ? list.filter((text) => typeof text === 'string') : []; } catch { return []; }
}
function remember(text) {
  const list = loadHistory().filter((old) => old !== text);
  if (text.length <= 4000) list.push(text);
  try { localStorage.setItem(HISTORY_KEY, JSON.stringify(list.slice(-50))); } catch { /* 저장 공간이 차면 기억하지 않는다 */ }
}

/**
 * 로컬 LLM 항목의 화면을 host 안에 만든다. saved: { chat(저장된 대화의 번호), draft(쓰다 만 글) }
 */
export function createLlm(item, host, saved = {}, onChange = () => {}) {
  const { invoke, make, setStatus, Channel } = api;
  const seat = `s${Date.now().toString(36)}${++seats}`;
  let shot = null;            // 앱이 알려 준 대화의 상태 { chat, model, model_name, mode, think, title, now, rules … }
  let log = [];               // 그린 기록
  let from = 0;               // 화면에 그리기 시작한 자리
  let running = false, began = 0, statusText = '';
  let live = null;            // 지금 자라는 답 { text, think, node }
  let card = null, cardAt = 0, cardPick = 0;
  let queue = [];             // 일하는 동안 보낸 글
  let detail = false;         // Ctrl+O: 생각과 도구 결과를 모두 펼친다
  let speed = 0;
  let problem = '';           // 대화를 열지 못한 까닭
  let kept = typeof saved.chat === 'string' ? saved.chat : null; // 저장된 대화. 열기 전이거나 열지 못했으면(드라이브가 없음 등) 이 번호를 계속 기억한다
  let pane = 'chat';          // chat, models, chats
  let lastEscape = 0;
  let historyAt = -1, historyDraft = '';
  let files = null, filesAt = 0;
  let menu = [], menuAt = 0;
  let disposed = false, opening = 0;
  let switching = false;      // 다른 대화로 바꾸는 중(그동안 보낸 글은 새 대화가 열릴 때까지 기다린다)

  // ───────── 뼈대 ─────────
  const root = make('div', 'doc llm');
  const $top = make('div', 'llm-top');
  const $new = make('button', '', '새 대화');
  $new.title = '대화를 비우고 새로 시작 (/clear) · 불러온 모델은 메모리에 유지';
  const $memory = make('span', 'llm-memory');
  $memory.append(make('span', 'llm-memory-dot'), make('span', 'llm-memory-text'));
  $top.append($memory, $new);
  const $log = make('div', 'llm-log');
  $log.tabIndex = -1;
  const $work = make('div', 'llm-work');
  const $queue = make('div', 'llm-queue');
  const $ask = make('div', 'llm-ask');
  $ask.tabIndex = 0;
  const $box = make('div', 'llm-box');
  const $sign = make('span', 'llm-sign', '>');
  const $input = make('textarea', 'llm-input');
  Object.assign($input, { rows: 1, spellcheck: false, autocomplete: 'off', placeholder: '요청을 입력하세요. / 명령, @ 파일, ! 직접 실행', value: typeof saved.draft === 'string' ? saved.draft : '' });
  $input.setAttribute('aria-label', '요청');
  $box.append($sign, $input);
  const $menu = make('div', 'llm-menu');
  const $foot = make('div', 'llm-foot');
  const $mode = make('button', 'llm-mode');
  $mode.title = 'Shift+Tab';
  const $info = make('span', 'llm-info');
  const $think = make('button', 'llm-link');
  $think.title = '답변 전에 생각하기';
  const $keep = make('button', 'llm-link');
  $keep.title = '답변 후에도 모델을 메모리에 유지 (/keep)';
  const $model = make('button', 'llm-link');
  $model.title = '모델 바꾸기 (/model)';
  const $context = make('span', 'llm-context');
  $info.append($context, $think, $keep, $model);
  $foot.append($mode, $info);
  const $chat = make('div', 'llm-chat');
  $chat.append($top, $log, $work, $queue, $menu, $ask, $box, $foot);
  const $side = make('div', 'llm-side'); // 모델 목록이나 대화 목록
  for (const node of [$work, $queue, $menu, $ask, $side]) node.hidden = true;
  root.append($chat, $side);
  host.append(root);

  const models = createModels($side, {
    current: () => shot?.model || '',
    use: async (id) => {
      await invoke('llm_choose', { model: id }).catch(() => {});
      if (!shot) { showPane('chat'); return open(null); }
      if (running) return setStatus('답변하는 중에는 모델을 바꿀 수 없습니다.');
      try { apply(await invoke('llm_set', { chat: shot.chat, model: id })); } catch (e) { return setStatus(String(e)); }
      showPane('chat');
      return local(`모델: ${shot.model_name}`);
    },
    close: () => showPane('chat'),
    kept: () => drawFoot(),
  });

  // ───────── 기록 그리기 ─────────

  const atBottom = () => $log.scrollHeight - $log.scrollTop - $log.clientHeight < 40;
  function keepBottom(work) {
    const stick = atBottom();
    work();
    if (stick) $log.scrollTop = $log.scrollHeight;
  }

  /** `⎿`로 시작하는 결과 줄. */
  function under(text, className = '') {
    const line = make('div', `llm-under ${className}`);
    line.append(make('span', 'llm-corner', '⎿'), make('span', 'llm-under-text', text));
    return line;
  }

  function markdown(text) {
    const body = make('div', 'reader-body llm-md');
    body.innerHTML = renderMarkdown(text); // renderMarkdown은 글 속의 HTML을 모두 이스케이프한다.
    return body;
  }

  /** 바뀐 줄들. `max`를 넘으면 접는다. */
  function diffRows(rows, max) {
    const table = make('div', 'llm-diff');
    for (const row of rows.slice(0, max)) {
      const line = make('div', `llm-row ${row.mark === '+' ? 'add' : row.mark === '-' ? 'del' : row.mark === '…' ? 'gap' : ''}`);
      line.append(make('span', 'llm-row-n', row.mark === '…' ? '' : String(row.line)), make('span', 'llm-row-m', row.mark === '…' ? '⋯' : row.mark), make('span', 'llm-row-t', row.text));
      table.append(line);
    }
    if (rows.length > max) table.append(make('div', 'llm-more', `… ${count(rows.length - max)}줄 더 (누르거나 Ctrl+O)`));
    return table;
  }

  function toolNode(entry, live = false) {
    const node = make('div', `llm-entry llm-tool ${live ? 'live' : entry.ok ? 'ok' : 'bad'}`);
    const view = entry.view || {};
    const open = detail || entry.open;
    const head = make('div', 'llm-head');
    head.append(make('span', 'llm-dot', entry.role === 'shell' ? '!' : '●'), make('b', '', entry.role === 'shell' ? '' : TOOL_NAMES[entry.name] || entry.name || '도구'));
    const title = String(view.title || '');
    if (title || entry.role !== 'shell') head.append(make('span', 'llm-target', entry.role === 'shell' ? title : `(${open ? title : clip(title.replace(/\s+/g, ' '), 160)})`));
    node.append(head);
    if (live) return node;
    node.append(under(view.note || (entry.ok ? '완료' : '실패'), entry.ok ? '' : 'bad'));
    if (view.rows?.length) node.append(diffRows(view.rows, open ? Infinity : DIFF_ROWS));
    if (view.out) {
      const isRun = entry.name === 'run_command' || entry.role === 'shell';
      const lines = view.out.replace(/\s+$/, '').split('\n');
      const shownLines = open ? lines : isRun ? lines.slice(-OUT_LINES) : [];
      if (shownLines.length) node.append(make('pre', 'llm-out', shownLines.join('\n')));
      if (shownLines.length < lines.length) node.append(make('div', 'llm-more', `… ${isRun ? '앞의 ' : ''}${count(lines.length - shownLines.length)}줄 (누르거나 Ctrl+O)`));
    }
    node.onclick = (ev) => {
      if (String(getSelection()) || !(ev.target.closest('.llm-more') || ev.target.closest('.llm-head'))) return;
      entry.open = !entry.open;
      node.replaceWith(toolNode(entry));
    };
    return node;
  }

  function thinkNode(entry) {
    const open = detail || entry.openThink;
    const node = make('div', `llm-think${open ? ' open' : ''}`);
    const head = make('div', 'llm-think-head', open ? '∴ 생각' : '∴ 생각함 (누르거나 Ctrl+O)');
    head.onclick = () => { entry.openThink = !entry.openThink; node.replaceWith(thinkNode(entry)); };
    node.append(head);
    if (open) node.append(make('div', 'llm-think-text', entry.think));
    return node;
  }

  function entryNode(entry) {
    if (entry.role === 'tool' || entry.role === 'shell') return toolNode(entry);
    if (entry.role === 'user') {
      const node = make('div', 'llm-entry llm-user');
      node.append(make('span', 'llm-dot', '>'), make('span', 'llm-user-text', entry.text));
      const wrap = make('div', 'llm-group');
      wrap.append(node, ...(entry.files || []).map((name) => under(`읽음 ${name}`)));
      return wrap;
    }
    if (entry.role === 'assistant') {
      const wrap = make('div', 'llm-group');
      if (entry.think) wrap.append(thinkNode(entry));
      if (entry.text) {
        const node = make('div', 'llm-entry llm-answer');
        node.append(make('span', 'llm-dot', '●'), markdown(entry.text));
        wrap.append(node);
      }
      return wrap;
    }
    if (entry.role === 'local') {
      const node = make('div', 'llm-entry llm-local');
      node.append(make('pre', '', entry.text));
      return node;
    }
    return under(entry.text, entry.bad ? 'bad' : 'note');
  }

  /** 맨 위의 소개 상자. */
  function welcome() {
    const box = make('div', 'llm-welcome');
    const head = make('div', 'llm-welcome-head');
    head.append(make('span', 'llm-star', '✻'), make('b', '', '로컬 LLM'), make('span', '', shot?.model_name || ''));
    box.append(head, make('div', '', shot?.cwd || item.cwd));
    if (shot?.rules) box.append(make('div', '', `지침: ${shot.rules}`));
    box.append(make('div', '', '이 PC에서만 실행됩니다. 사용법은 /help'));
    return box;
  }

  function draw() {
    const nodes = [];
    if (problem) {
      const node = make('div', 'llm-problem');
      const again = make('button', '', '새 대화');
      again.onclick = () => { kept = null; open(null); };
      const retry = make('button', '', '다시 시도');
      retry.onclick = () => open(wantedChat);
      node.append(make('div', '', problem), retry, again);
      nodes.push(node);
    } else {
      nodes.push(welcome());
      from = Math.max(0, Math.min(from, log.length));
      if (from > 0) {
        const more = make('button', 'llm-earlier', `이전 기록 ${count(from)}개 더 보기`);
        more.onclick = () => {
          const before = $log.scrollHeight - $log.scrollTop;
          from = Math.max(0, from - SHOWN);
          draw();
          $log.scrollTop = $log.scrollHeight - before;
        };
        nodes.push(more);
      }
      nodes.push(...log.slice(from).map(entryNode));
    }
    $log.replaceChildren(...nodes);
    if (live) { live.node = null; drawLive(); }
  }

  function add(entry) {
    log.push(entry);
    // 오래 쓴 대화가 화면을 무겁게 하지 않게 앞부분은 떼어 낸다.
    if (log.length - from > SHOWN * 2) { from = log.length - SHOWN; keepBottom(draw); return; }
    keepBottom(() => $log.append(entryNode(entry)));
  }

  /** 이 화면에만 보이는 안내(저장하지 않고 모델에게도 보내지 않는다). */
  function local(text) {
    add({ role: 'local', text });
    $log.scrollTop = $log.scrollHeight;
  }

  // 자라는 답: 글이 길어질수록 다시 그리는 데 오래 걸리므로, 걸린 시간의 몇 배씩 쉬어 가며 그린다.
  let liveTimer = 0, liveCost = 0;
  function drawLive() {
    liveTimer = 0;
    if (!live || disposed) return;
    const start = performance.now();
    keepBottom(() => {
      const entry = { role: 'assistant', text: live.text, think: live.think, openThink: live.openThink };
      const node = entryNode(entry);
      const head = node.querySelector('.llm-think-head');
      if (head) {
        if (!live.text) head.textContent = entry.openThink || detail ? '∴ 생각하는 중' : `∴ 생각하는 중 (${count(live.think.length)}자)`;
        head.onclick = () => { live.openThink = !live.openThink; drawLive(); };
      }
      if (live.node?.isConnected) live.node.replaceWith(node); else $log.append(node);
      live.node = node;
    });
    liveCost = performance.now() - start;
  }
  function growLive(news) {
    live ||= { text: '', think: '', node: null };
    live.text += news.text || '';
    live.think += news.think || '';
    liveTimer ||= setTimeout(drawLive, Math.max(80, liveCost * 5));
  }
  function endLive() {
    clearTimeout(liveTimer);
    liveTimer = 0;
    live?.node?.remove();
    live = null;
  }

  // ───────── 진행 줄 ─────────

  let liveTool = null, tick = 0;
  function dropTool() { liveTool?.remove(); liveTool = null; }

  function drawWork() {
    $work.hidden = !running || !!card;
    if (!running) { clearInterval(tick); tick = 0; return; }
    tick ||= setInterval(drawWork, 1000);
    const spent = Math.floor((Date.now() - began) / 1000);
    if (!$work.children.length) $work.append(make('span', 'llm-spin', '✻'), make('span', 'llm-work-text'), make('span', 'llm-work-note'));
    $work.children[1].textContent = `${statusText || '생각하는 중'}…`;
    $work.children[2].textContent = `(${time(spent)} · Esc로 중지)`;
  }

  /** 위쪽 왼편: 모델이 메모리에 있는지. 모델은 앱에 하나만 올라가므로 다른 대화의 모델일 수도 있다. */
  function drawMemory() {
    const { state, model, name } = memory();
    const other = state !== 'off' && !!shot && model !== shot.model;
    $memory.className = `llm-memory ${state}${other ? ' other' : ''}`;
    $memory.children[1].textContent = state === 'on' ? (other ? `다른 모델이 메모리에 있음 (${name})` : '모델이 메모리에 있음')
      : state === 'loading' ? (other ? `다른 모델을 불러오는 중 (${name})` : '모델을 불러오는 중') : '모델이 메모리에 없음';
    $memory.title = state === 'on' ? `${name} · ${keeps() ? '10분 동안 쓰지 않으면 해제' : '답변이 끝나면 해제'}` : state === 'loading' ? name : '요청을 보내면 불러옴';
  }

  function drawFoot() {
    drawMemory();
    const mode = MODES.find((each) => each.id === shot?.mode) || MODES[0];
    $mode.textContent = `${mode.mark}${mode.name}`;
    $mode.className = `llm-mode ${mode.id}`;
    $model.textContent = shot?.model_name || '모델 선택';
    $think.textContent = shot ? `생각 ${shot.think ? '켬' : '끔'}` : '';
    $keep.textContent = `모델 유지 ${keeps() ? '켬' : '끔'}`;
    const used = shot?.now?.used || 0, size = shot?.now?.context || 0;
    const percent = size ? Math.min(100, Math.round((used * 100) / size)) : 0;
    $context.textContent = [used ? `컨텍스트 ${percent}%` : '', speed ? `${Math.round(speed)}토큰/초` : ''].filter(Boolean).join(' · ');
    $context.className = `llm-context${percent >= 90 ? ' danger' : percent >= 80 ? ' warn' : ''}`;
    $context.title = used ? `${count(used)} / ${count(size)}토큰` : '';
    item.model = shot?.model_name || '';
    item.context = used ? percent : null;
  }

  const isShell = (text) => text.startsWith('!');
  /** 기다리던 글에서 다음에 보낼 것을 꺼낸다. 말은 하나로 잇고, 명령(`!`)은 하나씩: 이으면 뒤의 말까지 실행된다. */
  function nextQueued() {
    const count = isShell(queue[0]) ? 1 : queue.findIndex(isShell);
    return queue.splice(0, count < 0 ? queue.length : count).join('\n');
  }
  /** 기다리던 글을 입력 칸에 돌려준다. 말과 명령이 섞였으면 말을 앞에 둔다(그대로 보내도 실행되지 않는다). */
  function takeBack() {
    const list = [...queue, $input.value].filter(Boolean);
    queue = [];
    drawQueue();
    $input.value = list.every(isShell) ? `!${list.map((text) => text.slice(1)).join('\n')}` : [...list.filter((text) => !isShell(text)), ...list.filter(isShell)].join('\n');
    grow();
  }

  function drawQueue() {
    $queue.hidden = !queue.length;
    $queue.replaceChildren(...queue.map((text) => make('div', '', `> ${clip(text.replace(/\s+/g, ' '), 200)}`)));
  }

  // ───────── 허용 묻기 ─────────

  function choices() {
    return [
      ['yes', '예'],
      ...(card.always === 'edit' ? [['always', '예, 이 대화에서는 편집을 묻지 않음 (Shift+Tab)']] : card.always === 'command' ? [['always', '예, 이 대화에서는 같은 명령을 묻지 않음']] : []),
      ['no', '아니요, 다르게 할 일을 입력하겠습니다 (Esc)'],
    ];
  }

  function drawAsk() {
    $ask.hidden = !card;
    $box.hidden = !!card;
    if (!card) return $ask.replaceChildren();
    const titles = { edit_file: '파일 수정', write_file: card.fresh ? '새 파일' : '파일 덮어쓰기', run_command: '명령 실행', read_file: '파일 읽기' };
    const asks = { edit_file: '이 파일을 수정할까요?', write_file: card.fresh ? '이 파일을 만들까요?' : '이 파일을 덮어쓸까요?', run_command: '이 명령을 실행할까요?', read_file: '이 파일을 읽을까요?' };
    const body = make('div', 'llm-ask-body');
    if (card.name === 'run_command') body.append(make('pre', 'llm-command', card.title));
    if (card.rows?.length) body.append(diffRows(card.rows, Infinity));
    const list = make('div', 'llm-choices');
    for (const [index, [choice, text]] of choices().entries()) {
      const line = make('button', `llm-choice${index === cardPick ? ' on' : ''}`);
      line.tabIndex = -1;
      line.append(make('span', 'llm-pick', index === cardPick ? '❯' : ''), make('span', '', `${index + 1}. ${text}`));
      line.onclick = () => answer(choice);
      list.append(line);
    }
    const head = make('div', 'llm-ask-head');
    head.append(make('b', '', titles[card.name] || '도구 사용'), make('span', 'llm-ask-file', card.name === 'run_command' ? '' : card.title));
    $ask.replaceChildren(head, body, ...(card.warn ? [make('div', 'llm-warn', card.warn)] : []), make('div', 'llm-ask-line', asks[card.name] || '허용할까요?'), list);
    return undefined;
  }

  function askCard(next) {
    const mine = root.contains(document.activeElement);
    card = next;
    cardPick = 0;
    cardAt = performance.now();
    item.waiting = 'approval';
    hideMenu();
    keepBottom(() => { drawAsk(); drawWork(); });
    if (mine && pane === 'chat') $ask.focus();
    api.finished(item, { title: '허용을 기다립니다', text: `${TOOL_NAMES[next.name] || '도구'}: ${clip(next.title, 120)}`, asking: true });
    onChange();
  }

  function endCard() {
    if (!card) return;
    const mine = $ask.contains(document.activeElement);
    card = null;
    if (item.waiting === 'approval') item.waiting = '';
    keepBottom(() => { drawAsk(); drawWork(); });
    if (mine) $input.focus();
    onChange();
  }

  async function answer(choice) {
    if (!card || performance.now() - cardAt < KEY_GUARD_MS) return;
    const { id } = card;
    endCard();
    try { await invoke('llm_answer', { chat: shot.chat, id, choice }); } catch (e) { setStatus(String(e)); }
  }

  $ask.addEventListener('keydown', (ev) => {
    if (!card || ev.ctrlKey || ev.altKey) return;
    if (ev.repeat && !ev.key.startsWith('Arrow')) { ev.preventDefault(); ev.stopPropagation(); return; } // 누르고 있는 글쇠는 답이 아니다.
    const list = choices();
    const digit = /^(?:Digit|Numpad)([1-3])$/.exec(ev.code)?.[1];
    if (digit && list[digit - 1]) answer(list[digit - 1][0]);
    else if (ev.key === 'ArrowDown' || ev.key === 'ArrowUp') { cardPick = (cardPick + (ev.key === 'ArrowDown' ? 1 : list.length - 1)) % list.length; drawAsk(); }
    else if (ev.key === 'Enter') answer(list[cardPick][0]);
    else if (ev.key === 'Escape') answer('no');
    else if (ev.key === 'Tab' && ev.shiftKey && card.always === 'edit') answer('always');
    else {
      // 글을 치고 있다: 창이 뜬 것을 모른 채 이어 친 숫자나 Enter가 답이 되지 않게 다시 잠시 받지 않는다.
      if (!['Shift', 'Control', 'Alt', 'Meta', 'Tab'].includes(ev.key)) cardAt = performance.now();
      return;
    }
    ev.preventDefault();
    ev.stopPropagation();
  });

  // ───────── 앱에서 온 소식 ─────────

  function onNews(news) {
    if (disposed) return;
    switch (news.type) {
      case 'begin':
        running = true;
        began = Date.now();
        statusText = '';
        item.workStart = began;
        item.waiting = '';
        drawWork();
        onChange();
        break;
      case 'status': statusText = news.text; drawWork(); break;
      case 'delta': growLive(news); break;
      case 'tool':
        dropTool();
        liveTool = toolNode({ role: 'tool', name: news.name, view: { title: news.title } }, true);
        keepBottom(() => $log.append(liveTool));
        break;
      case 'out':
        if (liveTool) {
          const text = make('pre', 'llm-out', news.text);
          keepBottom(() => { liveTool.querySelector('.llm-out')?.remove(); liveTool.append(text); });
        }
        break;
      case 'entry':
        if (news.entry.role === 'assistant') endLive();
        else dropTool();
        add(news.entry);
        break;
      case 'ask': askCard(news.card); break;
      case 'asked': endCard(); break;
      case 'mode': if (shot) shot.mode = news.mode; drawFoot(); break;
      case 'title': if (shot) shot.title = news.title; onChange(); break;
      case 'meta':
        if (shot) Object.assign(shot.now, { used: news.used, context: news.context });
        if (news.speed != null) speed = news.speed;
        drawFoot();
        onChange();
        break;
      case 'end': finish(news); break;
      default:
    }
  }

  function finish(news) {
    running = false;
    item.workStart = 0;
    item.took = Date.now() - began;
    endLive();
    dropTool();
    endCard();
    drawWork();
    if (queue.length) {
      if (news.ok) { const text = nextQueued(); drawQueue(); send(text); return; }
      takeBack(); // 멈췄거나 실패했으면 보내지 않고 입력 칸에 돌려준다.
    }
    const last = log[log.length - 1];
    api.finished(item, { title: news.ok ? '답변을 마쳤습니다' : '중단되었습니다', text: clip((last?.text || shot?.title || '').replace(/\s+/g, ' '), 160), asking: false, took: item.took });
    onChange();
  }

  // ───────── 대화 열기 ─────────

  function apply(next) {
    shot = next;
    drawFoot();
    $log.querySelector('.llm-welcome')?.replaceWith(welcome()); // 맨 위의 모델 이름도 바뀐 것으로
    onChange();
  }

  let wantedChat = null; // 마지막으로 열려던 대화
  async function open(chat) {
    const turn = ++opening;
    wantedChat = chat;
    problem = '';
    const channel = new Channel();
    channel.onmessage = (news) => { if (turn === opening) onNews(news); };
    let next;
    try {
      await api.ready;
      next = await invoke('llm_open', { chat, cwd: item.cwd, seat, onEvent: channel });
    } catch (e) {
      if (turn !== opening || disposed) return;
      shot = null;
      log = [];
      problem = String(e);
      draw();
      drawFoot();
      return;
    }
    if (turn !== opening || disposed) return;
    kept = null;
    log = next.log;
    from = Math.max(0, log.length - SHOWN);
    endLive();
    dropTool();
    speed = 0;
    running = next.running;
    apply(next);
    if (running) {
      began ||= Date.now();
      statusText = next.now.status;
      item.workStart = began;
      if (next.now.text || next.now.think) live = { text: next.now.text, think: next.now.think, node: null };
    }
    draw();
    drawWork();
    if (next.now.asking) askCard(next.now.asking);
    $log.scrollTop = $log.scrollHeight;
  }

  /** 다른 대화로 바꾼다. 하던 대화는 저장된 채로 닫힌다. */
  async function switchTo(chat) {
    if (running) return setStatus('답변하는 중입니다. Esc로 중지한 뒤에 바꿔 주세요.');
    if (switching) return undefined;
    switching = true;
    const old = shot?.chat;
    showPane('chat');
    opening++; // 닫는 대화의 소식은 더 받지 않는다.
    endCard();
    // 새 대화를 먼저 연다: 열린 대화가 하나도 없으면 모델이 메모리에서 내려간다.
    try { await open(chat); } finally { switching = false; }
    if (queue.length && !disposed) {
      if (shot && !running) { const text = nextQueued(); drawQueue(); send(text); } else if (!shot) takeBack();
    }
    if (old && old !== shot?.chat) await invoke('llm_close', { chat: old, seat }).catch(() => {});
    onChange();
    $input.focus();
    return undefined;
  }

  /** 새 대화를 시작한다. 앞의 대화는 저장되어 있고, 불러온 모델도 메모리에 그대로 있다. */
  async function startNew() {
    if (!log.length && !running && !problem) { $input.focus(); return; } // 이미 새 대화다
    await switchTo(null);
    if (!log.length && !problem) setStatus('새 대화를 시작했습니다. 이전 대화는 /resume으로 다시 열 수 있습니다.');
  }

  function showPane(next) {
    pane = next;
    $chat.hidden = next !== 'chat';
    $side.hidden = next === 'chat';
    if (next === 'models') models.show(); else models.hide();
    if (next === 'chats') showChats();
    if (next === 'chat') { $log.scrollTop = $log.scrollHeight; (card ? $ask : $input).focus(); }
  }

  async function showChats() {
    const list = make('div', 'llm-chats');
    const back = make('button', '', '닫기');
    back.onclick = () => showPane('chat');
    const head = make('div', 'llm-side-head');
    head.append(make('h2', '', '이전 대화'), make('span', 'llm-side-note', item.cwd), back);
    list.tabIndex = 0;
    $side.replaceChildren(head, list);
    let chats = [];
    try { chats = await invoke('llm_chats', { cwd: item.cwd }); } catch (e) { list.textContent = String(e); return; }
    if (pane !== 'chats') return;
    chats = chats.filter((chat) => chat.id !== shot?.chat);
    if (!chats.length) list.append(make('div', 'llm-empty', '이 폴더에서 한 다른 대화가 없습니다.'));
    let at = 0;
    const rows = chats.map((chat, index) => {
      const row = make('div', 'llm-chat-row');
      const remove = make('button', '', '삭제');
      let sure = false;
      remove.onclick = async (ev) => {
        ev.stopPropagation();
        if (!sure) { sure = true; remove.textContent = '정말 삭제'; return; }
        try { await invoke('llm_chat_remove', { chat: chat.id }); row.remove(); } catch (e) { setStatus(String(e)); }
      };
      row.append(make('span', 'llm-chat-title', chat.title || '(제목 없음)'), make('span', 'llm-side-note', `${new Date(chat.updated * 1000).toLocaleString('ko-KR', { dateStyle: 'short', timeStyle: 'short' })} · 요청 ${count(chat.count)}개${chat.open ? ' · 열려 있음' : ''}`), remove);
      row.onclick = () => (chat.open ? setStatus('다른 항목에서 열려 있는 대화입니다.') : switchTo(chat.id));
      row.onmousemove = () => pick(index);
      return row;
    });
    const pick = (index) => { at = index; rows.forEach((row, i) => row.classList.toggle('on', i === at)); };
    list.append(...rows);
    if (rows.length) pick(0);
    list.onkeydown = (ev) => {
      if (ev.key === 'Escape') showPane('chat');
      else if (ev.key === 'ArrowDown' || ev.key === 'ArrowUp') { if (rows.length) { pick((at + (ev.key === 'ArrowDown' ? 1 : rows.length - 1)) % rows.length); rows[at].scrollIntoView({ block: 'nearest' }); } }
      else if (ev.key === 'Enter' && ev.target === list) rows[at]?.click();
      else return;
      ev.preventDefault();
      ev.stopPropagation();
    };
    list.focus();
  }

  // ───────── 보내기 ─────────

  const mentioned = (text) => [...text.matchAll(/(?:^|\s)@(?:"([^"\n]+)"|([^\s"]+))/g)].map((m) => m[1] || m[2].replace(/[,.;:)]+$/, ''));

  async function send(text) {
    if (!shot) return;
    began = Date.now();
    running = true; // 소식이 오기 전에 한 번 더 누른 Enter가 두 번 보내지 않게
    statusText = '';
    drawWork();
    $log.scrollTop = $log.scrollHeight;
    const shell = text.startsWith('!');
    try {
      await (shell ? invoke('llm_shell', { chat: shot.chat, command: text.slice(1).trim() }) : invoke('llm_send', { chat: shot.chat, text, files: mentioned(text) }));
    } catch (e) {
      running = false;
      drawWork();
      local(String(e));
      queue.unshift(text);
      takeBack(); // 보내지 못한 글과 기다리던 글을 입력 칸에 돌려준다.
    }
  }

  async function command(line) {
    const name = line.trim().split(/\s+/)[0].toLowerCase();
    switch (name) {
      case '/clear': case '/new': return startNew();
      case '/model': return showPane('models');
      case '/resume': return showPane('chats');
      case '/compact':
        if (running) return setStatus('답변하는 중입니다.');
        try { await invoke('llm_compact', { chat: shot.chat }); } catch (e) { local(String(e)); }
        return undefined;
      case '/context': {
        const { used, context } = shot.now;
        const cells = 40, full = context ? Math.min(cells, Math.round((used * cells) / context)) : 0;
        return local(`컨텍스트\n${'█'.repeat(full)}${'░'.repeat(cells - full)}  ${tokens(used)} / ${tokens(context)}토큰\n모델: ${shot.model_name}${shot.rules ? `\n지침: ${shot.rules}` : ''}\n\n가득 차면 앞부분을 자동으로 요약합니다.`);
      }
      case '/think': return toggleThink();
      case '/keep':
        await setKeep(!keeps());
        return local(keeps() ? '답변 후에도 모델을 메모리에 유지합니다. 10분 동안 쓰지 않으면 메모리에서 해제합니다.' : '답변할 때만 모델을 메모리에 불러오고, 끝나면 바로 해제합니다.');
      case '/copy': {
        const last = log.findLast((entry) => entry.role === 'assistant' && entry.text);
        if (!last) return setStatus('복사할 답변이 없습니다.');
        try { await invoke('clipboard_write', { text: last.text }); setStatus('마지막 답변을 복사했습니다.'); } catch (e) { setStatus(String(e)); }
        return undefined;
      }
      case '/init': return submit(INIT_TEXT);
      case '/help':
        return local(['명령', ...COMMANDS.map(([key, about]) => `  ${key.padEnd(10)} ${about}`), '', '입력', '  @파일      파일 내용을 함께 보내기', '  !명령      PowerShell 명령을 직접 실행', '', '단축키', '  Enter 보내기 · Shift+Enter 줄 바꿈 · Esc 중지', '  Shift+Tab 모드 바꾸기 · Ctrl+O 생각과 결과 펼치기', '  ↑ ↓ 이전 입력'].join('\n'));
      default: return setStatus(`없는 명령입니다: ${name}`);
    }
  }

  /** 입력 칸의 글(또는 받은 글)을 보낸다. 일하는 중이면 줄을 세운다. */
  function submit(given) {
    const text = (given ?? $input.value).trim();
    if (!text || !shot) return;
    if (given === undefined) {
      remember(text);
      historyAt = -1;
      $input.value = '';
      grow();
      hideMenu();
      onChange();
    }
    if (/^\/[a-z]+(?:\s|$)/i.test(text) && COMMANDS.concat([['/new']]).some(([key]) => key === text.split(/\s+/)[0].toLowerCase())) { command(text); return; }
    if (text === '!') return;
    if (running || switching) { queue.push(text); drawQueue(); return; }
    send(text);
  }

  async function set(change) {
    if (!shot || switching) return;
    const { chat } = shot;
    try {
      const next = await invoke('llm_set', { chat, ...change });
      if (shot?.chat === chat) apply({ ...next, log: [] }); // 그사이 다른 대화로 바꿨으면 그 대화를 덮지 않는다
    } catch (e) { setStatus(String(e)); }
  }
  const nextMode = () => set({ mode: MODES[(MODES.findIndex((mode) => mode.id === shot?.mode) + 1) % MODES.length].id });
  const toggleThink = () => set({ think: !shot?.think });
  const stop = () => { if (shot) { statusText = '중지하는 중'; drawWork(); invoke('llm_stop', { chat: shot.chat }).catch(() => {}); } };

  $new.onclick = () => startNew();
  $mode.onclick = () => { nextMode(); $input.focus(); };
  $think.onclick = () => { toggleThink(); $input.focus(); };
  $keep.onclick = () => { setKeep(!keeps()); $input.focus(); };
  $model.onclick = () => showPane('models');

  // ───────── 입력 칸 ─────────

  function grow() {
    // 화면에 놓이기 전에는 높이를 잴 수 없다(0으로 재면 칸이 사라진다). 그때는 한 줄로 두고, 보이거나 너비가 바뀌면 다시 잰다.
    $input.style.height = '';
    if ($input.scrollHeight > $input.clientHeight) $input.style.height = `${Math.min($input.scrollHeight, 220)}px`;
    const shell = $input.value.startsWith('!');
    $box.classList.toggle('shell', shell);
    $sign.textContent = shell ? '!' : '>';
  }

  const resized = new ResizeObserver(grow);
  resized.observe($chat);

  function hideMenu() { menu = []; $menu.hidden = true; }

  function drawMenu() {
    $menu.hidden = !menu.length;
    $menu.replaceChildren(...menu.map((choice, index) => {
      const row = make('div', `llm-menu-row${index === menuAt ? ' on' : ''}`);
      row.append(make('span', 'llm-menu-name', choice.name), make('span', 'llm-side-note', choice.about || ''));
      row.onmousedown = (ev) => { ev.preventDefault(); menuAt = index; take(); };
      return row;
    }));
  }

  async function projectFiles() {
    if (!files || Date.now() - filesAt > 10000) {
      filesAt = Date.now();
      files = await invoke('code_files', { root: item.cwd }).catch(() => []);
    }
    return files;
  }

  /** 글자가 차례로 들어 있는 경로를 고른다. 파일 이름에 붙어 있는 것이 앞에 온다. */
  function match(list, query) {
    const want = query.toLowerCase().replace(/\\/g, '/');
    const scored = [];
    for (const path of list) {
      const low = path.toLowerCase(), name = low.slice(low.lastIndexOf('/') + 1);
      let score = name.startsWith(want) ? 0 : name.includes(want) ? 1 : low.includes(want) ? 2 : 9;
      if (score === 9) {
        let at = 0;
        for (const c of low) if (c === want[at]) at++;
        if (at < want.length) continue;
        score = 3;
      }
      scored.push([score, path.length, path]);
    }
    return scored.sort((a, b) => a[0] - b[0] || a[1] - b[1]).slice(0, 10).map(([, , path]) => path);
  }

  let menuTurn = 0;
  async function findMenu() {
    const turn = ++menuTurn;
    const before = $input.value.slice(0, $input.selectionStart);
    const slash = /^\/[a-z]*$/i.exec($input.value);
    const at = /(?:^|\s)@([^\s"]*)$/.exec(before);
    let next = [];
    if (slash) next = COMMANDS.filter(([key]) => key.startsWith(slash[0].toLowerCase())).map(([name, about]) => ({ name, about, run: true }));
    else if (at) next = match(await projectFiles(), at[1]).map((name) => ({ name, start: before.length - at[1].length - 1 }));
    if (turn !== menuTurn || disposed) return;
    menu = next;
    menuAt = 0;
    drawMenu();
  }

  /** 고른 것을 넣는다. 명령은 바로 실행한다. */
  function take(run = true) {
    const choice = menu[menuAt];
    if (!choice) return;
    hideMenu();
    if (choice.run) {
      $input.value = choice.name;
      if (run) submit(); else grow();
      return;
    }
    const end = $input.selectionStart;
    const name = /\s/.test(choice.name) ? `@"${choice.name}" ` : `@${choice.name} `;
    $input.setRangeText(name, choice.start, end, 'end');
    grow();
  }

  function recall(step) {
    const list = loadHistory();
    if (step < 0 && queue.length) { // 기다리던 글을 도로 꺼낸다.
      takeBack();
      return;
    }
    if (!list.length) return;
    if (historyAt < 0) { if (step > 0) return; historyDraft = $input.value; historyAt = list.length; }
    historyAt = Math.max(0, historyAt + step);
    if (historyAt >= list.length) { historyAt = -1; $input.value = historyDraft; } else $input.value = list[historyAt];
    grow();
    const end = step < 0 ? 0 : $input.value.length;
    $input.setSelectionRange(end, end);
  }

  $input.addEventListener('input', () => { historyAt = -1; grow(); findMenu(); onChange(); });
  $input.addEventListener('blur', () => setTimeout(() => { if (!root.contains(document.activeElement)) hideMenu(); }, 100));
  $input.addEventListener('keydown', (ev) => {
    if (composing(ev)) return; // 한글을 조합하는 중의 글쇠는 글자 확정이다.
    const { key } = ev;
    if (menu.length && !ev.ctrlKey && !ev.altKey) {
      if (key === 'ArrowDown' || key === 'ArrowUp') { ev.preventDefault(); menuAt = (menuAt + (key === 'ArrowDown' ? 1 : menu.length - 1)) % menu.length; drawMenu(); return; }
      if ((key === 'Enter' && !ev.shiftKey) || (key === 'Tab' && !ev.shiftKey)) { ev.preventDefault(); take(key === 'Enter'); return; }
      if (key === 'Escape') { ev.preventDefault(); ev.stopPropagation(); hideMenu(); return; }
    }
    if (key === 'Enter' && !ev.shiftKey && !ev.ctrlKey && !ev.altKey) {
      ev.preventDefault();
      if (ev.repeat) return;
      // 줄 끝의 \ 뒤에서 누르면 줄을 바꾼다.
      const at = $input.selectionStart;
      if (at === $input.selectionEnd && $input.value[at - 1] === '\\') { $input.setRangeText('\n', at - 1, at, 'end'); grow(); return; }
      submit();
    } else if (key === 'Enter' && ev.ctrlKey) { ev.preventDefault(); $input.setRangeText('\n', $input.selectionStart, $input.selectionEnd, 'end'); grow(); }
    else if (key === 'ArrowUp' && !ev.shiftKey && !ev.ctrlKey && !ev.altKey && !$input.value.slice(0, $input.selectionStart).includes('\n') && ($input.selectionStart === 0 || !$input.value.includes('\n'))) { ev.preventDefault(); recall(-1); }
    else if (key === 'ArrowDown' && historyAt >= 0 && !ev.shiftKey && !ev.ctrlKey && !ev.altKey && !$input.value.slice($input.selectionEnd).includes('\n')) { ev.preventDefault(); recall(1); }
  });
  // 어디에 초점이 있든 듣는 글쇠.
  root.addEventListener('keydown', (ev) => {
    if (composing(ev) || pane !== 'chat') return;
    const low = ev.key.toLowerCase();
    if (ev.key === 'Tab' && ev.shiftKey) nextMode();
    else if (ev.ctrlKey && !ev.shiftKey && !ev.altKey && (low === 'o' || ev.code === 'KeyO')) { detail = !detail; keepBottom(draw); setStatus(detail ? '생각과 결과를 모두 펼쳤습니다.' : '생각과 결과를 접었습니다.'); }
    else if (ev.ctrlKey && !ev.shiftKey && !ev.altKey && ev.code === 'KeyC' && running && !String(getSelection()) && $input.selectionStart === $input.selectionEnd) stop();
    else if (ev.key === 'Escape') {
      if (running) stop();
      else if ($input.value && performance.now() - lastEscape < 700) { remember($input.value.trim()); $input.value = ''; grow(); onChange(); }
      else if ($input.value) setStatus('Esc를 한 번 더 누르면 입력을 지웁니다.');
      lastEscape = performance.now();
    } else return;
    ev.preventDefault();
    ev.stopPropagation();
  });

  $log.addEventListener('click', async (ev) => {
    const copy = ev.target.closest?.('[data-copy]');
    if (copy) {
      try { await invoke('clipboard_write', { text: copy.parentElement.querySelector('pre')?.textContent || '' }); setStatus('복사했습니다.'); } catch (e) { setStatus(String(e)); }
      return;
    }
    const link = ev.target.closest?.('[data-href]');
    if (link) {
      ev.preventDefault();
      // 모델이 적은 주소다: 웹 주소만, 눌렀을 때만 연다(전체 주소는 툴팁에 보인다).
      if (/^https?:\/\//i.test(link.dataset.href)) invoke('link_open', { target: link.dataset.href, cwd: item.cwd, openFile: false, line: null, col: null }).catch((e) => setStatus(String(e)));
      return;
    }
    // 빈 곳을 누르면 바로 칠 수 있게 한다(글을 고르는 중이 아니면).
    if (!String(getSelection()) && !ev.target.closest('button')) (card ? $ask : $input).focus({ preventScroll: true });
  });

  // ───────── 시작 ─────────

  grow();
  drawFoot();
  const ready = open(kept);
  // 쓸 모델이 하나도 없으면 고르는 화면부터 보인다.
  ready.then(() => models.usable()).then((ok) => { if (!ok && !disposed && pane === 'chat' && !log.length) { const mine = root.contains(document.activeElement); showPane('models'); if (!mine) return; $side.querySelector('button')?.focus(); } }).catch(() => {});

  return {
    ready,
    focus() {
      if (item.waiting === 'done') { item.waiting = ''; onChange(); }
      if (pane === 'chat') (card ? $ask : $input).focus({ preventScroll: true }); else $side.querySelector('[tabindex="0"], button')?.focus({ preventScroll: true });
    },
    title: () => shot?.title || '로컬 LLM',
    /** 사이드바의 아랫줄. */
    sub: () => (running ? statusText || '생각하는 중' : ''),
    tone: () => (running ? 'busy' : ''),
    /** 닫으면 중지되는 일(없으면 빈 글). */
    work: () => (running ? (card ? '승인·입력 대기' : '답변하는 중') : ''),
    /** 기억할 것: 대화의 번호와 쓰다 만 글. 대화의 내용은 앱이 따로 저장한다. */
    state: () => ({ chat: kept || (log.length ? shot?.chat : undefined), draft: $input.value.slice(0, 20000) || undefined }),
    insert(text) { if (pane !== 'chat') showPane('chat'); $input.setRangeText(text, $input.selectionStart, $input.selectionEnd, 'end'); grow(); onChange(); if (!card) $input.focus(); },
    model: () => shot?.model_name || '',
    close: () => Promise.resolve(true),
    dispose() {
      disposed = true;
      clearInterval(tick);
      clearTimeout(liveTimer);
      resized.disconnect();
      models.dispose();
      if (shot) invoke('llm_close', { chat: shot.chat, seat }).catch(() => {});
      root.remove();
    },
  };
}
