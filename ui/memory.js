// 메모리 관리 항목: 워크스페이스의 폴더에서 Claude Code가 읽는 메모리를 한곳에서 본다(워크스페이스마다 하나).
//
// 화면에서 부르는 이름:
//   지시     내가 쓴 것 — CLAUDE.md 계층과 .claude\rules의 규칙
//   메모리   Claude가 남긴 것 — 자동 메모리 폴더의 파일 하나하나
//   색인     메모리의 목록인 MEMORY.md
// (Cypher의 "메모" 항목과 헷갈리지 않게, 이 화면에서는 "메모"라는 말을 쓰지 않는다.)
//
// 찾기·읽기·점검은 본체(memory.rs → cypher-memory)가 하고, 여기서는 그 결과를 보여 준다.
// 지금은 읽기 전용이다: 메모리 파일을 고치지 않는다(메모리 폴더 내보내기·가져오기만 파일을 쓴다).

import { renderMarkdown, resolvePath } from './reader.js';

let api = null; // { invoke, make, setStatus, showMenu, openDoc(item, path) }

export function initMemory(given) {
  api = given;
}

// ───────────────────────── 이름·문구 ─────────────────────────

const PAGES = [['home', '개요'], ['rules', '지시'], ['memories', '메모리'], ['audit', '점검']];
/** 메모리의 종류(frontmatter의 type): [이름, 설명] */
const TYPES = {
  user: ['사용자', '나에 대한 것 — 역할, 전문 분야, 선호'],
  feedback: ['피드백', '일하는 방식에 대한 지적·확인'],
  project: ['프로젝트', '진행 중인 일·목표·제약'],
  reference: ['참고', '외부 자료의 위치 — URL, 대시보드, 티켓'],
};
const SEVERITIES = [['error', '오류'], ['warn', '경고'], ['info', '참고']];
const SORTS = [['modified', '최근 수정순'], ['name', '이름순'], ['reads', '많이 읽힌 순'], ['tokens', '큰 순']];
const SHOWS = [['all', '전체'], ['unread', '안 읽힌 메모리'], ['issues', '문제 있는 메모리'], ['old', '오래된 메모리']];
/** 지시 목록의 구역: [제목, 그 구역에 드는 종류, 없는 파일도 보일지] */
const SECTIONS = [
  ['이 프로젝트', ['project', 'project-dot', 'local'], true],
  ['모든 프로젝트', ['user', 'managed'], false],
  ['규칙', ['project-rule', 'user-rule'], false],
  ['하위 폴더', ['subdir'], false],
  ['상위 폴더', ['ancestor'], false],
];
const USAGE_TIP = '이 폴더의 Claude Code 세션 기록에서 메모리를 읽은 횟수와, 여러 대화에서 반복한 문장을 집계합니다. 이 PC에서만 읽습니다.';

const MAX_LINES = 5000;   // 원문 보기에 그리는 줄 수
const MAX_TODO = 8;       // 개요의 "먼저 볼 것"에 보이는 수
const DAY = 86400000;

