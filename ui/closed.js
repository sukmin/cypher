// 닫은 항목 다시 열기(Ctrl+Shift+R): 닫은 항목을 기억해 두었다가 같은 자리(워크스페이스·폴더·별칭·색)에 되살린다.
//
// - Claude 세션: 닫을 때의 대화 번호로 대화를 이어 연다(`claude --resume`). 대화가 없던 세션과 다른 터미널은 같은 폴더에서 새로 시작한다.
// - 메모·마인드맵·ERD·할 일·이미지: 닫을 때 저장소의 `closed` 폴더로 옮겨 둔 내용을 제자리로 되돌린 뒤 연다(30일 보관).
// - 사이트·HTTP·문서·표: 보던 주소·파일로 다시 연다. 명령: 적어 둔 명령으로 다시 연다(실행하지는 않는다).
//
// 목록은 이 컴퓨터에 기억한다(localStorage). 보관 기간(30일)이 지난 것은 목록에서도 뺀다.

const KEY = 'cypher.closed';
const MAX = 30;
/** 기록 전체의 길이 한도(글자). 화면의 저장 공간은 앱 전체가 500만 자를 나눠 쓰고, 차면 배치 저장까지 막힌다. */
const MAX_CHARS = 1_500_000;
const KEEP_MS = 30 * 24 * 60 * 60 * 1000;
/** 내용을 저장소에 두는 종류: 되살리기 전에 보관해 둔 파일을 제자리로 되돌려야 한다. */
const STORED = {
  memo: (saved) => (saved.memo ? { kind: 'memo', id: saved.memo, ext: null } : null),
  mindmap: (saved) => (saved.map ? { kind: 'mindmap', id: saved.map, ext: null } : null),
  erd: (saved) => (saved.erd ? { kind: 'erd', id: saved.erd, ext: null } : null),
  todo: (saved) => (saved.todo ? { kind: 'todo', id: saved.todo, ext: null } : null),
  image: (saved) => (saved.image ? { kind: 'image', id: saved.image, ext: saved.ext } : null),
};

// { invoke, make, openPopup, setStatus, notice, revive(record) → 항목, icon(record), kindLabel(record), baseName,
//   twinOf(record) → 같은 것을 이미 맡은 항목(있으면 새로 만들지 않는다), show(항목) }
let api = null;

export function initClosed(given) {
  api = given;
}

function load() {
  let list = [];
  try { list = JSON.parse(localStorage.getItem(KEY) || '[]'); } catch { /* 깨진 기록은 버린다 */ }
  const limit = Date.now() - KEEP_MS;
  return Array.isArray(list) ? list.filter((record) => record && record.at > limit) : [];
}

/** 목록을 적는다. 한도를 넘거나 저장 공간이 모자라면 오래된 것부터 뺀다. */
function save(list) {
  const kept = [];
  let size = 2;
  for (const record of list.slice(0, MAX)) {
    const text = JSON.stringify(record);
    size += text.length + 1;
    if (kept.length && size > MAX_CHARS) break;
    kept.push(text);
  }
  for (;;) {
    try { localStorage.setItem(KEY, `[${kept.join(',')}]`); return; } catch { /* 저장 공간이 찼다 */ }
    if (!kept.length) return;
    kept.length = Math.floor(kept.length / 2);
  }
}

/** 저장 공간이 모자랄 때 오래된 기록 절반을 버린다. 버린 것이 없으면 거짓. */
function shrink() {
  const list = load();
  if (!list.length) return false;
  save(list.slice(0, Math.floor(list.length / 2)));
  return load().length < list.length;
}

/**
 * 화면의 저장 공간에 적는다. 공간이 차 있으면 닫은 항목 기록을 오래된 것부터 줄여 자리를 만든다.
 * 다 비워도 모자라면 줄인 기록을 되돌리고 거짓을 돌려준다(던지지 않는다: 하던 일이 저장 때문에 중간에 끊기지 않게).
 * `room`이 거짓이면 자리를 만들지 않고 한 번만 해 본다.
 */
export function saveLocal(key, value, room = true) {
  let before = null;
  for (;;) {
    try { localStorage.setItem(key, value); return true; } catch { /* 저장 공간이 찼다 */ }
    if (!room) return false;
    before ??= localStorage.getItem(KEY);
    if (shrink()) continue;
    if (before) try { localStorage.setItem(KEY, before); } catch { /* 방금 비운 자리라 들어간다 */ }
    return false;
  }
}

/** 워크스페이스의 이름이 바뀌었다: 닫은 기록도 따라간다(옛 이름의 워크스페이스가 다시 생기지 않게). */
export function renameClosedGroup(from, to) {
  const list = load();
  if (list.some((record) => record.group === from)) save(list.map((record) => (record.group === from ? { ...record, group: to } : record)));
}

/** 닫은 항목 수. */
export const closedCount = () => load().length;

/** 방금 닫은 항목을 목록 맨 앞에 적어 둔다. record: { kind, cwd, name, group, color, label, profile?, resume?, saved? } */
export function rememberClosed(record) {
  save([{ ...record, at: Date.now(), ref: `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 7)}` }, ...load()]);
}

