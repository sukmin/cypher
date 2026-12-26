// 숫자판을 누르면 뜨는 창: 지금 작업 중인 Claude 세션이 무엇이고 무엇을 하는 중인지 보여 준다.
//
// 열려 있는 동안만 1초마다 다시 읽는다. 누르는 순간 줄이 바뀌어 클릭이 사라지지 않게, 줄을 새로 만들지 않고 글자만 고친다.

const TICK_MS = 1000;

/** 글자가 바뀌었을 때만 고친다. 빈 글이면 그 칸을 숨긴다. */
function put(node, text) {
  if (node.textContent !== text) node.textContent = text;
  node.hidden = !text;
}

/**
 * api: { make, openPopup, read() → [{ key, name, group, time, topic, doing, tip, agents: [글] }], go(key) → 갔으면 참, setStatus }
 */
export function showWorking({ make, openPopup, read, go, setStatus }) {
  const box = make('div', 'working');
  const empty = make('p', 'note', '지금 작업 중인 Claude가 없습니다.');
  const rows = new Map(); // 세션 번호 → 그 줄의 칸들

  const build = (key) => {
    const button = make('button', 'working-row');
    const name = make('b'), group = make('span', 'working-group'), time = make('span', 'working-time');
    const head = make('span', 'working-head');
    head.append(name, group, time);
    const topic = make('span', 'working-topic'), doing = make('span', 'working-doing'), agents = make('span', 'working-agents');
    button.append(head, topic, doing, agents);
    button.onclick = () => {
      close();
      if (!go(key)) setStatus('그 세션이 지금은 없습니다.');
    };
    return { button, name, group, time, topic, doing, agents };
  };

  const draw = () => {
    const list = read();
    const alive = new Set(list.map((item) => item.key));
    for (const [key, row] of rows) if (!alive.has(key)) { row.button.remove(); rows.delete(key); }
    for (const item of list) {
      let row = rows.get(item.key);
      if (!row) { rows.set(item.key, row = build(item.key)); box.append(row.button); }
      for (const part of ['name', 'group', 'time', 'topic', 'doing']) put(row[part], item[part]);
      while (row.agents.childElementCount > item.agents.length) row.agents.lastElementChild.remove();
      while (row.agents.childElementCount < item.agents.length) row.agents.append(make('span'));
      item.agents.forEach((text, index) => put(row.agents.children[index], text));
      row.agents.hidden = !item.agents.length;
      if (row.button.title !== item.tip) row.button.title = item.tip;
    }
    empty.hidden = list.length > 0;
    return list.length;
  };

  const heading = (count) => (count ? `작업 중인 Claude ${count}개` : '작업 중인 Claude');
  let count = draw();
  const close = openPopup(heading(count), [box, empty]);
  const timer = setInterval(() => {
    // 창이 닫혔거나 다른 내용으로 바뀌었으면 그만둔다
    if (!box.isConnected || !box.closest('dialog')?.open) { clearInterval(timer); return; }
    const now = draw();
    if (now !== count) document.getElementById('popup-title').textContent = heading(count = now);
  }, TICK_MS);
}
