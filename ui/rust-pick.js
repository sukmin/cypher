// Rust 프로젝트의 고르기 창: 파일 찾기(Ctrl+P), 심벌 찾기(Ctrl+T), 이 파일의 구조(Ctrl+F12), 정의 고르기, 코드 액션 목록.
// 코드 보기 항목(code.js)의 고르기 창과 같은 모양(.code-pick)이다. 위·아래로 고르고 Enter로 정한다. Esc나 바깥을 누르면 닫힌다.
// 한글을 조합하는 중의 Enter·방향 글쇠(keyCode 229)는 고르기에 쓰지 않는다(입력기가 쓴다).

const MAX_ROWS = 120;

/**
 * 고르기 창을 띄운다. host(위치의 기준이 되는 요소, position: relative) 안에 놓는다.
 *   title, placeholder, initial — 머리 글, 입력 칸 안내, 처음 넣어 둘 글
 *   source(query, signal) — 보일 것들(약속이어도 된다). 입력이 바뀌면 다시 부른다(앞의 것은 signal로 취소)
 *   row(item) — { icon, kind(색을 정하는 이름), title, note, sub, disabled }
 *   choose(item, typed) — 골랐을 때
 *   anchor — { left, top }(host 기준 좌표)을 주면 그 자리에 작게 띄운다(코드 액션). 없으면 위쪽 가운데.
 *   onClose(chosen) — 닫힐 때(고르지 않고 닫혔으면 chosen이 거짓)
 *   filter — 거짓이면 입력 칸 없이 목록만(코드 액션처럼 고를 것이 적을 때). 기본 참
 * 돌려주는 것: close()
 */