const count = (n) => Number(n || 0).toLocaleString('ko-KR');
const pathKey = (path) => String(path || '').replace(/\//g, '\\').toLowerCase();
const sameFile = (a, b) => !!a && !!b && pathKey(a) === pathKey(b);
const dirOf = (path) => path.replace(/[\\/][^\\/]*$/, '');
const text = (value) => (typeof value === 'string' ? value : '');
const pick = (list, value, fallback) => (list.some(([id]) => id === value) ? value : fallback);

/** 지난 시간을 짧게: 방금, 3분 전, 2일 전 … */
export function ago(then, now = Date.now()) {
  const gap = Math.max(0, now - then);
  if (gap < 60000) return '방금';
  if (gap < 3600000) return `${Math.floor(gap / 60000)}분 전`;
  if (gap < DAY) return `${Math.floor(gap / 3600000)}시간 전`;
  if (gap < 30 * DAY) return `${Math.floor(gap / DAY)}일 전`;
  if (gap < 365 * DAY) return `${Math.floor(gap / (30 * DAY))}개월 전`;
  return `${Math.floor(gap / (365 * DAY))}년 전`;
}

/** 메모리 목록을 거르고 줄 세운다. `reads(entry)`는 읽힌 횟수(세지 않았으면 null). */
export function arrange(entries, { filter = '', type = '', show = 'all', sort = 'modified', reads = () => null, oldDays = 180, now = Date.now() } = {}) {
  const words = filter.toLowerCase().split(/\s+/).filter(Boolean);
  const kept = entries.filter((entry) => {
    const kind = entry.topic?.type || '';
    if (type === 'none' ? kind : type && kind !== type) return false;
    if (show === 'unread' && reads(entry) !== 0) return false;
    if (show === 'issues' && !entry.issues) return false;
    if (show === 'old' && !(entry.modified && now - entry.modified > oldDays * DAY)) return false;
    const hay = `${entry.title}\n${entry.file}\n${entry.topic?.description || ''}`.toLowerCase();
    return words.every((word) => hay.includes(word));
  });
  const byName = (a, b) => a.title.localeCompare(b.title, 'ko');
  const order = {
    modified: (a, b) => (b.modified || 0) - (a.modified || 0) || byName(a, b),
    name: byName,
    reads: (a, b) => (reads(b) || 0) - (reads(a) || 0) || byName(a, b),
    tokens: (a, b) => (b.tokens || 0) - (a.tokens || 0) || byName(a, b),
  }[sort] || byName;
  return kept.sort(order);
}

// ───────────────────────── 화면 ─────────────────────────

export function createMemory(item, host, saved = {}, onChange = () => {}) {
  const { invoke, make, setStatus, showMenu } = api;
  let root = text(saved.root) || item.startCwd;   // 메모리를 볼 폴더(Claude Code를 실행하는 폴더)
  let page = pick(PAGES, saved.page, 'home');
  const picked = { rules: text(saved.rule), memories: text(saved.memory) }; // 화면마다 고른 파일
  let raw = saved.raw === true;                   // 원문으로 보기(아니면 미리보기)
  let sort = pick(SORTS, saved.sort, 'modified');
  let show = pick(SHOWS, saved.show, 'all');
  let type = '';                                  // 종류 필터('' 전체, 'none' 종류 없음)
  let filter = '';
  const hidden = new Set((Array.isArray(saved.hide) ? saved.hide : []).filter((id) => SEVERITIES.some(([s]) => s === id)));
  let data = null;             // 분석 결과(memory_analyze)
  let failed = '';             // 분석하지 못한 까닭
  let usage = null;            // 사용 기록(memory_usage). 사용자가 세라고 했을 때만 있다.
  let counting = false;
  let file = null;             // 지금 보는 파일의 내용(memory_file)
  let fileError = '';
  let jump = 0;                // 파일을 연 뒤 보여 줄 줄(한 번 보여 주면 0으로 돌린다)
  let peek = false;            // 줄을 보러 와서 원문을 잠깐 보는 중(미리보기로 보는 설정은 그대로 둔다)
  let drawnPath = '';          // 오른쪽에 그려 둔 파일(같은 파일을 다시 그릴 때 스크롤 자리를 지킨다)
  let viewScroll = 0;          // 화면을 통째로 다시 그리기 직전의 스크롤 자리
  // 화면을 통째로 다시 그리면 글을 치던 칸(필터, 규칙의 경로 확인)도 새로 만들어진다. 다시 그리기는 사용자가 치는 동안에도
  // 일어난다(Claude가 메모리 파일을 고쳤을 때, 사용 기록을 다 셌을 때). 그래서 한글을 조합하는 중이면 조합이 끝난 뒤로 미루고,
  // 다시 그린 뒤에는 치던 칸에 초점과 커서를 되돌린다.
  let typingIn = null;         // 한글을 조합하는 중인 글자 칸
  let drawHeld = false;        // 조합이 끝나면 다시 그릴 것이 있다
  let checkText = { path: '', value: '' }; // 규칙의 경로 확인 칸에 적던 글(다시 그려도 남게)
  /** 글자 칸이 한글 조합 중인지 알아 두고, 조합이 끝나면 미뤄 둔 다시 그리기를 한다. */
  const watchTyping = (input) => {
    input.addEventListener('compositionstart', () => { typingIn = input; });
    const done = () => {
      if (typingIn !== input) return;
      typingIn = null;
      if (drawHeld) { drawHeld = false; setTimeout(() => { if (!disposed && !typingIn) draw(); }, 0); }
    };
    input.addEventListener('compositionend', done);
    input.addEventListener('blur', done);
  };
  /** 다시 그리기 전에: 치던 칸이 있으면 무엇이었는지와 커서 자리를 적어 둔다. */
  const typedIn = () => {
    const at = document.activeElement;
    if (!(at instanceof HTMLInputElement) || !$body.contains(at)) return null;
    const kind = at.classList.contains('mem-filter') ? 'filter' : at.closest('.mem-check') ? 'check' : '';
    return kind ? { kind, from: at.selectionStart, to: at.selectionEnd } : null;
  };
  /** 다시 그린 뒤에: 치던 칸을 새 화면에서 찾아 초점과 커서를 되돌린다. */
  const backTo = (kept) => {
    if (!kept) return;
    const input = $body.querySelector(kept.kind === 'filter' ? '.mem-filter' : '.mem-check input');
    const at = document.activeElement;
    // 그사이 사용자가 다른 곳으로 갔으면(다른 창, 다른 칸) 초점을 끌어오지 않는다.
    if (!input || at === input || (at && at !== document.body && !$body.contains(at)) || at instanceof HTMLInputElement) return;
    input.focus({ preventScroll: true });
    try { input.setSelectionRange(kept.from, kept.to); } catch { /* 글이 달라졌으면 끝에 둔다 */ }
  };
  let kept = null;             // 다시 그리는 동안 치던 칸(파일 내용을 읽은 뒤에 그려지는 칸은 그때 되돌린다)
  let usageSeq = 0;
  let hits = null;             // 찾은 결과(찾는 중이 아니면 null)
  let query = '';
  let loadSeq = 0, fileSeq = 0, findSeq = 0;
  let findTimer = 0, refreshTimer = 0;
  let disposed = false;

  // ── 막대
  const button = (label, tip, action) => {
    const b = make('button', '', label);
    if (tip) b.title = tip;
    b.onclick = action;
    return b;
  };
  const tabs = PAGES.map(([id, label]) => {
    const b = make('button', 'mem-tab', label);
    b.setAttribute('role', 'tab');
    b.onclick = () => go(id);
    return [id, b];
  });
  const $title = make('span', 'doc-title');
  const $find = make('input', 'mem-find');
  Object.assign($find, { placeholder: '파일 이름·내용 검색', spellcheck: false, autocomplete: 'off' });
  $find.title = '메모리 파일의 이름과 내용에서 검색 (Ctrl+F)';
  $find.oninput = () => {
    clearTimeout(findTimer);
    findTimer = setTimeout(find, 200);
  };
  $find.onkeydown = (ev) => {
    if (ev.key === 'Escape') { ev.preventDefault(); ev.stopPropagation(); clearFind(); $body.focus({ preventScroll: true }); }
    if (ev.key === 'Enter') { ev.preventDefault(); clearTimeout(findTimer); find(); }
  };
  const bar = make('div', 'doc-bar');
  bar.append(
    ...tabs.map(([, b]) => b), $title, $find,
    button('새로 고침', '파일을 다시 읽고 점검 (F5)', () => load()),
    button('폴더…', '메모리를 볼 폴더 바꾸기', () => changeFolder()),
    button('더 보기', '메모리 폴더 열기 · 내보내기 · 가져오기', (ev) => showMenu(ev, [
      { caption: data ? `메모리 폴더: ${data.memoryDirShown}` : '메모리 폴더' },
      { label: '메모리 폴더 열기', action: () => invoke('memory_open', { cwd: root }).catch((err) => setStatus(String(err))) },
      { label: '내보내기…', action: () => transfer('memory_export'), disabled: !data?.entries.some((e) => e.exists && (e.kind === 'memory' || e.kind === 'index')) },
      { label: '가져오기…', action: () => transfer('memory_import') },
    ])),
  );
  const $body = make('div', 'mem-body');
  $body.tabIndex = 0;
  const box = make('div', 'doc memory');
  box.append(bar, $body);
  host.append(box);
  box.addEventListener('keydown', (ev) => {
    if (ev.key === 'F5') { ev.preventDefault(); load(); }
    if ((ev.ctrlKey || ev.metaKey) && !ev.shiftKey && !ev.altKey && ev.key.toLowerCase() === 'f') { ev.preventDefault(); $find.focus(); $find.select(); }
  });

  // ── 값 찾기
  const entryOf = (path) => data?.entries.find((e) => sameFile(e.path, path));
  const isMemory = (entry) => entry?.kind === 'memory' || entry?.kind === 'index';
  const findingsOf = (path) => (data?.findings || []).filter((f) => sameFile(f.path, path));
  const shownFindings = () => (data?.findings || []).filter((f) => !hidden.has(f.severity));
  const severityCount = (id) => (data?.findings || []).filter((f) => f.severity === id).length;
  /** 그 메모리가 읽힌 횟수. 사용 기록을 세지 않았으면 null. */
  const readsOf = (entry) => (usage ? usage.byFile.get(entry.file.toLowerCase())?.reads || 0 : null);
  const current = () => (page === 'rules' ? picked.rules : page === 'memories' ? picked.memories : '');

  // ── 읽기
  /** 폴더를 다시 분석한다. 고른 파일과 보던 화면은 그대로 둔다. */
  async function load() {
    const seq = ++loadSeq;
    $body.classList.add('busy');
    try {
      const found = await invoke('memory_analyze', { cwd: root });
      if (disposed || seq !== loadSeq) return;
      data = found;
      failed = '';
    } catch (err) {
      if (disposed || seq !== loadSeq) return;
      data = null;
      failed = String(err);
    }
    $body.classList.remove('busy');
    // 없어진 파일을 고르고 있었으면 고르기를 푼다.
    for (const key of ['rules', 'memories']) {
      if (picked[key] && data && !entryOf(picked[key]) && !data.plan.some((row) => sameFile(row.path, picked[key]))) picked[key] = '';
    }
    // 보던 파일은 새 내용이 올 때까지 그대로 그린다(지우면 "읽는 중…"으로 바뀌었다가 맨 위로 올라가고, 줄을 보러 온 원문 보기가 풀린다).
    const again = !!current() && sameFile(file?.path, current());
    if (!again) file = null;
    draw();
    if (current()) await loadFile(current(), 0, again);
    if (hits) find();
  }

  /** 지금 화면에서 고른 파일의 내용을 읽어 온다. */
  /** `again`: 보던 파일을 다시 읽는다(보던 자리·원문 보기를 그대로 둔다). */
  async function loadFile(path, line = 0, again = false) {
    const seq = ++fileSeq;
    if (!again) {
      jump = line;
      peek = line > 0;
      file = null;
    }
    fileError = '';
    const entry = entryOf(path);
    if (!path || (entry && !entry.exists)) return drawView();
    try {
      const got = await invoke('memory_file', { cwd: root, path });
      if (disposed || seq !== fileSeq) return;
      file = got;
    } catch (err) {
      if (disposed || seq !== fileSeq) return;
      fileError = String(err);
    }
    drawView();
  }

  /** 파일을 그 파일이 속한 화면(지시·메모리)에서 연다. `line`을 주면 원문의 그 줄을 보여 준다. */
  async function open(path, line = 0) {
    if (!data) return;
    const to = isMemory(entryOf(path)) ? 'memories' : 'rules';
    picked[to] = path;
    page = to;
    leaveFind();
    draw();
    onChange();
    await loadFile(path, line);
  }

  function go(id) {
    leaveFind();
    if (page === id) return draw();
    page = id;
    draw();
    onChange();
    if (current() && !sameFile(file?.path, current())) loadFile(current());
  }

  // ── 찾기
  async function find() {
    query = $find.value.trim();
    if (!query || !data) { hits = null; return draw(); }
    const seq = ++findSeq;
    try {
      const got = await invoke('memory_search', { cwd: root, query, caseSensitive: false });
      if (disposed || seq !== findSeq) return;
      hits = got;
    } catch (err) {
      if (disposed || seq !== findSeq) return;
      hits = { hits: [], full: false, error: String(err) };
    }
    draw();
  }
  /** 글에서 찾는 낱말이 나온 자리를 모두 강조한 조각들(찾기는 낱말이 모두 든 줄을 찾는다). */
  function marked(words) {
    const terms = query.split(/\s+/).filter(Boolean).map((term) => term.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'));
    if (!terms.length) return [words];
    return words.split(new RegExp(`(${terms.join('|')})`, 'gi')).map((part, i) => (i % 2 ? make('mark', '', part) : part));
  }
  /** 찾은 결과 화면에서 나온다(적어 둔 글은 그대로 둔다). */
  function leaveFind() {
    clearTimeout(findTimer);
    findSeq += 1;
    hits = null;
    query = '';
    $find.value = ''; // 결과 화면이 없는데 칸에만 글이 남지 않게 한다.
  }
  function clearFind() {
    leaveFind();
    draw();
  }

  // ── 사용 기록
  async function countUsage() {
    if (counting || !data) return;
    const seq = ++usageSeq;
    counting = true;
    draw();
    let got = null;
    try {
      got = await invoke('memory_usage', { cwd: root });
    } catch (err) {
      if (!disposed && seq === usageSeq) setStatus(`사용 기록을 집계하지 못했습니다: ${err}`);
    }
    if (disposed || seq !== usageSeq) return; // 세는 사이 폴더를 바꿨다: 옛 폴더의 답은 버린다.
    if (got) usage = { ...got, byFile: new Map(Object.entries(got.files || {}).map(([name, value]) => [name.toLowerCase(), value])) };
    counting = false;
    draw();
  }
  function usageLine() {
    const line = make('div', 'mem-usage');
    if (counting) line.append(make('span', '', '세션 기록 읽는 중…'));
    else if (usage) {
      const range = usage.first && usage.last ? `${usage.first.slice(0, 10)} ~ ${usage.last.slice(0, 10)}` : '기록 없음';
      line.append(make('span', '', `세션 ${count(usage.sessions)}개 기준 (${range})`), button('다시 집계', USAGE_TIP, countUsage));
    } else line.append(button('사용 기록 집계', USAGE_TIP, countUsage));
    return line;
  }

  // ── 폴더·내보내기·가져오기
  async function changeFolder() {
    const got = await invoke('pick_folder', { start: root, title: '메모리를 볼 폴더' }).catch(() => null);
    if (!got || disposed || sameFile(got, root)) return;
    root = got;
    picked.rules = '';
    picked.memories = '';
    usageSeq += 1;
    counting = false;
    usage = null;
    data = null;
    clearFind();
    onChange();
    await load();
  }
  async function transfer(command) {
    const out = command === 'memory_export';
    const got = await invoke('pick_folder', { start: null, title: out ? '메모리를 내보낼 폴더' : '가져올 메모리가 있는 폴더' }).catch(() => null);
    if (!got) return;
    if (!out && !confirm(`선택한 폴더의 메모리 파일(.md)을 이 폴더의 메모리로 가져옵니다.\n이름이 같은 파일은 덮어쓰고 색인(MEMORY.md)는 병합합니다. 기존 메모리는 먼저 백업합니다.\n\n${got}`)) return;
    try {
      let done = await invoke(command, out ? { cwd: root, dest: got } : { cwd: root, source: got });
      if (out && done.clash) {
        if (!confirm(`내보낼 폴더에 이름이 같은 파일이 ${done.clash}개 있습니다. 덮어쓸까요?\n\n${got}`)) return setStatus('내보내기를 취소했습니다.');
        done = await invoke(command, { cwd: root, dest: got, overwrite: true });
      }
      setStatus(out
        ? `메모리 파일 ${done.copied}개를 내보냈습니다: ${done.target}`
        : `메모리 파일 ${done.copied}개를 가져왔습니다(새 세션부터 적용).${done.backup ? ` 백업: ${done.backup}` : ''}`);
      if (!out) load();
    } catch (err) {
      setStatus(`메모리 ${out ? '내보내기' : '가져오기'} 실패: ${err}`);
      if (!out) load(); // 일부 파일은 이미 들어왔을 수 있다: 목록을 지금 상태로 맞춘다.
    }
  }

  // ── 그리기: 공통 조각
  const note = (words, cls = 'mem-note') => make('div', cls, words);
  const badge = (words, level = '') => make('span', `mem-badge ${level}`.trim(), words);
  function select(list, value, change, tip) {
    const node = make('select', 'mem-select');
    if (tip) node.title = tip;
    for (const [id, label] of list) {
      const option = make('option', '', label);
      option.value = id;
      node.append(option);
    }
    node.value = value;
    node.onchange = () => change(node.value);
    return node;
  }
  /** 목록의 한 줄: 앞머리 표시(lead), 이름, 설명, 문제 수. */
  function row({ title, sub, entry, lead, action, tip }) {
    const node = make('button', 'mem-row');
    if (entry && !entry.exists) node.classList.add('missing');
    if (entry && sameFile(entry.path, current())) node.classList.add('sel');
    if (entry) node.dataset.path = entry.path;
    if (tip) node.title = tip;
    if (lead) node.append(lead);
    const words = make('span', 'mem-row-text');
    words.append(make('span', 'mem-row-title', title), make('span', 'mem-row-sub', sub));
    node.append(words);
    if (entry?.issues) node.append(badge(String(entry.issues), entry.worst));
    node.onclick = action;
    return node;
  }
  const section = (title) => make('div', 'mem-section', title);
  function card(title, ...more) {
    const node = make('div', 'mem-card');
    const head = make('div', 'mem-card-head');
    head.append(make('span', 'mem-card-title', title), ...more);
    node.append(head);
    return node;
  }

  function draw() {
    if (disposed) return;
    if (typingIn?.isConnected && document.activeElement === typingIn) { drawHeld = true; return; }
    const typed = typedIn();
    if (typed) {
      kept = typed;
      setTimeout(() => { if (kept === typed) kept = null; }, 3000); // 되돌릴 칸이 끝내 그려지지 않으면 잊는다
    }
    const problems = severityCount('error') + severityCount('warn');
    for (const [id, b] of tabs) {
      b.classList.toggle('on', !hits && id === page);
      b.setAttribute('aria-selected', String(!hits && id === page));
      if (id === 'audit') b.textContent = problems ? `점검 ${problems}` : '점검';
      if (id === 'memories') b.textContent = data ? `메모리 ${data.entries.filter((e) => e.kind === 'memory').length}` : '메모리';
    }
    $title.textContent = root;
    $title.title = `메모리를 보는 폴더: ${root}`;
    if (failed) return $body.replaceChildren(note(`메모리를 읽지 못했습니다: ${failed}`, 'mem-empty'));
    if (!data) return $body.replaceChildren(note('읽는 중…', 'mem-empty'));
    if (hits) return $body.replaceChildren(findPage());
    if (page === 'home') return $body.replaceChildren(homePage());
    if (page === 'audit') return $body.replaceChildren(auditPage());
    const split = make('div', 'mem-split');
    // 화면을 통째로 다시 그린다(사용 기록을 센 뒤, 필터를 바꾼 뒤): 같은 파일을 보고 있었으면 그 자리를 넘겨준다.
    viewScroll = $view.isConnected ? $view.scrollTop : 0;
    $view = make('div', 'mem-view');
    split.append(page === 'rules' ? rulesList() : memoryList(), $view);
    $body.replaceChildren(split);
    drawView();
    if (kept && $body.querySelector(kept.kind === 'filter' ? '.mem-filter' : '.mem-check input')) { backTo(kept); kept = null; }
  }
  let $view = make('div', 'mem-view');

  // ── 개요
  function homePage() {
    const home = make('div', 'mem-home');
    const errors = severityCount('error'), warns = severityCount('warn');
    const memories = data.entries.filter((e) => e.kind === 'memory');
    const over = data.startupTokens > data.budget;
    const tile = (label, value, sub, { level = '', meter = null, to = '', tip = '' } = {}) => {
      const node = make(to ? 'button' : 'div', `mem-tile ${level}`.trim());
      if (tip) node.title = tip;
      node.append(make('span', 'mem-tile-label', label), make('span', 'mem-tile-value', value), make('span', 'mem-tile-sub', sub));
      if (meter != null) {
        const track = make('span', 'mem-meter');
        const fill = make('i');
        fill.style.width = `${Math.min(100, Math.round(meter * 100))}%`;
        track.append(fill);
        node.append(track);
      }
      if (to) node.onclick = () => go(to);
      return node;
    };
    const tiles = make('div', 'mem-tiles');
    const unread = usage ? memories.filter((e) => readsOf(e) === 0).length : null;
    tiles.append(
      tile('매 세션 읽는 양', `${count(data.startupTokens)} 토큰`, `파일 ${count(data.startupFiles)}개 · 권장 ${count(data.budget)} 이하`,
        { level: over ? 'warn' : '', meter: data.startupTokens / data.budget, to: 'rules', tip: '세션을 시작할 때마다 Claude가 읽는 지시와 색인의 추정 토큰 수' }),
      tile('확인할 항목', errors + warns ? `${count(errors + warns)}건` : '없음', errors + warns ? `오류 ${errors} · 경고 ${warns}` : '오류·경고 없음',
        { level: errors ? 'error' : warns ? 'warn' : 'ok', to: 'audit' }),
      tile('메모리', `${count(memories.length)}개`, unread == null ? 'Claude가 저장한 파일' : `안 읽힌 메모리 ${count(unread)}개`, { to: 'memories' }),
      tile('자동 메모리', data.auto.on ? '켜짐' : '꺼짐', data.auto.on ? '대화에서 배운 것을 저장합니다' : '새 메모리를 만들지 않습니다',
        { level: data.auto.on ? 'ok' : 'warn', tip: `설정 위치: ${data.auto.source}` }),
    );
    home.append(tiles);
    if (data.memoryDirOther) home.append(note(`Claude Code가 이 폴더에서 쓰는 기본 메모리 폴더가 비어 있어, 메모리가 쌓여 있는 다른 폴더를 보고 있습니다: ${data.memoryDirShown}`));

    const columns = make('div', 'mem-columns');
    // 먼저 볼 것: 오류와 경고.
    const all = make('button', 'mem-link', '점검 전체 보기');
    all.onclick = () => go('audit');
    const todo = card('먼저 확인할 항목', all);
    const urgent = data.findings.filter((f) => f.severity !== 'info');
    if (!urgent.length) todo.append(note('지금 수정할 항목이 없습니다. 참고 수준의 제안은 점검에서 볼 수 있습니다.'));
    for (const f of urgent.slice(0, MAX_TODO)) todo.append(findingRow(f, true));
    if (urgent.length > MAX_TODO) todo.append(note(`외 ${count(urgent.length - MAX_TODO)}건`));

    // 세션을 시작할 때 읽는 것: 읽는 순서대로, 끌려오는 파일(import)은 들여 쓴다.
    const plan = card('세션을 시작할 때 읽는 파일', make('span', 'mem-card-note', `약 ${count(data.startupTokens)} 토큰`));
    if (!data.plan.length) plan.append(note('세션을 시작할 때 읽는 파일이 없습니다.'));
    const most = Math.max(1, ...data.plan.map((r) => r.tokens));
    for (const r of data.plan) {
      const line = make('button', 'mem-plan');
      line.style.paddingLeft = `${8 + r.depth * 16}px`;
      line.title = `${r.shown}${r.note ? `\n${r.note}` : ''}`;
      if (r.mode === 'missing') line.classList.add('missing');
      const track = make('span', 'mem-meter');
      const fill = make('i');
      fill.style.width = `${Math.max(2, Math.round((r.tokens / most) * 100))}%`;
      track.append(fill);
      line.append(
        make('span', 'mem-plan-title', `${r.depth ? '@ ' : ''}${r.title}`),
        ...(r.note ? [badge(r.mode === 'missing' ? '없음' : '일부', 'warn')] : []),
        track,
        make('span', 'mem-plan-tokens', r.mode === 'missing' ? '—' : `${count(r.tokens)}`),
      );
      line.onclick = () => (r.mode === 'missing' ? setStatus(r.note || '없는 파일입니다.') : open(r.path));
      plan.append(line);
    }
    columns.append(todo, plan);
    home.append(columns);

    // 자동 메모리를 켜고 끄는 설정이 어디서 정해졌는지.
    const detail = make('details', 'mem-detail');
    detail.append(make('summary', '', `자동 메모리: ${data.auto.on ? '켜짐' : '꺼짐'} — ${data.auto.source}`));
    if (data.auto.env != null) detail.append(note(`환경 변수 CLAUDE_CODE_DISABLE_AUTO_MEMORY = ${data.auto.env}`));
    for (const layer of data.auto.layers) {
      const value = layer.error ? `읽지 못함: ${layer.error}` : !layer.exists ? '파일 없음' : layer.value == null ? '설정 안 함' : layer.value ? '켜짐' : '꺼짐';
      const line = make('div', 'mem-layer');
      line.append(make('span', 'mem-layer-scope', layer.scope), make('span', 'mem-layer-value', `${value}${layer.env != null ? ` · env ${layer.env}` : ''}`), make('span', 'mem-layer-path', layer.path || ''));
      detail.append(line);
    }
    home.append(detail);
    return home;
  }

  /** 점검 결과 한 줄. `named`면 어느 파일인지도 적는다. */
  function findingRow(f, named = false) {
    const node = make('button', `mem-finding ${f.severity}`);
    const where = [named ? f.name : '', f.line ? `${f.line}번째 줄` : ''].filter(Boolean).join(' · ');
    const words = make('span', 'mem-finding-text');
    // 문구 속의 `이름`은 코드 모양으로 보인다.
    words.append(...f.message.split('`').map((part, i) => (i % 2 ? make('code', '', part) : part)));
    node.append(badge(f.label, f.severity), words, make('span', 'mem-finding-where', where));
    node.title = f.opens ? `${f.shown}${f.line ? `:${f.line}` : ''}` : f.shown;
    node.onclick = () => (f.opens ? open(f.path, f.line || 0) : setStatus(`${f.name}: ${f.message}`));
    return node;
  }

  // ── 지시
  function rulesList() {
    const list = make('div', 'mem-list');
    for (const [title, kinds, always] of SECTIONS) {
      const found = data.entries.filter((e) => kinds.includes(e.kind) && (always || e.exists));
      if (!found.length && title !== '규칙') continue;
      list.append(section(title));
      if (!found.length) list.append(note('특정 폴더·파일에만 적용할 지시는 .claude\\rules의 규칙으로 나누면 매 세션 읽는 양이 줄어듭니다.'));
      for (const entry of found) {
        list.append(row({ title: entry.title, sub: entry.loadLabel, entry, tip: `${entry.help}\n${entry.shown}`, action: () => open(entry.path) }));
      }
    }
    // 끌려오는 파일(import)을 보고 있으면 그 파일도 목록에 보인다.
    const extra = picked.rules && !entryOf(picked.rules) ? data.plan.find((r) => sameFile(r.path, picked.rules)) : null;
    if (extra) {
      list.append(section('가져온 파일'));
      const node = row({ title: extra.title, sub: '@import로 읽힘', tip: extra.shown, action: () => open(extra.path) });
      node.classList.add('sel');
      list.append(node);
    }
    return list;
  }

  // ── 메모리
  function memoryList() {
    const list = make('div', 'mem-list');
    const tools = make('div', 'mem-tools');
    const input = make('input', 'mem-filter');
    Object.assign(input, { placeholder: '이름·설명 필터', spellcheck: false, autocomplete: 'off', value: filter });
    const rows = make('div', 'mem-rows');
    const fill = () => {
      const memories = arrange(data.entries.filter((e) => e.kind === 'memory'), { filter, type, show, sort, reads: readsOf, oldDays: data.oldDays });
      const total = data.entries.filter((e) => e.kind === 'memory').length;
      rows.replaceChildren();
      if (!total) rows.append(note('아직 메모리가 없습니다. Claude가 대화에서 배운 것을 저장하면 여기에 표시됩니다.'));
      else if (show === 'unread' && !usage) rows.append(note('안 읽힌 메모리를 보려면 먼저 [사용 기록 집계]를 누르세요.'));
      else if (!memories.length) rows.append(note('조건에 맞는 메모리가 없습니다.'));
      for (const entry of memories) {
        const kind = entry.topic?.type;
        const lead = make('span', `mem-type ${kind || 'none'}`, kind ? TYPES[kind][0] : '종류 없음');
        lead.title = kind ? TYPES[kind][1] : entry.topic?.typeRaw ? `알 수 없는 종류: ${entry.topic.typeRaw}` : '종류(type)가 지정되지 않았습니다';
        const reads = readsOf(entry);
        const parts = [
          reads == null ? '' : reads ? `${count(reads)}회 읽힘` : '안 읽힘',
          entry.modified ? `${ago(entry.modified)} 수정` : '',
          `${count(entry.tokens)} 토큰`,
        ].filter(Boolean);
        rows.append(row({ title: entry.title, sub: parts.join(' · '), entry, lead, tip: `${entry.topic?.description || entry.file}\n${entry.shown}`, action: () => open(entry.path) }));
      }
    };
    input.oninput = () => { filter = input.value; fill(); };
    watchTyping(input);
    const types = [['', '모든 종류'], ...Object.entries(TYPES).map(([id, [label]]) => [id, label]), ['none', '종류 없음']];
    tools.append(
      input,
      select(types, type, (value) => { type = value; fill(); }, '종류 필터'),
      select(SHOWS, show, (value) => { show = value; fill(); onChange(); }, '상태 필터'),
      select(SORTS, sort, (value) => { sort = value; fill(); onChange(); }, '정렬'),
    );
    list.append(tools, usageLine());
    const index = data.entries.find((e) => e.kind === 'index');
    if (index) list.append(row({ title: index.title, sub: index.exists ? `${index.loadLabel} · ${count(index.lines)}줄` : '아직 없음', entry: index, tip: `${index.help}\n${index.shown}`, action: () => open(index.path) }));
    fill();
    list.append(rows);
    return list;
  }

  // ── 파일 보기(지시·메모리 화면의 오른쪽)
  function drawView() {
    if (disposed || hits || (page !== 'rules' && page !== 'memories')) return;
    // 오른쪽의 칸(규칙의 경로 확인)에서 한글을 조합하는 중이면 갈아 끼우지 않는다(칸이 DOM에서 떨어져 치던 글자가 끊긴다).
    // 조합이 끝나면 미뤄 둔 다시 그리기가 돈다.
    if (typingIn?.isConnected && $view.contains(typingIn) && document.activeElement === typingIn) { drawHeld = true; return; }
    const path = current();
    // 목록에서 고른 줄 표시를 맞춘다.
    for (const node of $body.querySelectorAll('.mem-row[data-path]')) node.classList.toggle('sel', sameFile(node.dataset.path, path));
    if (!path) {
      return $view.replaceChildren(note(page === 'rules'
        ? '왼쪽에서 지시 파일을 선택하세요. 대부분은 "프로젝트 지시"와 "내 지시"만 있으면 충분합니다.'
        : '왼쪽에서 메모리를 선택하세요. 메모리는 Claude가 대화에서 배운 것을 자동으로 저장한 파일입니다.', 'mem-empty'));
    }
    const entry = entryOf(path);
    const head = make('div', 'mem-view-head');
    const title = make('div', 'mem-view-title', entry ? entry.title : path.replace(/^.*[\\/]/, ''));
    const facts = make('div', 'mem-view-facts');
    const tokens = file?.tokens ?? entry?.tokens;
    if (entry) facts.append(badge(entry.loadLabel, entry.load === 'off' || entry.load === 'missing' ? 'warn' : ''));
    else facts.append(badge('@import로 읽힘'));
    if (entry?.topic?.type) { const b = badge(TYPES[entry.topic.type][0]); b.title = TYPES[entry.topic.type][1]; facts.append(b); }
    if (tokens != null) facts.append(make('span', '', `약 ${count(tokens)} 토큰`));
    if (entry?.exists) facts.append(make('span', '', `${count(entry.lines)}줄`));
    if (entry?.modified) facts.append(make('span', '', `${ago(entry.modified)} 수정`));
    const reads = entry && isMemory(entry) && entry.kind === 'memory' ? readsOf(entry) : null;
    if (reads != null) facts.append(make('span', '', reads ? `${count(reads)}회 읽힘` : '안 읽힘'));
    const actions = make('div', 'mem-view-actions');
    const asRaw = raw || peek;
    const mode = button(asRaw ? '미리보기' : '원문', asRaw ? '서식을 적용해 보기' : '줄 번호와 함께 원문 보기', () => { raw = !asRaw; peek = false; jump = 0; drawnPath = ''; drawView(); onChange(); });
    actions.append(
      mode,
      button('문서로 열기', '이 파일을 문서 항목으로 열기', () => api.openDoc?.(item, path)),
      button('경로 복사', path, () => invoke('clipboard_write', { text: path }).then(() => setStatus(`복사했습니다: ${path}`)).catch((err) => setStatus(String(err)))),
    );
    head.append(title, facts, actions);
    const parts = [head, note(`${entry ? `${entry.help} ` : ''}${entry?.shown || path}`, 'mem-view-path')];
    if (entry?.topic?.description) parts.push(note(entry.topic.description, 'mem-view-desc'));

    if (entry && !entry.exists) {
      mode.disabled = true;
      actions.querySelectorAll('button')[1].disabled = true;
      parts.push(note('아직 없는 파일입니다.', 'mem-empty'));
      return $view.replaceChildren(...parts);
    }
    const issues = findingsOf(path);
    if (issues.length) {
      const list = make('div', 'mem-issues');
      for (const f of issues) list.append(findingRow(f));
      parts.push(list);
    }
    if (fileError) parts.push(note(fileError, 'mem-empty'));
    else if (!file || !sameFile(file.path, path)) parts.push(note('읽는 중…', 'mem-empty'));
    else {
      if (file.rule) parts.push(ruleBox(path, file.rule));
      if (file.lossy) parts.push(note('UTF-8이 아닌 문자가 있어 일부가 �로 표시됩니다.', 'mem-warn'));
      if (file.clipped) parts.push(note('파일이 커서 앞부분만 표시합니다.', 'mem-warn'));
      if (file.cut && !asRaw) parts.push(note(`${file.cut.line}번째 줄부터는 세션을 시작할 때 읽히지 않습니다 (${file.cut.reason}). 잘리는 위치는 [원문]에서 확인할 수 있습니다.`, 'mem-warn'));
      const body = asRaw ? rawView(file, issues, jump) : preview(file);
      parts.push(body);
      if (file.imports.length) parts.push(importBox(file.imports));
      // 같은 파일을 다시 그릴 때(사용 기록을 센 뒤 등)는 보던 자리를 지킨다.
      const keep = sameFile(drawnPath, path) ? viewScroll || $view.scrollTop : 0;
      viewScroll = 0;
      $view.replaceChildren(...parts);
      drawnPath = path;
      if (jump) {
        const target = body.querySelector(`.mem-line[data-no="${jump}"]`);
        if (target) { target.classList.add('flash'); target.scrollIntoView({ block: 'center' }); }
        else setStatus(`${jump}번째 줄을 찾지 못했습니다(파일이 바뀌었을 수 있습니다).`);
        jump = 0; // 한 번만 데려간다: 다시 그릴 때마다 그 줄로 끌려가지 않게.
      } else $view.scrollTop = keep;
      if (kept?.kind === 'check') { backTo(kept); kept = null; } // 경로 확인 칸은 파일을 읽은 뒤에야 그려진다
      return undefined;
    }
    drawnPath = '';
    return $view.replaceChildren(...parts);
  }

  /** 서식 있게 보기. 글 속의 링크는 다른 메모리 파일을 가리킬 때만 따라간다. */
  function preview(f) {
    const body = make('div', 'reader-body mem-preview');
    body.innerHTML = renderMarkdown(f.text);
    body.addEventListener('click', (ev) => {
      const link = ev.target.closest?.('[data-href]');
      if (!link) return;
      ev.preventDefault();
      const href = link.dataset.href || '';
      if (href.startsWith('#')) return;
      if (/^[a-z][a-z0-9+.-]+:/i.test(href)) return void setStatus(`외부 링크는 여기서 열지 않습니다: ${href}`);
      let relative = href.replace(/#.*$/, '');
      try { relative = decodeURIComponent(relative); } catch { /* 그대로 쓴다 */ }
      const target = resolvePath(dirOf(f.path), relative);
      const entry = entryOf(target);
      if (entry?.exists) open(entry.path);
      else setStatus(`메모리 파일이 아니거나 없는 파일입니다: ${target}`);
    });
    return body;
  }

  /** 줄 번호와 함께 원문 보기: Claude가 읽지 않는 줄(주석, 잘린 뒤)과 문제가 있는 줄을 표시한다. */
  function rawView(f, issues, target = 0) {
    const body = make('div', 'mem-raw');
    // 줄은 본체(Rust의 lines)와 같게 나눈다: \n으로 나누고 줄 끝의 \r만 뗀다. 파일 맨 앞의 BOM은 보이지 않게 뗀다.
    const lines = f.text.replace(/^\uFEFF/, '').split('\n').map((line) => (line.endsWith('\r') ? line.slice(0, -1) : line));
    if (lines.length > 1 && lines[lines.length - 1] === '') lines.pop();
    const skipped = new Set(f.comments);
    const rank = { error: 0, warn: 1, info: 2 };
    const marks = new Map(); // 줄 → { severity, words }
    for (const issue of issues) {
      if (!issue.line) continue;
      const had = marks.get(issue.line);
      const words = had ? `${had.words}\n${issue.message}` : issue.message;
      marks.set(issue.line, { severity: had && rank[had.severity] <= rank[issue.severity] ? had.severity : issue.severity, words });
    }
    // 긴 파일은 MAX_LINES줄만 그린다. 그보다 뒤의 줄을 보러 왔으면 그 줄 둘레를 그린다.
    const first = target > MAX_LINES ? Math.max(1, Math.min(target - Math.floor(MAX_LINES / 2), lines.length - MAX_LINES + 1)) : 1;
    const shown = Math.min(lines.length, first + MAX_LINES - 1);
    if (first > 1) body.append(note(`${count(first)}번째 줄부터 표시합니다. 전체는 [문서로 열기]로 보세요.`));
    for (let no = first; no <= shown; no += 1) {
      if (f.cut && no === f.cut.line) body.append(make('div', 'mem-cut', `여기부터는 세션을 시작할 때 읽히지 않습니다 (${f.cut.reason})`));
      const line = make('div', 'mem-line');
      line.dataset.no = no;
      if (skipped.has(no)) { line.classList.add('skip'); line.title = 'Claude가 읽지 않는 주석입니다'; }
      if (f.cut && no >= f.cut.line) line.classList.add('skip');
      const mark = marks.get(no);
      if (mark) { line.classList.add(mark.severity); line.title = mark.words; }
      line.append(make('span', 'mem-no', String(no)), make('span', 'mem-code', lines[no - 1]));
      body.append(line);
    }
    if (lines.length > shown) body.append(note(`${count(shown)}번째 줄까지만 표시합니다(전체 ${count(lines.length)}줄). 전체는 [문서로 열기]로 보세요.`));
    return body;
  }

  /** 규칙 파일: 어느 파일을 다룰 때 읽히는지와, 경로를 적어 확인하는 칸. */
  function ruleBox(path, rule) {
    const node = make('div', 'mem-rule');
    if (!rule.patterns.length) {
      node.append(note('paths가 없는 규칙입니다. 매 세션 읽힙니다.'));
      return node;
    }
    const chips = make('div', 'mem-chips');
    chips.append(make('span', 'mem-rule-label', '적용 대상'), ...rule.patterns.map((pattern) => make('code', '', pattern)));
    node.append(chips);
    for (const problem of rule.errors) node.append(note(problem, 'mem-warn'));
    const check = make('div', 'mem-check');
    const input = make('input', '');
    Object.assign(input, { placeholder: '파일 경로를 입력하고 Enter (예: src\\main.rs)', spellcheck: false, autocomplete: 'off' });
    if (sameFile(checkText.path, path)) input.value = checkText.value;
    input.oninput = () => { checkText = { path, value: input.value }; };
    watchTyping(input);
    const answer = make('span', 'mem-check-answer');
    input.onkeydown = async (ev) => {
      if (ev.key !== 'Enter' || !input.value.trim()) return;
      try {
        const applies = await invoke('memory_rule_applies', { cwd: root, path, target: input.value.trim() });
        answer.textContent = applies ? '이 규칙이 적용됩니다' : '적용되지 않습니다';
        answer.className = `mem-check-answer ${applies ? 'ok' : 'no'}`;
      } catch (err) {
        answer.textContent = String(err);
        answer.className = 'mem-check-answer no';
      }
    };
    check.append(make('span', 'mem-rule-label', '확인'), input, answer);
    node.append(check);
    return node;
  }

  /** 이 파일이 끌어오는 파일(@경로). */
  function importBox(list) {
    const node = card('가져오는 파일 (@import)');
    for (const entry of list) {
      const state = !entry.exists ? '파일 없음' : entry.cycle ? '순환 참조 — 건너뜀' : entry.truncated ? '최대 깊이 — 이 파일의 import는 따라가지 않음' : '';
      const line = make('button', 'mem-plan');
      line.style.paddingLeft = `${8 + (entry.depth - 1) * 16}px`;
      line.title = entry.shown;
      if (!entry.exists || entry.cycle) line.classList.add('missing');
      line.append(make('span', 'mem-plan-title', `@${entry.raw}`), ...(state ? [badge(state, 'warn')] : []), make('span', 'mem-finding-where', `${entry.line}번째 줄`));
      line.onclick = () => (entry.opens ? open(entry.path) : setStatus(state || '세션을 시작할 때 읽히지 않는 파일이라 여기서 열지 않습니다.'));
      node.append(line);
    }
    return node;
  }

  // ── 점검
  function auditPage() {
    const audit = make('div', 'mem-audit');
    const tools = make('div', 'mem-tools');
    for (const [id, label] of SEVERITIES) {
      const b = button(`${label} ${count(severityCount(id))}`, `${label} 표시·숨기기`, () => {
        if (hidden.has(id)) hidden.delete(id); else hidden.add(id);
        draw();
        onChange();
      });
      b.className = `mem-toggle ${id}${hidden.has(id) ? '' : ' on'}`;
      tools.append(b);
    }
    tools.append(
      make('span', 'mem-spacer'),
      button('Markdown으로 복사', '표시된 점검 결과를 Markdown 표로 복사', () => invoke('memory_report', { cwd: root, skip: [...hidden] })
        .then((report) => invoke('clipboard_write', { text: report }))
        .then(() => setStatus('점검 결과를 복사했습니다.'))
        .catch((err) => setStatus(String(err)))),
    );
    audit.append(tools);
    const shown = shownFindings();
    if (!data.findings.length) audit.append(note('문제를 찾지 못했습니다.', 'mem-empty'));
    else if (!shown.length) audit.append(note('숨긴 수준의 문제만 있습니다.', 'mem-empty'));
    // 파일마다 한 묶음으로, 오류가 있는 파일부터.
    const groups = new Map();
    for (const f of shown) {
      if (!groups.has(f.path)) groups.set(f.path, []);
      groups.get(f.path).push(f);
    }
    const rank = { error: 0, warn: 1, info: 2 };
    const worst = (list) => Math.min(...list.map((f) => rank[f.severity]));
    for (const [, list] of [...groups].sort((a, b) => worst(a[1]) - worst(b[1]))) {
      const group = card(list[0].name, make('span', 'mem-card-note', list[0].shown));
      for (const f of list) group.append(findingRow(f));
      audit.append(group);
    }

    // 대화에서 되풀이한 문장(사용 기록을 센 뒤에만).
    const talk = card('대화에서 반복한 문장', usageLine());
    if (!usage) talk.append(note('[사용 기록 집계]를 누르면 여러 대화에서 반복해 입력한 문장을 찾습니다. 이런 문장은 지시(CLAUDE.md)에 추가하는 것이 좋습니다.'));
    else if (!usage.repeated.length) talk.append(note('세 번 넘게 반복한 문장이 없습니다.'));
    for (const saying of usage?.repeated || []) {
      const line = make('div', 'mem-saying');
      line.append(
        make('span', 'mem-finding-text', saying.text),
        make('span', 'mem-finding-where', `대화 ${count(saying.sessions)}개`),
        button('복사', '이 문장 복사', () => invoke('clipboard_write', { text: saying.text }).then(() => setStatus('복사했습니다.')).catch((err) => setStatus(String(err)))),
      );
      talk.append(line);
    }
    audit.append(talk);
    return audit;
  }

  // ── 찾은 결과
  function findPage() {
    const found = make('div', 'mem-audit');
    const head = make('div', 'mem-tools');
    const words = hits.error ? `검색하지 못했습니다: ${hits.error}` : hits.hits.length ? `"${query}" — ${count(hits.hits.length)}곳${hits.full ? ' (더 있음)' : ''}` : `"${query}" — 검색 결과가 없습니다`;
    head.append(make('span', 'mem-card-title', words), make('span', 'mem-spacer'), button('닫기', '검색 닫기 (Esc)', clearFind));
    found.append(head);
    let group = null, last = '';
    for (const hit of hits.hits) {
      if (!sameFile(hit.path, last)) {
        last = hit.path;
        group = card(hit.title || hit.path.replace(/^.*[\\/]/, ''));
        found.append(group);
      }
      const line = make('button', 'mem-hit');
      const body = make('span', 'mem-finding-text');
      // 맞은 자리를 강조한다. 긴 줄은 맞은 자리 둘레만 보인다.
      const from = Math.max(0, hit.from - 60);
      body.append(from ? '…' : '', ...marked(hit.text.slice(from, hit.to + 200)));
      line.append(make('span', 'mem-finding-where', hit.line ? `${hit.line}번째 줄` : '이름'), body);
      line.onclick = () => open(hit.path, hit.line);
      group.append(line);
    }
    return found;
  }

  const ready = load().then(() => onChange());

  return {
    ready,
    focus: () => $body.focus({ preventScroll: true }),
    title: () => '메모리 관리',
    // 사용 기록이 있어야 뜻이 있는 정렬·필터(많이 읽힌 순, 안 읽힌 메모리)는 적지 않는다: 다시 켜면 사용 기록이 없다.
    state: () => ({
      root, page, rule: picked.rules || undefined, memory: picked.memories || undefined, raw,
      sort: sort === 'reads' ? 'modified' : sort, show: show === 'unread' ? 'all' : show, hide: [...hidden],
    }),
    /** 지금 바로 다시 읽는다(F5). */
    reload: () => load(),
    /** 메모리를 보는 폴더. */
    root: () => root,
    /** 그 파일이 이 화면이 보여 주는 메모리 파일인지(지시, 규칙, 메모리 폴더의 파일). */
    shows: (path) => {
      if (!data) return false;
      const key = pathKey(path);
      const under = (dir) => !!dir && key.startsWith(`${pathKey(dir).replace(/\\+$/, '')}\\`);
      // 메모리 폴더의 파일, 분석에 든 파일(끌려오는 파일 포함), 자동 메모리를 켜고 끄는 설정 파일.
      if (under(data.memoryDir)) return true;
      if (data.entries.some((e) => pathKey(e.path) === key) || data.plan.some((r) => pathKey(r.path) === key)) return true;
      const settings = data.auto.layers.map((layer) => layer.file).filter(Boolean);
      if (settings.some((file) => pathKey(file) === key)) return true;
      // 새로 생긴 지시·규칙 파일: 이 프로젝트의 것(이 폴더의 위아래)과 설정 폴더의 것만. 다른 프로젝트의 CLAUDE.md는 아니다.
      const isDoc = /(^|\\)claude(\.local)?\.md$/.test(key);
      const isRule = /\\rules\\.+\.md$/.test(key);
      if (!isDoc && !isRule) return false;
      // 설정 폴더(프로젝트의 .claude, 사용자 설정 폴더 — 이름이 .claude가 아닐 수 있다)의 지시와 규칙.
      if (settings.some((file) => under(dirOf(file)))) return true;
      const above = `${pathKey(data.workDir)}\\`.startsWith(`${dirOf(key)}\\`);
      return isDoc && (under(data.workDir) || under(data.gitRoot) || above);
    },
    /** 메모리 파일이 밖에서 고쳐졌다(같은 워크스페이스의 Claude 세션): 잇달아 고쳐도 한 번만 다시 읽는다. */
    refresh: () => {
      clearTimeout(refreshTimer);
      refreshTimer = setTimeout(() => { if (!disposed) load(); }, 400);
    },
    close: async () => true,
    dispose: () => {
      disposed = true;
      clearTimeout(findTimer);
      clearTimeout(refreshTimer);
    },
  };
}
