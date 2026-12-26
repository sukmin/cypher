// TODO 항목(할 일 목록): 워크스페이스(업무)의 체크 목록. 화면에 보이는 항목의 이름은 "TODO"이고, 그 안의 한 줄 한 줄은 "할 일"이라 부른다.
//
// 내용은 Markdown 체크 목록 글이다(다른 곳에서도 그대로 읽힌다). 화면은 그 글을 목록으로 보여 주고,
// 체크·고치기·옮기기는 모두 글의 그 줄을 고치는 일이다. 그래서 같은 워크스페이스의 Claude 세션이 글을 통째로 쓰거나
// (todo_write) 파일을 직접 고쳐도 같은 것을 본다.
//
//   # 결제 개편              ← 제목(사이드바의 이름)
//   ## 설계                  ← 구역
//   - [x] 요구 사항 정리
//   - [ ] 화면 설계
//     - [ ] 결제 수단 고르기  ← 하위 일(두 칸 들여쓰기)
//     > 카드사 답변 대기 중   ← 노트(그 할 일 바로 아래에 더 들여쓴 `> 글` 줄들. 할 일 하나에 노트 하나)
//   그 밖의 줄은 설명으로 보인다.
//
// 노트는 할 일에 달아 두는 글이다(사이드바의 메모 항목과는 다른 것이다). 평소에는 접혀 있고 줄의 [노트]를 누르면 열린다.
// 글의 그 할 일에 딸린 줄이라서, 할 일을 옮기거나 지우면 함께 가고 다른 곳에서도 인용 글로 읽힌다.
//
// 내용은 글 그대로 자동 저장된다(todo.rs).

import { emptyZone } from './empty.js';

let api = null; // { invoke, make, setStatus, showMenu, toClaude(item, text, ev) }

export function initTodo(given) {
  api = given;
}

// ───────────────────────── 글 읽기·고치기 ─────────────────────────