let openPick = null;
export function pick(host, { title, placeholder = '', initial = '', source, row, choose, anchor = null, onClose = () => {}, filter = true, delay = 120 }) {
  openPick?.close(false);
  const box = document.createElement('div');
  box.className = `code-pick rust-pick${anchor ? ' anchored' : ''}`;
  const head = document.createElement('div');
  head.className = 'code-pick-head';
  head.textContent = title;
  const input = document.createElement('input');
  Object.assign(input, { placeholder, spellcheck: false, autocomplete: 'off', value: initial });
  if (!filter) input.className = 'rust-pick-keys';
  const list = document.createElement('div');
  list.className = 'code-pick-list';
  box.append(head, input, list);
  if (anchor) {
    box.style.left = `${Math.max(4, anchor.left)}px`;
    box.style.top = `${Math.max(4, anchor.top)}px`;
  }
  host.append(box);
  let items = [], at = 0, timer = 0, seq = 0, closed = false, shownFor = null, controller = null;
  const returnFocus = document.activeElement;

  const close = (chosen = false, refocus = true) => {
    if (closed) return;
    closed = true;
    clearTimeout(timer);
    controller?.abort();
    box.remove();
    if (openPick === handle) openPick = null;
    if (refocus && returnFocus?.isConnected) returnFocus.focus({ preventScroll: true });
    onClose(chosen);
  };
  const enabled = (index) => !row(items[index])?.disabled;
  const mark = () => {
    [...list.children].forEach((node, index) => node.classList.toggle('on', index === at));
    list.children[at]?.scrollIntoView({ block: 'nearest' });
  };
  const step = (delta) => {
    const count = Math.min(items.length, MAX_ROWS);
    if (!count) return;
    let next = at;
    for (let tries = 0; tries < count; tries++) {
      next = Math.min(count - 1, Math.max(0, next + delta));
      if (enabled(next) || next === 0 || next === count - 1) break;
    }
    at = next;
    mark();
  };
  const take = (index) => {
    const item = items[index];
    if (item === undefined || !enabled(index)) return;
    const typed = input.value;
    close(true);
    choose(item, typed);
  };
  const draw = () => {
    list.replaceChildren(...items.slice(0, MAX_ROWS).map((item, index) => {
      const shown = row(item);
      const node = document.createElement('div');
      node.className = `code-pick-row${shown.kind ? ` k-${shown.kind}` : ''}${shown.disabled ? ' disabled' : ''}`;
      const icon = document.createElement('span');
      icon.className = 'code-kind';
      icon.textContent = shown.icon || '';
      const name = document.createElement('span');
      name.className = 'code-pick-title';
      name.textContent = shown.title;
      const note = document.createElement('span');
      note.className = 'code-pick-note';
      note.textContent = shown.note || '';
      node.append(icon, name, note);
      if (shown.sub) {
        const sub = document.createElement('span');
        sub.className = 'code-pick-sub';
        sub.textContent = shown.sub;
        node.append(sub);
      }
      if (shown.tip) node.title = shown.tip;
      node.onmousedown = (ev) => { ev.preventDefault(); take(index); };
      node.onmousemove = () => { if (at !== index) { at = index; mark(); } };
      return node;
    }));
    const note = (text) => { const node = document.createElement('div'); node.className = 'code-note-row'; node.textContent = text; list.append(node); };
    if (!items.length) note(shownFor === null ? '찾는 중…' : input.value.trim() || !filter ? '찾은 것이 없습니다.' : '찾을 텍스트를 입력하세요.');
    else if (items.length > MAX_ROWS) note(`${items.length}개 중 앞의 ${MAX_ROWS}개만 표시합니다.`);
    at = 0;
    while (at < Math.min(items.length, MAX_ROWS) - 1 && !enabled(at)) at++;
    mark();
  };
  const load = async () => {
    const query = input.value.trim();
    const mine = ++seq;
    controller?.abort();
    controller = new AbortController();
    let found = [];
    try {
      found = (await source(query, controller.signal)) || [];
    } catch {
      found = [];
    }
    if (closed || mine !== seq) return;
    items = found;
    shownFor = query;
    draw();
  };
  /** 지금 적은 글의 결과가 보일 때까지 기다린다. */
  const settled = async () => {
    clearTimeout(timer);
    if (input.value.trim() !== shownFor) await load();
    return !closed && input.value.trim() === shownFor;
  };
  input.addEventListener('input', () => { clearTimeout(timer); timer = setTimeout(load, delay); });
  input.addEventListener('keydown', (ev) => {
    // 조합 중의 글쇠는 입력기의 것이다.
    if (ev.isComposing || ev.keyCode === 229) return;
    const count = Math.min(items.length, MAX_ROWS);
    if (ev.key === 'ArrowDown') step(1);
    else if (ev.key === 'ArrowUp') step(-1);
    else if (ev.key === 'PageDown') step(10);
    else if (ev.key === 'PageUp') step(-10);
    else if (ev.key === 'Enter') settled().then((ok) => { if (ok && count !== undefined) take(at); });
    else if (ev.key === 'Escape') close(false);
    else if (ev.key === 'Tab') { /* 초점이 창 밖으로 나가지 않게 */ }
    else return;
    ev.preventDefault();
    ev.stopPropagation();
  });
  input.addEventListener('blur', () => setTimeout(() => { if (!closed && !box.contains(document.activeElement)) close(false, false); }, 120));
  const handle = { close: (chosen = false, refocus = true) => close(chosen, refocus), box };
  openPick = handle;
  input.focus();
  input.select();
  draw();
  load();
  return handle;
}

/** 지금 떠 있는 고르기 창을 닫는다(있었으면 참). host를 주면 그 안에 떠 있는 것만 닫는다(다른 항목의 창은 그대로). */
export function closePick(host = null) {
  if (!openPick || (host && !host.contains(openPick.box))) return false;
  openPick.close(false);
  return true;
}

/** 이름 맞추기 순위(작을수록 앞): 같음 0, 앞부분 1, 머리글자 2, 포함 3, 차례대로 든 글자 4, 아니면 -1. 코드 보기와 같은 규칙. */
export function matchRank(query, name) {
  const q = query.toLowerCase(), n = String(name).toLowerCase();
  if (!q) return 9;
  if (q === n) return 0;
  if (n.startsWith(q)) return 1;
  const heads = [...String(name)].filter((ch, i) => i === 0 || /[A-Z]/.test(ch) || /[_\-. :]/.test(name[i - 1])).join('').toLowerCase();
  if (heads.startsWith(q)) return 2;
  if (n.includes(q)) return 3;
  let at = 0;
  for (const ch of n) if (ch === q[at]) at += 1;
  return at === q.length ? 4 : -1;
}