/** 닫은 시각을 늘 같은 자릿수로 적는다(11/13 18:00). */
function when(at) {
  const d = new Date(at);
  const two = (n) => String(n).padStart(2, '0');
  return `${two(d.getMonth() + 1)}/${two(d.getDate())} ${two(d.getHours())}:${two(d.getMinutes())}`;
}

/** 되살리고 있는 기록들. 되살리기가 끝나기 전에 같은 기록을 또 되살리면 같은 저장 내용을 가리키는 항목이 둘 생긴다. */
const reopening = new Set();

/** 목록의 그 항목을 되살린다. 되살린 항목을 돌려준다(못 했으면 null). */
async function reopen(record) {
  if (reopening.has(record.ref)) return null;
  reopening.add(record.ref);
  try {
    return await reopenOnce(record);
  } finally {
    reopening.delete(record.ref);
  }
}

async function reopenOnce(record) {
  const { invoke, setStatus, notice } = api;
  // 같은 것을 맡은 항목이 이미 열려 있으면(같은 프로젝트의 Rust 프로젝트) 새로 만들지 않고 그 항목을 보여 준다. 기록은 다시 연 것으로 친다.
  const twin = api.twinOf?.(record);
  if (twin) {
    save(load().filter((other) => other.ref !== record.ref));
    api.show?.(twin);
    setStatus(`이미 열려 있어 그 항목을 보여 줍니다: ${record.label}`);
    return twin;
  }
  const stored = STORED[record.kind]?.(record.saved || {});
  if (stored) {
    let back = false;
    try {
      back = await invoke('closed_restore', stored);
    } catch (err) {
      notice('다시 열지 못했습니다', `${record.label}: ${err}`);
      return null;
    }
    // 파일에 연결된 메모는 보관본이 없어도 그 파일로 다시 연다. 그 밖에는 되살릴 내용이 없다.
    if (!back && !(record.kind === 'memo' && record.saved.path)) {
      save(load().filter((other) => other.ref !== record.ref));
      notice('다시 열지 못했습니다', `${record.label}: 보관해 둔 내용이 없습니다(보관 기간 30일이 지났거나 삭제되었습니다).`);
      return null;
    }
  }
  save(load().filter((other) => other.ref !== record.ref));
  const item = await api.revive(record);
  if (item?.exited) {
    // 세션을 띄우지 못했다(폴더가 없어졌거나 프로그램을 찾지 못함). 까닭은 그 세션 화면에 적혀 있다.
    setStatus(`다시 열었지만 세션을 시작하지 못했습니다: ${record.label}`);
  } else if (item) {
    const note = record.kind !== 'term' ? '' : record.resume ? ' (대화를 이어 갑니다)' : ' (같은 폴더에서 새로 시작했습니다)';
    setStatus(`다시 열었습니다: ${record.label}${note}`);
  } else {
    // 되살리지 못했다(그 프로필이 지금 설정에 없음 등): 기록을 지우지 않고 돌려놓는다(말없이 사라지지 않게).
    save([record, ...load().filter((other) => other.ref !== record.ref)]);
    notice('다시 열지 못했습니다', `${record.label}: 이 항목을 복원할 수 없습니다(프로필을 찾지 못함 등). 기록은 그대로 둡니다.`);
  }
  return item;
}

/** 가장 나중에 닫은 항목을 바로 되살린다. */
export async function reopenLast() {
  const [record] = load();
  if (!record) { api.setStatus('다시 열 닫은 항목이 없습니다.'); return null; }
  return reopen(record);
}

/** 닫은 항목 목록 창. 누르면 그 항목을 되살린다. */
export function showClosed() {
  const { make, openPopup } = api;
  const list = load();
  const rows = list.map((record) => {
    const row = make('div', 'row');
    const use = make('button', 'row-title', `${api.icon(record)} ${record.label}`);
    const where = record.group ? api.placeMark(record.group) : api.baseName(record.cwd || '');
    use.title = `${api.kindLabel(record)} · ${where}\n${record.cwd || ''}`;
    use.onclick = () => { close(); reopen(record); };
    const note = make('span', 'row-note', `${where} · ${when(record.at)}`);
    const remove = make('button', 'close', '×');
    remove.title = '목록에서 제거';
    remove.onclick = () => { save(load().filter((other) => other.ref !== record.ref)); close(); showClosed(); };
    row.append(use, note, remove);
    return row;
  });
  const clear = make('button', 'row add', '목록 비우기');
  clear.hidden = !list.length;
  clear.onclick = () => { save([]); close(); showClosed(); };
  const close = openPopup('닫은 항목 다시 열기', [
    ...rows,
    make('p', 'note', list.length
      ? '닫은 항목은 30일 동안 보관됩니다. Ctrl+Shift+R: 가장 나중에 닫은 항목 다시 열기'
      : '닫은 항목이 없습니다. 닫은 항목은 여기에 30일 동안 남습니다.'),
    clear,
  ]);
}