/** 할 일 줄: 들여쓰기, 목록 표시(- * + 1.), 체크 칸([ ] [x], 없어도 된다), 글. */
const TASK = /^(\s*)([-*+]|\d+[.)])\s+(?:\[([ xX])\](?:\s+|$))?(.*)$/;
/** 제목 줄: # 제목, ## 구역 */
// 닫는 `#`는 앞에 빈칸이 있어야 한다(`# C#`의 `#`는 제목의 글자다).
const HEAD = /^(#{1,6})\s+(.*?)(?:\s+#+)?\s*$/;
/** 노트 줄: `> 글`. 할 일 줄 바로 아래에 그 줄보다 더 들여쓴 것만 그 할 일의 노트다(그 밖의 자리에 있으면 설명 줄). */
const MEMO = /^\s*>\s?(.*)$/;
const MAX_UNDO = 100;

/** 들여쓴 너비(빈칸 하나 1, 탭 하나 2). */
function widthOf(line) {
  let width = 0;
  for (const ch of line) {
    if (ch === ' ') width += 1; else if (ch === '\t') width += 2; else break;
  }
  return width;
}

/**
 * 체크 목록 글을 읽는다.
 * → { title, rows: [{ line(0부터), kind: 'task' | 'head' | 'note', depth, done, text, level, n(할 일 번호, 1부터), memo(할 일의 노트 줄들) }], done, total }
 * 빈 줄과 할 일의 노트 줄은 rows에 넣지 않는다(노트는 그 할 일의 `memo`에 담는다).
 */
export function parseTodo(source) {
  const rows = [];
  let title = '', done = 0, total = 0;
  let owner = null, ownerWidth = 0; // 바로 윗줄까지 노트가 이어지고 있는 할 일과 그 줄의 들여쓴 너비
  String(source ?? '').split('\n').forEach((raw, line) => {
    const holder = owner;
    owner = null;
    if (!raw.trim()) return;
    const memo = holder && widthOf(raw) > ownerWidth ? MEMO.exec(raw) : null;
    if (memo) {
      holder.memo.push(memo[1]);
      owner = holder;
      return;
    }
    const head = HEAD.exec(raw);
    if (head) {
      if (!title && head[1].length === 1) title = head[2];
      rows.push({ line, kind: 'head', level: head[1].length, text: head[2], depth: 0 });
      return;
    }
    const task = TASK.exec(raw);
    if (task) {
      const checked = (task[3] || '').toLowerCase() === 'x';
      total += 1;
      if (checked) done += 1;
      owner = { line, kind: 'task', depth: Math.floor(widthOf(raw) / 2), done: checked, text: task[4].trim(), n: total, memo: [] };
      ownerWidth = widthOf(raw);
      rows.push(owner);
      return;
    }
    rows.push({ line, kind: 'note', depth: Math.floor(widthOf(raw) / 2), text: raw.trim() });
  });
  return { title, rows, done, total };
}

/** 그 줄에서 시작하는 덩어리(그 줄과, 더 깊이 들여쓴 바로 아래 줄들)의 끝(그다음 줄 번호). */
function blockEnd(lines, at) {
  const own = widthOf(lines[at]);
  let end = at + 1;
  while (end < lines.length && lines[end].trim() && !HEAD.test(lines[end]) && widthOf(lines[end]) > own) end += 1;
  return end;
}

/** 그 할 일 줄에 딸린 노트 줄들이 끝나는 곳(그다음 줄 번호). 노트가 없으면 바로 다음 줄. */
function memoEnd(lines, at) {
  const own = widthOf(lines[at]);
  let end = at + 1;
  while (end < lines.length && lines[end].trim() && widthOf(lines[end]) > own && MEMO.test(lines[end])) end += 1;
  return end;
}

/** 그 할 일의 노트를 `memo`(여러 줄일 수 있다)로 바꾼 줄들. 빈 글이면 노트를 지운다. */
export function setMemo(lines, at, memo) {
  const lead = `${/^\s*/.exec(lines[at])[0]}  `;
  const body = String(memo ?? '').replace(/\r\n?/g, '\n').replace(/[ \t]+$/gm, '').replace(/^\n+|\n+$/g, '');
  const made = body ? body.split('\n').map((line) => `${lead}> ${line}`.trimEnd()) : [];
  return [...lines.slice(0, at + 1), ...made, ...lines.slice(memoEnd(lines, at))];
}

/** 할 일 줄의 체크와 글을 바꾼 줄. 체크 칸이 없던 줄에는 체크 칸을 붙인다. */
function taskLine(raw, { done, text }) {
  const m = TASK.exec(raw);
  if (!m) return raw;
  const checked = done ?? ((m[3] || '').toLowerCase() === 'x');
  return `${m[1]}${m[2]} [${checked ? 'x' : ' '}] ${text ?? m[4].trim()}`.trimEnd();
}

/** 그 줄의 덩어리를 한 칸 위(-1)나 아래(1)의 같은 깊이 할 일과 바꾼다. → { lines, at(옮긴 뒤의 줄) } 또는 null(옮길 곳이 없다). */
export function moveBlock(lines, at, step) {
  const own = widthOf(lines[at]);
  const end = blockEnd(lines, at);
  if (step < 0) {
    let prev = -1;
    for (let k = at - 1; k >= 0; k -= 1) {
      if (!lines[k].trim() || HEAD.test(lines[k]) || widthOf(lines[k]) < own) break;
      if (widthOf(lines[k]) === own) { if (TASK.test(lines[k])) prev = k; break; }
    }
    if (prev < 0) return null;
    return { lines: [...lines.slice(0, prev), ...lines.slice(at, end), ...lines.slice(prev, at), ...lines.slice(end)], at: prev };
  }
  if (end >= lines.length || !lines[end].trim() || widthOf(lines[end]) !== own || !TASK.test(lines[end])) return null;
  const next = blockEnd(lines, end);
  return { lines: [...lines.slice(0, at), ...lines.slice(end, next), ...lines.slice(at, end), ...lines.slice(next)], at: at + (next - end) };
}

/**
 * 그 줄의 덩어리를 `to` 줄의 앞으로 옮기고 들여쓰기를 `lead`로 맞춘다(끌어다 놓기).
 * → { lines, at(옮긴 뒤의 줄) } 또는 null(자기 덩어리 안으로는 옮기지 못한다).
 */
export function dropBlock(lines, from, to, lead = '') {
  const end = blockEnd(lines, from);
  if (to < 0 || to > lines.length || (to > from && to < end)) return null;
  const own = /^\s*/.exec(lines[from])[0];
  const ownWidth = widthOf(lines[from]);
  // 덩어리의 줄은 모두 첫 줄만큼은 들여쓰여 있다. 빈칸과 탭이 섞여 앞부분이 글자로는 다르면 너비로 맞춘다.
  const block = lines.slice(from, end).map((line) => (line.startsWith(own)
    ? `${lead}${line.slice(own.length)}`
    : `${lead}${' '.repeat(Math.max(0, widthOf(line) - ownWidth))}${line.trimStart()}`));
  const rest = [...lines.slice(0, from), ...lines.slice(end)];
  const at = to <= from ? to : to - (end - from);
  rest.splice(at, 0, ...block);
  return { lines: rest, at };
}

/** 그 줄의 덩어리를 한 단계 들여쓰거나(1) 내어쓴다(-1). → 바뀐 줄들 또는 null. */
export function indentBlock(lines, at, step) {
  const own = widthOf(lines[at]);
  const end = blockEnd(lines, at);
  if (step > 0) {
    // 바로 위에 이 줄을 품을 할 일(같거나 더 깊은 줄)이 있어야 하위 일이 된다.
    // 바로 위가 앞 할 일에 딸린 설명 줄(할 일이 아닌, 더 깊이 들여쓴 줄)이면 그 위의 할 일을 본다.
    let up = at - 1;
    while (up >= 0 && lines[up].trim() && !TASK.test(lines[up]) && widthOf(lines[up]) > own) up -= 1;
    const above = lines[up];
    if (up < 0 || !above.trim() || !TASK.test(above) || widthOf(above) < own) return null;
    return lines.map((line, index) => (index >= at && index < end ? `  ${line}` : line));
  }
  if (!own) return null;
  return lines.map((line, index) => (index >= at && index < end ? line.replace(/^(?: {1,2}|\t)/, '') : line));
}

/**
 * 할 일을 가리키는 말(번호 또는 글)로 그 줄을 찾는다. → { row } 또는 { problem }.
 * 글은 전체가 같은 것을 먼저 찾고, 없으면 그 글이 들어 있는 할 일이 하나뿐일 때 그것을 고른다.
 */
function findTask(tasks, ref) {
  const number = typeof ref === 'number' ? ref : (/^\d+$/.test(String(ref).trim()) ? Number(ref) : null);
  const text = String(ref ?? '').trim();
  if (typeof ref !== 'number' && text) {
    const same = tasks.filter((row) => row.text === text);
    if (same.length === 1) return { row: same[0] };
    if (same.length > 1) return { problem: `"${text}": 같은 글의 할 일이 ${same.length}개입니다(번호로 가리키세요: ${same.map((row) => row.n).join(', ')})` };
    if (number == null) {
      const lower = text.toLowerCase();
      const part = tasks.filter((row) => row.text.toLowerCase().includes(lower));
      if (part.length === 1) return { row: part[0] };
      return { problem: part.length ? `"${text}": 들어맞는 할 일이 ${part.length}개입니다(번호로 가리키세요: ${part.map((row) => row.n).join(', ')})` : `"${text}": 그런 할 일이 없습니다` };
    }
  }
  if (number != null && Number.isInteger(number) && number >= 1 && number <= tasks.length) return { row: tasks[number - 1] };
  return { problem: number != null ? `${number}번: 할 일은 1번부터 ${tasks.length}번까지입니다` : '빈 값은 할 일을 가리키지 못합니다' };
}

// ───────────────────────── 화면 ─────────────────────────

const newId = () => `t${Date.now().toString(36)}${Math.random().toString(36).slice(2, 8)}`;
const SAVE_MS = 500;          // 자동 저장까지 기다리는 시간
const SAVE_RETRY_MS = 5000;   // 자동 저장에 실패했을 때 다시 해 보기까지의 시간
// Claude의 쓰기가 한글 조합이 끝나기를 기다리는 시간. 마지막 글자를 조합한 채 손을 멈추면 끝나지 않는데, 앱은 20초 뒤 Claude에게
// 실패로 답한다. 그보다 먼저 그만둬야 실패로 알려진 쓰기가 뒤늦게 들어가지 않는다.
const WRITE_WAIT_MS = 10000;
/** 텍스트 화면에서 마지막으로 친 뒤 이 시간 안이면 아직 치는 중으로 본다. */
const TYPING_MS = 3000;
/** 그 시간 안에 끝났는지. */
const endsWithin = (work, ms) => Promise.race([work.then(() => true), new Promise((go) => setTimeout(go, ms, false))]);
const DRAG_START = 4;         // 이만큼(px) 움직여야 끌기로 본다(클릭·더블클릭과 가른다)
const DRAG_EDGE = 28;         // 끄는 동안 목록의 위·아래 끝에서 이 안쪽으로 들어오면 목록을 스크롤한다
// 글자 단위로 자른다(UTF-16 단위로 자르면 이모지가 반으로 잘려 깨진 글자가 남는다).
const clip = (text, max = 40) => { const chars = Array.from(text); return chars.length > max ? `${chars.slice(0, max).join('')}…` : text; };

/**
 * TODO 항목의 화면을 host 안에 만든다.
 * saved: { todo(저장 번호), code(글 편집 화면을 열어 두었는지), hide(끝낸 일 숨기기), num(우선순위 번호 보이기), text(처음 넣을 내용) }
 */
export function createTodo(item, host, saved = {}, onChange = () => {}) {
  const { invoke, make, setStatus, showMenu } = api;
  const id = typeof saved.todo === 'string' && /^[a-z0-9]{1,40}$/i.test(saved.todo) ? saved.todo : newId();
  let text = '';               // 지금의 글
  let stored = '';             // 저장소에 실제로 들어 있는 글
  let unread = false;          // 시작할 때 저장소를 읽지 못했다(그동안은 자동 저장하지 않는다)
  let model = parseTodo('');
  let selected = -1;           // 고른 줄(글의 줄 번호)
  let editing = null;          // 고치는 중인 줄 { line, input, fresh(새로 넣은 빈 줄), memo(할 일의 글이 아니라 노트를 고치는 중), touched(칸을 연 뒤 글을 쳤다) }
  let opened = new Set();      // 노트를 열어 둔 할 일의 줄 번호(글이 바뀌면 그 할 일을 따라간다. 다시 시작하면 모두 접힌다)
  let codeShown = saved.code === true;
  let hideDone = saved.hide === true;
  let showNum = saved.num === true; // 할 일 왼쪽에 우선순위 번호(위에서부터 1, 2, 3 …)를 보인다
  let drag = null;             // 이름을 끄는 중 { line, x, y, id, active, from, end, to, lead, mark, … }
  let saveTimer = 0;
  let saveQueue = Promise.resolve();
  let disposed = false;
  const undo = [], redo = [];
  let undoSeq = 0;             // 되돌리기에 적은 횟수(막 넣은 새 줄이 "줄을 넣은 일"과 아직 짝인지 본다. MAX_UNDO로 잘려도 센다)
  let codeUndo = false;        // 텍스트 화면에 들어온(또는 밖에서 바뀐) 뒤 고친 것을 되돌리기에 남겼다(한 번으로 묶는다)
  let codeComposing = false;   // 텍스트 화면에서 한글을 조합하는 중인지
  const afterCompose = [];     // 조합이 끝나기를 기다리는 일(Claude의 체크·덧붙이기, 바뀐 저장소 읽기)
  /** 텍스트 화면에서 조합 중이면 끝날 때까지 기다린다(조합 중에 값을 바꾸면 조합이 깨진다). */
  let typedAt = -TYPING_MS; // 텍스트 화면에 마지막으로 글을 친 때
  const codeIdle = async () => { while (codeComposing && !disposed) await new Promise((go) => afterCompose.push(go)); };
  /** Claude의 덧붙이기·체크가 기다리는 것: 조합이 오래 끝나지 않으면 그만둔다(WRITE_WAIT_MS). */
  const codeIdleSoon = async () => {
    if (!(await endsWithin(codeIdle(), WRITE_WAIT_MS))) throw new Error('사용자가 텍스트 화면에서 글을 치는 중이라 바꾸지 않았습니다. 잠시 뒤에 다시 시도하세요.');
  };

  const button = (label, tip, action) => {
    const b = make('button', '', label);
    b.title = tip;
    b.onclick = action;
    return b;
  };
  const $count = make('span', 'todo-count');
  const $meter = make('span', 'todo-meter');
  const $fill = make('i');
  $meter.append($fill);
  const $title = make('span', 'doc-title');
  const $hide = button('완료한 일 숨기기', '', () => { hideDone = !hideDone; draw(); onChange(); });
  const $num = button('우선순위 번호', '할 일 왼쪽에 우선순위 번호 표시', () => { showNum = !showNum; draw(); onChange(); });
  const $toggle = button('텍스트로 편집', '텍스트 ↔ 목록 (Ctrl+E)', () => showCode(!codeShown));
  const bar = make('div', 'doc-bar');
  bar.append(
    $meter, $count, $title, $num, $hide, $toggle,
    button('Claude에 넣기', '남은 할 일을 Claude 세션 입력창에 넣기', (ev) => {
      const left = model.rows.filter((row) => row.kind === 'task' && !row.done);
      if (!left.length) return setStatus('남은 할 일이 없습니다.');
      return api.toClaude?.(item, `남은 할 일:\n${left.map((row) => `${'  '.repeat(row.depth)}- [ ] ${row.text}`).join('\n')}\n`, ev);
    }),
    button('복사', 'Markdown 텍스트로 복사', () => invoke('clipboard_write', { text }).then(() => setStatus('할 일 목록을 복사했습니다.')).catch((err) => setStatus(String(err)))),
    button('정리', '완료한 일 삭제 · 모두 체크 해제', (ev) => showMenu(ev, [
      { caption: `완료한 일 ${model.done}개 · 남은 일 ${model.total - model.done}개` },
      { label: '완료한 일 삭제', action: () => clearDone() },
      { label: '모두 체크 해제', action: () => checkAll(false) },
      { label: '모두 완료로 표시', action: () => checkAll(true) },
    ])),
  );
  const $list = make('div', 'todo-list');
  $list.tabIndex = 0;
  // 할 일이 하나도 없는 동안의 빈 영역: 맨 아래 칸에 적거나, 체크 목록이 든 파일을 끌어다 놓거나 골라 그 내용으로 채운다.
  // 할 일을 적는 칸은 이 창의 맨 아래에 있다. 빈 영역 가운데의 칸은 파일 경로를 적는 칸이라 헷갈리기 쉬우므로,
  // 어디에 적는지를 제목·단추·아래 칸 바로 위의 안내 줄로 거듭 알려 준다.
  const zone = emptyZone(make, {
    title: '할 일은 이 창 맨 아래 입력란에 입력합니다 ↓',
    hint: '맨 아래 입력란에 할 일을 입력하고 Enter를 누르세요. Claude 세션에 요청하거나, 체크 목록이 든 파일을 끌어다 놓아도 됩니다.',
    pick: { label: '파일에서 가져오기…', tip: '체크 목록이 든 Markdown·텍스트 파일 선택', action: () => pickFile() },
    path: { placeholder: '가져올 파일의 경로를 입력하고 Enter (할 일은 맨 아래 입력란에)', action: (given) => takeFile(given) },
  });
  const $empty = zone.node;
  const $add = make('input', 'todo-add');
  Object.assign($add, { placeholder: '할 일을 입력하고 Enter', spellcheck: false, autocomplete: 'off' });
  // 빈 영역의 첫 단추: 맨 아래 입력 칸으로 간다.
  const $write = make('button', 'todo-write', '할 일 입력 ↓');
  $write.title = '맨 아래 입력란으로 이동';
  $write.onclick = () => $add.focus();
  $empty.querySelector('.empty-actions')?.prepend($write);
  // 할 일이 없는 동안 입력 칸 바로 위에 보이는 안내 줄.
  const $addHint = make('div', 'todo-add-hint', '↓ 여기에 할 일을 입력하고 Enter를 누르세요');
  const $listView = make('div', 'todo-view');
  $listView.append($empty, $list, $addHint, $add);
  const $code = make('textarea', 'todo-code');
  Object.assign($code, { spellcheck: false, autocomplete: 'off' });
  $code.placeholder = '# 제목\n- [ ] 할 일\n  - [ ] 하위 일\n- [x] 완료한 일';
  const box = make('div', 'doc todo');
  box.append(bar, $listView, $code);
  host.append(box);

  const lines = () => text.split('\n');
  const rowAt = (line) => model.rows.find((row) => row.line === line);
  const tasks = () => model.rows.filter((row) => row.kind === 'task');
  const title = () => clip(model.title.trim()) || 'TODO';

  /**
   * 글을 바꾼다. 목록에서 한 일은 되돌리기(Ctrl+Z)에 남긴다.
   * `inPlace`: 줄을 그 자리에서 고친 것이라(체크, 할 일의 글 고치기) 줄 번호가 그대로다. 열어 둔 노트를 다시 찾지 않는다.
   */
  function commit(next, { remember = true, inPlace = false } = {}) {
    if (next === text) return;
    if (remember) keepUndo();
    codeUndo = false; // 이 뒤로 텍스트 화면에서 고치는 것은 따로 되돌린다.
    if (!inPlace) followOpened(text.split('\n'), next.split('\n'));
    text = next;
    model = parseTodo(text);
    if (codeShown && $code.value !== text) {
      // 텍스트 화면에서 치는 중에 밖에서 바뀐 것(Claude의 체크·덧붙이기): 글을 바꿔 넣되 커서와 보던 자리는 그대로 둔다.
      const typing = document.activeElement === $code;
      const from = $code.selectionStart, to = $code.selectionEnd, top = $code.scrollTop;
      $code.value = text;
      if (typing) { $code.setSelectionRange(Math.min(from, text.length), Math.min(to, text.length)); $code.scrollTop = top; }
    }
    draw();
    scheduleSave();
    onChange();
  }

  /** 바꾸기 전의 모습을 되돌리기에 남긴다. */
  function keepUndo() {
    undoSeq += 1;
    undo.push({ text, selected });
    if (undo.length > MAX_UNDO) undo.shift();
    redo.length = 0;
  }

  /**
   * 글이 바뀌면 줄 번호가 달라진다. 노트를 열어 둔 할 일을 새 글에서 찾아 열어 둔 채로 둔다:
   * 글이 같은 할 일 가운데 가장 가까운 줄, 없으면(그 할 일의 글을 고쳤다) 줄 수가 그대로일 때 같은 줄. 찾지 못하면 접는다.
   */
  function followOpened(before, after) {
    if (!opened.size) return;
    const words = (all, at) => {
      const m = all[at] != null && !HEAD.test(all[at]) ? TASK.exec(all[at]) : null;
      return m ? m[4].trim() : null;
    };
    const next = new Set();
    for (const line of opened) {
      const was = words(before, line);
      if (was == null) continue;
      let best = -1;
      for (let at = 0; at < after.length; at += 1) {
        if (words(after, at) === was && !next.has(at) && (best < 0 || Math.abs(at - line) < Math.abs(best - line))) best = at;
      }
      if (best < 0 && after.length === before.length && words(after, line) != null && !next.has(line)) best = line;
      if (best >= 0) next.add(best);
    }
    opened = next;
  }

  function stepUndo(from, to) {
    const last = from.pop();
    if (!last) return;
    cancelEdit();
    to.push({ text, selected });
    selected = last.selected;
    commit(last.text, { remember: false });
  }

  // ── 그리기 ──

  function draw() {
    const { done, total } = model;
    $count.textContent = total ? `${done}/${total} 완료` : '할 일 없음';
    $fill.style.width = total ? `${Math.round((done / total) * 100)}%` : '0';
    $meter.classList.toggle('full', total > 0 && done === total);
    $title.textContent = title();
    $hide.classList.toggle('on', hideDone);
    $hide.hidden = codeShown;
    $num.classList.toggle('on', showNum);
    $num.hidden = codeShown;
    // 목록이 다시 그려지면 끌던 줄의 번호와 요소가 옛것이 된다: 끌기를 그만둔다(끌기를 시작하며 고치던 것을 반영하는 동안은 빼고).
    if (drag && !drag.settling) dropDrag();
    $toggle.classList.toggle('on', codeShown);
    $toggle.textContent = codeShown ? '목록으로' : '텍스트로 편집';
    $listView.hidden = codeShown;
    $code.hidden = !codeShown;
    if (codeShown) return;
    if (editing) return; // 고치는 중에는 입력칸이 사라지지 않게 목록을 그대로 둔다(끝나면 다시 그린다).
    const shown = model.rows.filter((row) => !(hideDone && row.kind === 'task' && row.done));
    $empty.hidden = model.rows.length > 0;
    // 할 일이 없는 동안에는 맨 아래 입력 칸을 눈에 띄게 한다.
    $addHint.hidden = model.rows.length > 0;
    $add.classList.toggle('first', model.rows.length === 0);
    if (selected >= 0 && !shown.some((row) => row.line === selected && row.kind === 'task')) selected = -1;
    $list.style.setProperty('--num-width', `${String(model.total).length}ch`); // 번호의 자릿수만큼 자리를 잡아 줄을 맞춘다.
    $list.replaceChildren(...shown.map(drawRow));
    for (const input of $list.querySelectorAll('.todo-memo-edit')) fitMemo(input);
  }

  /** 노트 칸의 높이를 글의 줄 수에 맞춘다. 화면에 없는 동안에는(잴 수 없다) 줄 수로 어림한 높이 그대로 둔다. */
  function fitMemo(input) {
    input.style.height = 'auto';
    if (input.scrollHeight) input.style.height = `${input.scrollHeight + 2}px`;
  }

  /** 열어 둔 노트: 그 할 일의 줄 안에, 할 일 글 아래에 놓이는 글 칸. 누르면 그 자리에서 고친다. */
  function drawMemo(row) {
    const panel = make('div', 'todo-memo');
    const input = make('textarea', 'todo-memo-edit');
    Object.assign(input, { value: row.memo.join('\n'), spellcheck: false, placeholder: '노트 입력 (Ctrl+Enter: 저장 · Esc: 취소)' });
    input.rows = Math.max(2, row.memo.length);
    input.addEventListener('focus', () => {
      if (editing?.input === input) return;
      if (editing) {
        // 다른 것을 고치던 중에 키보드로 넘어왔다. 그것을 반영하면 목록을 다시 그리므로, 그 뒤에 이 할 일의 노트 칸을 다시 찾는다.
        const at = settleEdit(row.line);
        if (at >= 0) focusMemo(at);
        return;
      }
      editing = { line: row.line, input, fresh: false, memo: true };
      select(row.line, { scroll: false });
    });
    input.addEventListener('input', () => { if (editing?.input === input) editing.touched = true; fitMemo(input); });
    input.addEventListener('keydown', (ev) => {
      ev.stopPropagation(); // 목록의 단축키(Space, Delete …)가 글자 입력을 가로채지 않게 한다.
      if (ev.isComposing || ev.keyCode === 229) return; // 한글을 조합하는 중의 키는 입력기가 쓴다.
      if (ev.key === 'Escape') {
        ev.preventDefault();
        cancelEdit();
        $list.focus({ preventScroll: true });
      } else if ((ev.key === 'Enter' && ev.ctrlKey) || (ev.key === 'Tab' && ev.shiftKey && !ev.ctrlKey && !ev.altKey)) {
        // Ctrl+Enter, Shift+Tab: 저장하고 목록으로 나간다.
        ev.preventDefault();
        finishEdit();
        $list.focus({ preventScroll: true });
      } else if (ev.key === 'Tab' && !ev.ctrlKey && !ev.altKey) {
        ev.preventDefault();
        document.execCommand('insertText', false, '  ');
      }
    });
    input.addEventListener('blur', () => { if (editing?.input === input) finishEdit(); });
    panel.append(input);
    return panel;
  }

  /** 그 할 일의 열린 노트 칸에 초점을 둔다(글 끝에 커서). */
  function focusMemo(line) {
    const input = $list.querySelector(`.todo-row[data-line="${line}"] .todo-memo-edit`);
    if (!input) return;
    input.focus({ preventScroll: true });
    input.setSelectionRange(input.value.length, input.value.length);
    input.scrollIntoView({ block: 'nearest' });
  }

  /** 그 할 일의 노트를 열어 바로 적을 수 있게 한다. */
  function openMemo(line) {
    if (rowAt(line)?.kind !== 'task') return;
    opened.add(line);
    selected = line;
    draw();
    focusMemo(line);
  }

  function closeMemo(line) {
    opened.delete(line);
    selected = line;
    draw();
    $list.focus({ preventScroll: true });
  }

  /** 노트를 열거나 접는다(고치던 것은 먼저 반영해 둔 뒤에 부른다). */
  function toggleMemo(line) {
    if (opened.has(line)) closeMemo(line); else openMemo(line);
  }

  function drawRow(row) {
    if (row.kind === 'head') {
      const head = make('div', `todo-head level-${Math.min(row.level, 3)}`, row.text);
      head.dataset.line = row.line;
      return head;
    }
    if (row.kind === 'note') {
      const note = make('div', 'todo-note', row.text);
      note.style.paddingLeft = `${12 + row.depth * 22}px`;
      note.dataset.line = row.line;
      return note;
    }
    const node = make('div', `todo-row${row.done ? ' done' : ''}${row.line === selected ? ' sel' : ''}`);
    node.dataset.line = row.line;
    node.style.paddingLeft = `${8 + row.depth * 22}px`;
    const check = make('input');
    check.type = 'checkbox';
    check.checked = row.done;
    check.tabIndex = -1;
    check.title = row.done ? '체크 해제 (Space)' : '완료로 체크 (Space)';
    const label = make('span', 'todo-text', row.text || '(빈 할 일)');
    if (!row.text) label.classList.add('blank');
    label.title = '드래그: 순서 바꾸기';
    if (showNum) {
      const num = make('span', 'todo-num', String(row.n));
      num.title = `우선순위 ${row.n}`;
      node.append(num);
    }
    // 노트가 있는 할 일은 [노트]가 늘 보인다(없는 할 일은 다른 버튼처럼 줄에 올렸을 때만).
    const has = row.memo.some((line) => line.trim());
    const shown = opened.has(row.line);
    const memo = make('button', `todo-act memo${has ? ' has' : ''}${shown ? ' on' : ''}`, '노트');
    memo.title = shown ? '노트 닫기 (N)' : has ? '노트 보기 (N)' : '노트 추가 (N)';
    memo.dataset.act = 'memo';
    const give = make('button', 'todo-act', '→ Claude');
    give.title = 'Claude 세션 입력창에 넣기';
    give.dataset.act = 'give';
    const remove = make('button', 'todo-act close', '×');
    remove.title = '삭제 (Delete)';
    remove.dataset.act = 'remove';
    node.append(check, label, memo, give, remove);
    if (shown) node.append(drawMemo(row));
    return node;
  }

  /** 고른 줄이 보이게 하고 표시한다. */
  function select(line, { scroll = true } = {}) {
    selected = line;
    for (const node of $list.querySelectorAll('.todo-row')) node.classList.toggle('sel', Number(node.dataset.line) === line);
    if (scroll) $list.querySelector('.todo-row.sel')?.scrollIntoView({ block: 'nearest' });
  }

  // ── 목록에서 하는 일 ──

  function toggle(line) {
    const row = rowAt(line);
    if (row?.kind !== 'task') return;
    const all = lines();
    all[line] = taskLine(all[line], { done: !row.done });
    selected = line;
    commit(all.join('\n'), { inPlace: true });
  }

  function remove(line) {
    if (rowAt(line)?.kind !== 'task') return;
    const all = lines();
    const end = blockEnd(all, line);
    const order = tasks();
    const index = order.findIndex((row) => row.line === line);
    const after = order.find((row) => row.line >= end), before = order[index - 1];
    all.splice(line, end - line);
    // 지운 자리의 다음 할 일(없으면 앞의 것)을 고른다. 다음 것은 지운 줄 수만큼 위로 올라온다.
    selected = after ? after.line - (end - line) : before ? before.line : -1;
    commit(all.join('\n'));
  }

  function move(line, step) {
    if (rowAt(line)?.kind !== 'task') return;
    const moved = moveBlock(lines(), line, step);
    if (!moved) return;
    selected = moved.at;
    commit(moved.lines.join('\n'));
  }

  function indent(line, step) {
    if (rowAt(line)?.kind !== 'task') return false;
    const moved = indentBlock(lines(), line, step);
    if (!moved) return false;
    selected = line;
    commit(moved.join('\n'));
    return true;
  }

  function checkAll(done) {
    cancelEdit();
    commit(lines().map((raw) => (TASK.test(raw) && !HEAD.test(raw) ? taskLine(raw, { done }) : raw)).join('\n'), { inPlace: true });
  }

  function clearDone() {
    cancelEdit();
    const all = lines();
    const kept = [];
    for (let at = 0; at < all.length;) {
      const m = !HEAD.test(all[at]) && TASK.exec(all[at]);
      if (m && (m[3] || '').toLowerCase() === 'x') at = blockEnd(all, at); // 끝낸 일은 하위 일과 함께 지운다.
      else { kept.push(all[at]); at += 1; }
    }
    if (kept.length === all.length) return setStatus('완료한 일이 없습니다.');
    selected = -1;
    commit(kept.join('\n'));
    return setStatus('완료한 일을 삭제했습니다.');
  }

  /** 목록 끝에 할 일을 더한다. */
  function addLast(words) {
    const body = text.replace(/\n+$/, '');
    commit(`${body}${body ? '\n' : ''}- [ ] ${words}\n`);
    const last = tasks().pop();
    if (last) select(last.line);
  }

  /** 그 줄 아래(하위 일들 다음)에 같은 깊이의 빈 할 일을 넣고 바로 고친다. */
  function insertAfter(line) {
    const all = lines();
    const lead = /^\s*/.exec(all[line])[0];
    const at = blockEnd(all, line);
    all.splice(at, 0, `${lead}- [ ] `);
    // 되돌리면(Ctrl+Z) 넣기 전에 있던 줄이 골라져 있게, 고른 줄은 되돌리기에 적어 둔 뒤에 새 줄로 옮긴다.
    selected = line;
    commit(all.join('\n'));
    edit(at, true);
  }

  // ── 그 자리에서 고치기 ──

  function edit(line, fresh = false) {
    // 고치던 것을 먼저 반영한다. 반영하면 목록을 다시 그리므로, 줄의 요소는 그 뒤에 찾아야 화면에 있는 것을 얻는다.
    finishEdit();
    const row = rowAt(line);
    const node = $list.querySelector(`.todo-row[data-line="${line}"]`);
    if (row?.kind !== 'task' || !node) return;
    const input = make('input', 'todo-edit');
    Object.assign(input, { value: row.text, spellcheck: false, autocomplete: 'off' });
    node.querySelector('.todo-text').replaceWith(input);
    // seq: 막 넣은 새 줄이면 그 줄을 넣은 일이 되돌리기의 맨 위에 있을 때의 횟수(그사이 다른 고침이 끼면 짝이 풀린다).
    editing = { line, input, fresh, seq: undoSeq };
    select(line);
    input.focus();
    input.select();
    input.addEventListener('input', () => { if (editing?.input === input) editing.touched = true; });
    input.addEventListener('keydown', (ev) => {
      ev.stopPropagation(); // 목록의 단축키(Space, Delete …)가 글자 입력을 가로채지 않게 한다.
      if (ev.key === 'Enter') {
        ev.preventDefault();
        const had = input.value.trim();
        const at = finishEdit();
        // 글을 적고 Enter: 그 아래에 다음 할 일을 이어서 적는다. 빈 채로 Enter: 그만 적는다.
        if (had && at >= 0) insertAfter(at); else $list.focus();
      } else if (ev.key === 'Escape') {
        ev.preventDefault();
        cancelEdit();
        $list.focus();
      } else if (ev.key === 'Tab') {
        ev.preventDefault();
        if (!input.value.trim()) {
          // 글이 빈 줄(막 넣은 새 줄 등)은 반영하면 줄째 지워지고 초점도 잃는다. 줄은 그대로 두고 들여쓰기만 바꾼 뒤 이어서 적는다.
          const { line: at, fresh: wasFresh, seq } = editing;
          const paired = wasFresh && seq === undoSeq;
          const moved = indentBlock(lines(), at, ev.shiftKey ? -1 : 1);
          if (!moved) return;
          editing = null;
          selected = at;
          commit(moved.join('\n'), { remember: !paired });
          edit(at, paired);
          return;
        }
        const at = finishEdit();
        if (at >= 0) { indent(at, ev.shiftKey ? -1 : 1); edit(at); }
      }
    });
    input.addEventListener('blur', () => { if (editing?.input === input) finishEdit(); });
  }

  /** 고치던 것을 반영한다. 글을 비웠으면 그 할 일을 지운다. → 그 줄 번호(지웠으면 -1). */
  function finishEdit() {
    if (!editing) return -1;
    if (editing.memo) return finishMemo();
    const { line, input, fresh, seq } = editing;
    // 막 넣은 새 줄이고 그 뒤로 다른 고침(Claude의 체크·덧붙이기)이 끼지 않았으면 "줄을 넣은 일"과 한 번의 되돌리기로 묶는다.
    const paired = fresh && seq === undoSeq;
    editing = null;
    const words = input.value.trim().replace(/\s*\n\s*/g, ' ');
    const all = lines();
    if (rowAt(line)?.kind !== 'task') { draw(); return -1; }
    if (!words) {
      // 새로 넣은 빈 줄은 되돌리기에 남기지 않고 없앤다.
      all.splice(line, blockEnd(all, line) - line);
      const before = tasks().filter((row) => row.line < line).pop();
      selected = before ? before.line : -1;
      if (paired) { undo.pop(); undoSeq -= 1; }
      commit(all.join('\n'), { remember: !paired });
      draw();
      return -1;
    }
    all[line] = taskLine(all[line], { text: words });
    selected = line;
    const next = all.join('\n');
    // 새로 넣은 줄에 글을 적은 것은 "줄을 넣은 일"과 한 번의 되돌리기로 묶는다(빈 줄이 중간 상태로 되살아나지 않게).
    if (next === text) draw(); else commit(next, { remember: !paired, inPlace: true });
    return line;
  }

  /** 고치던 노트를 그 할 일에 적는다. 비웠으면 노트를 지우고 접는다. → 그 줄 번호. */
  function finishMemo() {
    const { line, input } = editing;
    editing = null;
    if (rowAt(line)?.kind !== 'task') { draw(); return -1; }
    if (!input.value.trim()) opened.delete(line);
    selected = line;
    const next = setMemo(lines(), line, input.value).join('\n');
    if (next === text) draw(); else commit(next);
    return line;
  }

  /** 고치던 것을 버린다(새로 넣은 빈 줄이면 그 줄도 없앤다). */
  function cancelEdit() {
    if (!editing) return;
    if (editing.memo) {
      // 적던 노트를 버린다. 노트가 없던 할 일이면(적으려고 막 연 것) 다시 접는다.
      const { line } = editing;
      editing = null;
      if (!rowAt(line)?.memo.some((words) => words.trim())) opened.delete(line);
      draw();
      return;
    }
    const { input, fresh } = editing;
    if (fresh) { input.value = ''; finishEdit(); return; }
    editing = null;
    draw();
  }

  /**
   * 고치던 것이 있으면 반영하고, 그 바람에 줄 번호가 달라졌으면 `line`(눌린 줄)을 맞춘다.
   * 고치던 줄을 비워 지우면 그 할 일과 하위 줄들이 함께 사라지고 아래 줄들의 번호가 당겨진다. → 눌린 줄이 사라졌으면 -1.
   * 노트를 고치던 중이었으면 노트의 줄 수가 달라진 만큼 그 할 일 아래 줄들의 번호가 밀리거나 당겨진다.
   */
  function settleEdit(line) {
    if (!editing) return line;
    const edited = editing.line, before = lines().length, memo = editing.memo;
    finishEdit();
    const removed = before - lines().length;
    $list.focus({ preventScroll: true });
    if (!removed) return line;
    if (memo) return line > edited ? line - removed : line;
    if (line < edited) return line;
    return line < edited + removed ? -1 : line - removed;
  }

  // ── 마우스·키보드 ──

  // 고치는 중에 목록의 다른 곳을 누르면 입력칸이 초점을 잃으면서 목록을 다시 그리는데, 누름과 뗌 사이에 줄이 새것으로
  // 바뀌면 그 클릭이 사라진다. 그래서 누를 때는 초점을 그대로 두고, 클릭을 처리할 때 고치던 것을 먼저 반영한다.
  $list.addEventListener('mousedown', (ev) => {
    if (editing && ev.target !== editing.input) ev.preventDefault();
  });
  $list.addEventListener('click', (ev) => {
    const node = ev.target.closest('.todo-row');
    if (editing && ev.target === editing.input) return undefined; // 고치는 칸 안을 눌렀다.
    // 고치던 것을 반영하면 비운 노트는 접힌다. [노트]를 눌러 접으려던 것이 다시 열리지 않게, 반영하기 전에 열려 있었는지 봐 둔다.
    const wasOpen = !!node && opened.has(Number(node.dataset.line));
    const line = settleEdit(node ? Number(node.dataset.line) : -1);
    if (line < 0 || rowAt(line)?.kind !== 'task') return undefined;
    // 노트 칸을 눌렀는데 초점이 가지 않았다(다른 것을 고치던 중이라 위에서 초점을 그대로 두었다): 그 노트를 고친다.
    if (ev.target.closest('.todo-memo')) { if (!editing) focusMemo(line); return undefined; }
    // 체크 칸·× 단추는 누르면 초점을 받는데, 목록을 다시 그리면 그 요소가 사라져 초점이 문서로 빠진다
    // (바로 누른 Ctrl+Z·방향키가 듣지 않는다). 목록으로 초점을 되돌린다.
    const back = () => { $list.focus({ preventScroll: true }); return undefined; };
    if (ev.target.matches('input[type="checkbox"]')) { ev.preventDefault(); toggle(line); return back(); }
    const act = ev.target.closest('[data-act]')?.dataset.act;
    if (act === 'remove') { remove(line); return back(); }
    if (act === 'memo') { if (wasOpen) closeMemo(line); else openMemo(line); return undefined; }
    if (act === 'give') return api.toClaude?.(item, `${rowAt(line)?.text || ''} `, ev);
    return select(line, { scroll: false });
  });
  $list.addEventListener('dblclick', (ev) => {
    const node = ev.target.closest('.todo-row');
    if (node && !ev.target.closest('input, button, .todo-memo')) edit(Number(node.dataset.line));
  });
  $list.addEventListener('contextmenu', (ev) => {
    const node = ev.target.closest('.todo-row');
    if (!node || ev.target.closest('.todo-memo')) return; // 노트 칸에서는 글 칸의 메뉴(복사·붙여넣기)를 그대로 둔다.
    ev.preventDefault();
    // 고치는 중에는 입력칸이 초점을 잃지 않아(위의 mousedown) 고치던 것이 그대로 남아 있다. 먼저 반영하지 않으면
    // 메뉴의 지우기·옮기기가 줄 번호를 바꾼 뒤에, 고치던 글이 옛 줄 번호의 엉뚱한 할 일을 덮어쓴다.
    const line = settleEdit(Number(node.dataset.line));
    const row = rowAt(line);
    if (row?.kind !== 'task') return;
    select(line, { scroll: false });
    showMenu(ev, [
      { label: row.done ? '체크 해제  (Space)' : '완료로 체크  (Space)', action: () => toggle(line) },
      { label: '편집  (Enter, F2)', action: () => edit(line) },
      { label: `${opened.has(line) ? '노트 닫기' : row.memo.some((words) => words.trim()) ? '노트 보기' : '노트 추가'}  (N)`, action: () => toggleMemo(line) },
      { label: '아래에 할 일 추가  (Ctrl+Enter)', action: () => insertAfter(line) },
      { label: '들여쓰기  (Tab)', action: () => indent(line, 1) },
      { label: '내어쓰기  (Shift+Tab)', action: () => indent(line, -1) },
      { label: '위로 옮기기  (Alt+↑)', action: () => move(line, -1) },
      { label: '아래로 옮기기  (Alt+↓)', action: () => move(line, 1) },
      { label: 'Claude 세션 입력창에 넣기', action: () => api.toClaude?.(item, `${row.text} `, ev) },
      { label: '삭제  (Delete)', action: () => remove(line) },
    ]);
  });
  $list.addEventListener('keydown', (ev) => {
    const key = ev.key;
    const order = tasks().filter((row) => !(hideDone && row.done));
    const at = order.findIndex((row) => row.line === selected);
    let handled = true;
    if (ev.ctrlKey && !ev.altKey && key.toLowerCase() === 'z') stepUndo(ev.shiftKey ? redo : undo, ev.shiftKey ? undo : redo);
    else if (ev.ctrlKey && !ev.altKey && key.toLowerCase() === 'y') stepUndo(redo, undo);
    else if (key === 'ArrowDown' && !ev.altKey) { if (order.length) select(order[Math.min(order.length - 1, at + 1)].line); }
    else if (key === 'ArrowUp' && !ev.altKey) { if (order.length) select(order[Math.max(0, at < 0 ? 0 : at - 1)].line); }
    else if (key === 'Home') { if (order.length) select(order[0].line); }
    else if (key === 'End') { if (order.length) select(order[order.length - 1].line); }
    else if (at < 0) handled = false;
    else if (key === ' ') toggle(selected);
    else if (key === 'Enter' && ev.ctrlKey) insertAfter(selected);
    else if (key === 'Enter' || key === 'F2') edit(selected);
    // 글자 키는 자리로 본다(한글 입력 상태에서도 듣게).
    else if (ev.code === 'KeyN' && !ev.ctrlKey && !ev.altKey && !ev.metaKey && !ev.shiftKey) toggleMemo(selected);
    else if (key === 'Delete') remove(selected);
    else if (key === 'ArrowUp' && ev.altKey) move(selected, -1);
    else if (key === 'ArrowDown' && ev.altKey) move(selected, 1);
    else if (key === 'Tab' && !ev.ctrlKey) indent(selected, ev.shiftKey ? -1 : 1);
    else handled = false;
    if (handled) { ev.preventDefault(); ev.stopPropagation(); }
  });
  // ── 끌어다 놓아 순서 바꾸기 ──
  //
  // 할 일의 이름(또는 우선순위 번호)을 끌어 다른 줄의 위·아래에 놓으면 그 할 일이 하위 줄들과 함께 그 자리로 간다.
  // 놓는 자리의 줄과 같은 깊이가 된다(구역 제목의 위·아래에 놓으면 맨 바깥 깊이). 글의 줄을 옮기는 일이라 되돌리기에 남는다.
  // 포인터 사건으로 직접 다룬다(끌어다 놓기 사건은 파일을 받는 데 쓰인다).

  $list.addEventListener('pointerdown', (ev) => {
    if (drag) stopDrag();
    if (ev.button !== 0) return;
    const node = ev.target.closest('.todo-text, .todo-num')?.closest('.todo-row');
    if (!node) return;
    drag = { line: Number(node.dataset.line), x: ev.clientX, y: ev.clientY, id: ev.pointerId, active: false, to: -1 };
    window.addEventListener('pointermove', onDragMove);
    window.addEventListener('pointerup', onDragUp);
    window.addEventListener('pointercancel', stopDrag);
    window.addEventListener('blur', stopDrag);
    window.addEventListener('keydown', onDragKey, true);
  });

  function onDragMove(ev) {
    if (!drag || drag.dead || ev.pointerId !== drag.id) return;
    if (!drag.active) {
      if (Math.hypot(ev.clientX - drag.x, ev.clientY - drag.y) < DRAG_START) return;
      if (!startDrag()) { stopDrag(); return; }
    }
    drag.y = ev.clientY;
    markDrop();
  }

  /** 끌기를 시작한다: 고치던 것을 먼저 반영하고, 끄는 덩어리(그 할 일과 하위 줄들)를 흐리게 보인다. */
  function startDrag() {
    drag.settling = true;
    const line = settleEdit(drag.line);
    drag.settling = false;
    if (line < 0 || rowAt(line)?.kind !== 'task') return false;
    Object.assign(drag, { active: true, from: line, end: blockEnd(lines(), line) });
    select(line, { scroll: false });
    $list.classList.add('dragging');
    for (const node of $list.children) {
      const at = Number(node.dataset.line);
      node.classList.toggle('drag', at >= drag.from && at < drag.end);
    }
    try { $list.setPointerCapture(drag.id); } catch { /* 그사이에 뗀 포인터 */ }
    drag.timer = setInterval(scrollDrag, 30);
    return true;
  }

  /** 포인터에 가장 가까운 줄(할 일·구역 제목)과 그 위·아래 가운데 어느 쪽인지. 끄는 덩어리 위에 있으면 null. */
  function dropTarget(y) {
    let best = null, gap = Infinity;
    for (const node of $list.children) {
      const row = rowAt(Number(node.dataset.line));
      if (!row) continue;
      const own = row.line >= drag.from && row.line < drag.end;
      if (!own && row.kind === 'note') continue; // 설명 줄에는 놓지 않는다(가까운 할 일·구역 제목을 본다).
      const rect = node.getBoundingClientRect();
      const far = y < rect.top ? rect.top - y : y > rect.bottom ? y - rect.bottom : 0;
      if (far < gap) { gap = far; best = { node, row, own, below: y > (rect.top + rect.bottom) / 2 }; }
    }
    return best && !best.own ? best : null;
  }

  function clearDrop() {
    if (!drag?.mark) return;
    drag.mark.classList.remove('drop-above', 'drop-below');
    drag.mark.style.removeProperty('--drop-left');
    drag.mark = null;
  }

  /** 지금 포인터 자리에 놓으면 갈 곳(글의 줄 `to`, 들여쓰기 `lead`)을 정하고 그 자리에 줄을 그어 보인다. */
  function markDrop() {
    clearDrop();
    drag.to = -1;
    const found = dropTarget(drag.y);
    if (!found) return;
    const all = lines();
    const { row } = found;
    // 글의 맨 처음에 있는 제목(# 제목)의 위에는 놓지 않는다(할 일이 제목보다 앞에 가지 않게): 제목의 아래로 본다.
    const below = found.below || (row.kind === 'head' && row.level === 1 && row === model.rows[0]);
    let to = row.line, lead = '', left = 4, mark = found.node;
    if (row.kind === 'task') {
      lead = /^\s*/.exec(all[row.line])[0];
      left = 8 + row.depth * 22;
      if (below) {
        // 아래에 놓으면 그 할 일의 하위 줄들 다음으로 간다. 표시도 그 덩어리의 (보이는) 마지막 줄 아래에 긋는다.
        to = blockEnd(all, row.line);
        for (const node of $list.children) {
          const at = Number(node.dataset.line);
          if (at >= row.line && at < to) mark = node;
        }
      }
    } else if (below) {
      // 구역 제목의 아래: 그 구역의 첫 줄 앞(제목과의 사이에 빈 줄이 있으면 그 뒤). 빈 구역이면 제목 바로 다음 줄.
      to = row.line + 1;
      let next = to;
      while (next < all.length && !all[next].trim()) next += 1;
      if (next < all.length && !HEAD.test(all[next])) to = next;
    } else {
      // 구역 제목의 위: 앞 구역의 끝(제목 앞의 빈 줄들보다 앞).
      while (to > 0 && !all[to - 1].trim()) to -= 1;
    }
    if (to > drag.from && to < drag.end) return;
    Object.assign(drag, { to, lead, mark });
    mark.classList.add(below ? 'drop-below' : 'drop-above');
    mark.style.setProperty('--drop-left', `${left}px`);
  }

  /** 끄는 동안 포인터가 목록의 위·아래 끝에 있으면 목록을 스크롤한다. */
  function scrollDrag() {
    if (!drag?.active || drag.dead) return;
    const rect = $list.getBoundingClientRect();
    const step = drag.y < rect.top + DRAG_EDGE ? -10 : drag.y > rect.bottom - DRAG_EDGE ? 10 : 0;
    if (!step) return;
    const before = $list.scrollTop;
    $list.scrollTop += step;
    if ($list.scrollTop !== before) markDrop();
  }
  // 끄는 중에 휠 등으로 목록이 스크롤되면 포인터 아래의 줄이 달라진다: 놓일 자리를 다시 정한다.
  $list.addEventListener('scroll', () => { if (drag?.active && !drag.dead) markDrop(); });

  function onDragUp(ev) {
    if (!drag || ev.pointerId !== drag.id) return;
    const { active, dead, from, to, lead } = drag;
    stopDrag();
    if (!active) return; // 움직이지 않고 뗐다: 클릭·더블클릭이 할 일을 한다.
    swallowClick();
    if (dead || disposed || to < 0) return;
    const moved = dropBlock(lines(), from, to, lead);
    if (!moved) return;
    selected = moved.at;
    commit(moved.lines.join('\n'));
    $list.querySelector('.todo-row.sel')?.scrollIntoView({ block: 'nearest' });
  }

  function onDragKey(ev) {
    if (ev.key !== 'Escape' || !drag?.active || drag.dead) return;
    ev.preventDefault();
    ev.stopPropagation();
    dropDrag();
  }

  /**
   * 끌기를 그만둔다(Esc, 끄는 중에 목록이 다시 그려짐). 끌던 중이었으면 단추를 뗄 때까지는 기억해 두었다가,
   * 뗄 때 따라오는 클릭을 삼킨다(그 클릭이 엉뚱한 줄을 고르지 않게).
   */
  function dropDrag() {
    if (!drag) return;
    if (!drag.active) { stopDrag(); return; }
    clearInterval(drag.timer);
    clearDrop();
    unmarkDrag();
    drag.dead = true;
  }

  function unmarkDrag() {
    $list.classList.remove('dragging');
    for (const node of $list.querySelectorAll('.drag')) node.classList.remove('drag');
  }

  function stopDrag() {
    if (!drag) return;
    clearInterval(drag.timer);
    clearDrop();
    unmarkDrag();
    if (drag.active) { try { $list.releasePointerCapture(drag.id); } catch { /* 이미 풀렸다 */ } }
    drag = null;
    window.removeEventListener('pointermove', onDragMove);
    window.removeEventListener('pointerup', onDragUp);
    window.removeEventListener('pointercancel', stopDrag);
    window.removeEventListener('blur', stopDrag);
    window.removeEventListener('keydown', onDragKey, true);
  }

  /** 끌기를 끝내며 단추를 뗄 때 따라오는 클릭 하나를 삼킨다. */
  function swallowClick() {
    const eat = (ev) => { ev.stopPropagation(); ev.preventDefault(); };
    window.addEventListener('click', eat, { capture: true, once: true });
    setTimeout(() => window.removeEventListener('click', eat, true), 0);
  }

  $add.addEventListener('keydown', (ev) => {
    if (ev.key === 'Enter' && $add.value.trim()) {
      ev.preventDefault();
      addLast($add.value.trim());
      $add.value = '';
    } else if (ev.key === 'ArrowUp' && !$add.value) {
      // 빈 칸에서 ↑: 목록의 마지막 할 일로 간다.
      const last = tasks().filter((row) => !(hideDone && row.done)).pop();
      if (last) { ev.preventDefault(); $list.focus(); select(last.line); }
    }
  });
  // 텍스트 화면에서 한글을 조합하는 동안은 밖에서 바꾸는 일(codeIdle)을 미룬다.
  const composed = () => { codeComposing = false; setTimeout(() => afterCompose.splice(0).forEach((go) => go())); };
  $code.addEventListener('compositionstart', () => { codeComposing = true; });
  $code.addEventListener('compositionend', composed);
  $code.addEventListener('blur', () => { if (codeComposing) composed(); });
  $code.addEventListener('input', () => {
    typedAt = performance.now();
    const next = $code.value.replace(/\r\n?/g, '\n');
    // 텍스트 화면에서 고친 것은 되돌리기 한 번으로 묶는다(목록으로 돌아가 Ctrl+Z).
    if (!codeUndo && next !== text) { keepUndo(); codeUndo = true; }
    followOpened(text.split('\n'), next.split('\n'));
    text = next;
    model = parseTodo(text);
    draw();
    scheduleSave();
    onChange();
  });
  $code.addEventListener('keydown', (ev) => {
    if (ev.key === 'Tab' && !ev.ctrlKey && !ev.altKey) {
      ev.preventDefault();
      document.execCommand('insertText', false, '  ');
    }
  });
  box.addEventListener('keydown', (ev) => {
    if (ev.ctrlKey && !ev.altKey && !ev.shiftKey && ev.key.toLowerCase() === 'e') {
      ev.preventDefault();
      ev.stopPropagation();
      showCode(!codeShown);
    }
  });

  function showCode(shown) {
    finishEdit();
    codeShown = shown;
    codeUndo = false;
    if (shown) $code.value = text;
    draw();
    focus();
    onChange();
  }

  function focus() {
    if (codeShown) $code.focus();
    else if (!model.rows.length) $add.focus();
    else $list.focus({ preventScroll: true });
  }

  // ── 저장 ──

  function scheduleSave(wait = SAVE_MS) {
    clearTimeout(saveTimer);
    saveTimer = setTimeout(flush, wait);
  }

  /** 자동 저장. 저장소를 읽지 못한 채로는 적지 않는다(읽지 못한 내용을 덮어쓰지 않게). */
  function flush() {
    clearTimeout(saveTimer);
    saveTimer = 0;
    // 저장은 한 번에 하나씩: 앞의 답이 오기 전에 또 보내면 옛 글을 base로 넘겨, 방금 쓴 것을 밖에서 바뀐 것으로 잘못 본다.
    const done = saveQueue.then(flushNow);
    saveQueue = done.catch(() => {});
    return done;
  }
  async function flushNow() {
    // 닫은 항목은 적지 않는다(닫을 때 보관 폴더로 옮긴 저장 파일이 제자리에 다시 생기지 않게).
    if (unread || disposed) return;
    const now = text;
    if (now === stored) return;
    try {
      // 마지막으로 읽거나 쓴 글을 함께 넘긴다: 그사이 파일이 밖에서 바뀌었으면 앱이 쓰지 않는다(아래 takeDisk).
      await invoke('todo_write', { id, text: now, base: stored });
      stored = now;
    } catch (err) {
      if (disposed) return;
      if (String(err).startsWith('changed-on-disk')) return takeDisk();
      setStatus(`TODO 자동 저장 실패: ${err}`);
      scheduleSave(SAVE_RETRY_MS);
    }
  }

  /**
   * 여기서 고친 것을 저장하려는데 저장소 파일이 밖에서(같은 워크스페이스의 Claude가 파일을 직접 고침) 바뀌어 있었다.
   * 그 고침을 덮지 않고 읽어 들인다. 여기서 고친 글은 되돌리기에 남아 Ctrl+Z로 되찾을 수 있다.
   */
  async function takeDisk() {
    // 할 일 글을 고치는 중이면 그 칸을 닫지 않는다(한글을 조합하는 중일 수 있다): 다 고친 뒤의 저장에서 다시 본다.
    if (editing) { scheduleSave(SAVE_RETRY_MS); return; }
    let found = null;
    try { found = await invoke('todo_read', { id }); } catch { if (!disposed) scheduleSave(SAVE_RETRY_MS); return; }
    await codeIdle();
    if (disposed) return;
    found = (found ?? '').replace(/\r\n?/g, '\n');
    if (editing) { scheduleSave(SAVE_RETRY_MS); return; }
    stored = found;
    selected = -1;
    commit(found);
    setStatus(`TODO 파일이 다른 곳에서 바뀌어 그 내용을 읽어 왔습니다. 여기서 수정한 내용은 ${codeShown ? '목록에서 ' : ''}Ctrl+Z로 복원할 수 있습니다.`);
  }

  /** 밖에서(같은 워크스페이스의 Claude 세션이 파일을 직접 고친 경우 등) 저장소의 글이 바뀌었으면 읽어 들인다. */
  async function reload() {
    if (disposed || editing) return;
    const base = stored;
    if (!unread && text !== base) return; // 여기서 고치는 중인 글은 덮어쓰지 않는다.
    let found = null;
    try { found = await invoke('todo_read', { id }); } catch { return; }
    await codeIdle();
    if (disposed || editing) return;
    if (found == null) {
      // 저장소에 파일이 없다. 처음 읽기에 실패해 저장을 막아 두었던 것이면, 덮어쓸 것이 없으니 저장을 푼다
      // (풀지 않으면 파일이 영영 생기지 않아, 여기 적은 내용이 한 번도 저장되지 않는다).
      if (unread) { unread = false; stored = ''; if (text !== stored) scheduleSave(); }
      return;
    }
    found = found.replace(/\r\n?/g, '\n');
    if (unread) {
      unread = false;
      stored = found;
      if (found === text) return setStatus('TODO의 내용을 다시 읽었습니다.');
      const wrote = text.trim() !== '';
      commit(found); // 읽지 못한 동안 여기 적은 것은 되돌리기에 남긴다
      return setStatus(wrote ? 'TODO의 내용을 다시 읽었습니다. 읽지 못한 동안 입력한 내용은 Ctrl+Z로 복원할 수 있습니다.' : 'TODO의 내용을 다시 읽었습니다.');
    }
    if (found === base || stored !== base || text !== base || editing) return;
    stored = found;
    selected = -1;
    commit(found);
  }

  /** 밖에서 내용을 바꾸기 전에: 고치던 것을 먼저 반영한다(사용자가 치던 글이 사라지지 않게). */
  function settle() {
    finishEdit();
    unread = false;
  }

  /**
   * 밖에서 줄 번호를 바꾸지 않는 고침(체크, 끝에 덧붙이기)을 하기 전에. 사용자가 할 일의 글이나 노트를 치는 중이면
   * 그 칸을 그대로 둔다: 고치던 것을 반영하면 목록을 다시 그려 그 칸이 사라지고, 이어서 치는 글자는 어디에도 들어가지 않는다
   * (Claude는 일을 하나 끝낼 때마다 체크하므로, 노트를 적는 동안 자주 겹친다). 줄 번호가 그대로라 고치던 줄은 여전히 그 줄이고,
   * 목록은 고치기가 끝날 때 다시 그린다(draw). 막 넣은 새 줄(Enter로 이어 적기)도 그대로 둔다: 되돌리기의 짝은
   * 횟수(undoSeq)로 보므로, 그사이 고침이 끼면 새 줄의 글이 따로 한 번의 되돌리기가 될 뿐이다.
   */
  function settleKeepingEdit() {
    if (!editing) settle(); else unread = false;
  }

  /**
   * 저장소를 읽지 못한 동안에는 지금 내용에 덧붙이거나 일부를 고치는 일을 받지 않는다: 화면의 글은 저장된 목록이
   * 아니라 빈 글이라서, 거기에 덧붙여 저장하면 읽지 못했던 원래 목록을 덮어쓴다(통째로 바꾸는 `setText`는 받는다).
   */
  function refuseUnread() {
    if (unread) throw new Error('이 TODO 항목은 저장된 내용을 아직 읽지 못했습니다. 잠시 뒤에 다시 하거나, 목록 전체를 바꾸세요(mode: replace).');
  }

  /** 비어 있어 파일의 내용으로 채울 수 있는지(저장소를 읽지 못한 동안에는 받지 않는다). */
  const wantsFile = () => !unread && !text.trim();

  /**
   * 파일의 글로 목록을 채운다(고른 파일, 적은 경로, 빈 영역에 끌어다 놓은 파일). 원본 파일은 건드리지 않는다.
   * 체크 목록(- [ ] …)이 든 글은 그대로, 하나도 없는 글은 줄마다 할 일 하나로 읽는다. 채웠으면 참.
   */
  async function takeFile(target) {
    if (!wantsFile()) { setStatus('할 일이 이미 있어 파일에서 가져오지 않았습니다.'); return false; }
    let file;
    try {
      file = await invoke('reader_read', { path: target });
    } catch (err) {
      setStatus(`할 일로 가져오지 못했습니다: ${err}`);
      return false;
    }
    if (disposed || !wantsFile()) return false;
    const source = file.text.replace(/\r\n?/g, '\n').replace(/\n+$/, '');
    if (!source.trim()) { setStatus('빈 파일이라 가져올 할 일이 없습니다.'); return false; }
    const body = parseTodo(source).total ? source
      : source.split('\n').map((line) => (!line.trim() || HEAD.test(line) ? line : `- [ ] ${line.trim()}`)).join('\n');
    settle();
    selected = -1;
    commit(`${body}\n`);
    setStatus(`"${file.path.split(/[\\/]/).pop()}"에서 할 일 ${model.total}개를 가져왔습니다.`);
    focus();
    return true;
  }

  async function pickFile() {
    const chosen = await invoke('reader_pick', { start: item.cwd || null }).catch((err) => { setStatus(String(err)); return null; });
    if (chosen && !disposed) await takeFile(chosen);
  }

  /** Claude에게 돌려줄 지금의 목록: 할 일마다 번호를 붙인다. 할 일의 노트는 그 아래에 `> 글`로 적는다. */
  function listing() {
    if (!model.total) return '(할 일이 없습니다)';
    return model.rows.map((row) => (row.kind === 'head' ? `${'#'.repeat(row.level)} ${row.text}`
      : row.kind === 'note' ? `${'  '.repeat(row.depth)}${row.text}`
      : [`${'  '.repeat(row.depth)}${row.n}. [${row.done ? 'x' : ' '}] ${row.text}`,
        ...row.memo.map((words) => `${'  '.repeat(row.depth + 1)}> ${words}`.trimEnd())].join('\n'))).join('\n');
  }

  const ready = (async () => {
    // 처음 넣을 내용이 주어졌으면(Claude 세션이 만든 것, 워크스페이스 틀) 그것으로, 아니면 자동 저장소에서 읽는다.
    const given = typeof saved.text === 'string' ? saved.text : null;
    let kept = null;
    if (given == null) {
      try {
        kept = await invoke('todo_read', { id }); // 아직 적어 둔 것이 없으면 null, 읽지 못하면 오류다.
      } catch (err) {
        unread = true;
        setStatus(`TODO의 내용을 읽지 못해 자동 저장을 중지했습니다: ${err}`);
      }
    }
    stored = (kept ?? '').replace(/\r\n?/g, '\n');
    text = (given ?? kept ?? '').replace(/\r\n?/g, '\n');
    model = parseTodo(text);
    if (codeShown) $code.value = text;
    draw();
    if (text !== stored) await flush();
    onChange();
  })();

  return {
    ready,
    focus: () => { focus(); reload(); },
    title,
    wantsFile,
    takeFile,
    state: () => ({ todo: id, code: codeShown, hide: hideDone, num: showNum }),
    /** 저장할 것을 바로 저장한다(앱이 꺼지기 직전). */
    flush: () => { finishEdit(); return flush(); },
    /** Markdown 체크 목록 글. */
    text: () => text,
    /** 내용을 통째로 바꾼다. 같은 워크스페이스의 Claude 세션이 고칠 때 쓴다(초점을 옮기지 않는다). 사용자가 고치는 중이라 바꾸지 못했으면 false. */
    setText: async (source) => {
      if (!(await endsWithin(codeIdle(), WRITE_WAIT_MS)) || disposed) return false;
      // 할 일의 글이나 노트를 치는 중이면 바꾸지 않는다: 그 칸이 사라져 이어서 치는 글자가 어디에도 들어가지 않는다.
      // 칸만 열어 두고 아무것도 치지 않았으면 받는다(열어 둔 채 자리를 비워도 막히지 않게).
      if (editing?.touched) return false;
      if (document.activeElement === $code && performance.now() - typedAt < TYPING_MS) return false;
      const wasEditing = !!editing;
      settle();
      selected = -1; // 줄이 통째로 바뀌므로 고른 줄 표시는 푼다(옛 줄 번호가 엉뚱한 줄을 가리키지 않게).
      commit(String(source ?? '').replace(/\r\n?/g, '\n'));
      if (wasEditing) $list.focus({ preventScroll: true }); // 초점이 있던 칸이 사라졌다.
      return true;
    },
    /** 목록 끝에 덧붙인다. */
    append: async (source) => {
      await codeIdleSoon();
      refuseUnread();
      settleKeepingEdit();
      const more = String(source ?? '').replace(/\r\n?/g, '\n').replace(/^\n+|\n+$/g, '');
      const body = text.replace(/\n+$/, '');
      commit(`${body}${body && more ? '\n' : ''}${more}\n`);
      return true;
    },
    /**
     * 할 일을 체크하거나(done) 푼다. refs: 번호(1부터)나 글의 목록.
     * → { changed(바꾼 수), already(이미 그 상태이던 수), problems: [찾지 못한 것의 설명] }
     */
    check: async (refs, done) => {
      await codeIdleSoon();
      refuseUnread();
      settleKeepingEdit();
      const all = lines();
      const problems = [];
      let changed = 0, already = 0;
      for (const ref of Array.isArray(refs) ? refs : [refs]) {
        const found = findTask(tasks(), ref);
        if (!found.row) { problems.push(found.problem); continue; }
        if (found.row.done === !!done && TASK.exec(all[found.row.line])[3] != null) { already += 1; continue; }
        all[found.row.line] = taskLine(all[found.row.line], { done: !!done });
        changed += 1;
      }
      commit(all.join('\n'), { inPlace: true });
      return { changed, already, problems };
    },
    /** 끝낸 수와 전체 수(사이드바의 진행 표시). */
    progress: () => ({ done: model.done, total: model.total }),
    /** 사이드바 줄 아래에 보일 글. */
    sub: () => (model.total ? `${model.done}/${model.total} 완료` : ''),
    /** 사이드바 줄의 상태(색): 모두 끝냈으면 'ok'. */
    tone: () => (model.total && model.done === model.total ? 'ok' : ''),
    listing,
    /** 글자를 넣는다(끌어다 놓기 등): 줄마다 할 일 하나로 목록 끝에 더한다. */
    insert: (given) => {
      const words = String(given ?? '').split(/\r?\n/).map((line) => line.trim()).filter(Boolean);
      if (!words.length) return;
      if (unread) { setStatus('TODO의 저장된 내용을 아직 읽지 못해 넣지 않았습니다.'); return; }
      settle();
      const body = text.replace(/\n+$/, '');
      commit(`${body}${body ? '\n' : ''}${words.map((line) => (TASK.test(line) ? line : `- [ ] ${line}`)).join('\n')}\n`);
    },
    setCode: (shown) => showCode(!!shown),
    /** 자동 저장소의 번호(파일 이름). */
    store: () => id,
    /** 저장소 파일이 밖에서 고쳐졌다(같은 워크스페이스의 Claude 세션이 파일을 직접 고친 경우): 바로 다시 읽는다. */
    refresh: reload,
    close: async () => {
      stopDrag();
      finishEdit();
      await flush();
      // 마지막 저장이 실패했으면 그대로 닫지 않는다(닫으면 다시 저장하지 않고, 저장소의 옛 내용만 보관된다).
      return unread || text === stored
        || confirm('TODO의 마지막으로 수정한 내용을 저장하지 못했습니다. 그래도 닫을까요?\n(닫으면 마지막으로 저장된 내용만 30일 동안 보관됩니다)');
    },
    dispose: () => {
      disposed = true;
      stopDrag(); // 끄는 중에 닫혔다: 창에 걸어 둔 리스너와 스크롤 타이머를 걷는다.
      clearTimeout(saveTimer);
      // 닫은 항목의 내용은 바로 지우지 않고 보관해 둔다(30일).
      invoke('todo_remove', { id, keep: true }).catch(() => {});
    },
  };
}
