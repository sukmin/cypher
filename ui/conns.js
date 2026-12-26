// 접속 정보 보기·내보내기·가져오기: S3 접속 정보, SSH 서버, DB·OpenSearch 접속 정보를 다른 PC로 옮긴다(앱의 conn_io.rs).
//
// 네 종류는 따로 다룬다(한 번에 한 종류). 설정 → "접속 정보…" 창이 네 종류의 저장한 접속 정보를 보여 주고, 종류마다
// [가져오기…]·[내보내기…]가 있다. S3 화면, SSH 접속 창, DB 화면, OpenSearch 화면의 버튼은 그 종류만 다룬다.
// 내보내기는 두 가지를 준다: 암호화된 접속 정보와, 그것을 여는 암호화 토큰(32글자). 암호화된 접속 정보는 파일로 저장하거나,
// 파일 없이 한 줄 텍스트(cypher-conn:…:end)로 받아 클립보드·메신저로 옮긴다. 토큰은 어디에도 저장하지 않고 내보내기를 마친
// 창에서 한 번만 보인다. 가져오기는 그 파일(또는 붙여 넣은 텍스트)과 토큰을 함께 받아야 한다(한쪽만으로는 열리지 않는다).
// 둘을 서로 다른 길로 전달하면 옮기는 동안 키와 비밀번호가 지켜진다.
// - 잠금 비밀번호로 잠근 S3 접속 정보는 여기서 그 비밀번호를 받아야 키를 넣는다(비워 두면 키 없이 내보낸다).
// - 가져오기는 파일을 열어 무엇이 들어올지 먼저 보여 주고, [가져오기]를 누르면 저장한다. 같은 것(S3는 이름과 주소,
//   SSH는 주소·포트·사용자 이름, DB는 이름과 서버·계정, OpenSearch는 이름·주소·사용자 이름)이 있으면 덮어쓰고, 없으면 추가한다. 키와 비밀번호는 이 PC의
//   Windows 계정으로 다시 암호화한다. 예전 판이 S3와 SSH를 함께 담은 파일에서도 고른 종류만 가져온다.
// - 키와 비밀번호는 화면으로 오지 않는다(파일을 읽고 쓰는 것은 앱이 한다). 화면에 오는 비밀은 내보낸 토큰뿐이다.
// - 이 PC의 파일만 읽는다: 목록을 보거나 내보내고 가져온다고 저장소·서버·DB에 접속하지 않는다.

let api = null; // { invoke, make, openPopup, setStatus }
const listeners = new Set();

export function initConns(given) {
  api = given;
}

/** 가져오기를 마치면 부를 함수(종류: 's3'·'ssh'·'db'·'opensearch')를 단다(접속 정보 목록을 다시 읽게). 떼는 함수를 돌려준다. */
export function onConnsImported(fn) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

const count = (n) => Number(n || 0).toLocaleString('ko-KR');

const DB_KINDS = { oracle: 'Oracle', mysql: 'MySQL', sqlite: 'SQLite' };
const DB_PORTS = { oracle: 1521, mysql: 3306 };
/** DB 접속 정보가 어디에 누구로 접속하는지(DB 화면의 표기와 같다). */
function dbPlace(conn) {
  if (conn.kind === 'sqlite') return conn.database;
  if (conn.url) return conn.url;
  const port = conn.port || DB_PORTS[conn.kind] || '';
  if (conn.kind === 'oracle') return `${conn.user}@${conn.host}:${port}${conn.sid ? ':' : '/'}${conn.service}`;
  return `${conn.user}@${conn.host}:${port}${conn.database ? `/${conn.database}` : ''}`;
}
const sshAccount = (host, target) => `${host.user ? `${host.user}@` : ''}${target}${host.port ? `:${host.port}` : ''}`;

/**
 * 종류마다: 이름, 기호, 저장한 것을 읽는 법, 목록 한 줄에 보일 것({ name, note, warn }).
 * 읽는 명령은 이 PC의 금고 파일만 읽는다.
 */
const KINDS = {
  s3: {
    label: 'S3 접속 정보', icon: '⛁',
    load: () => api.invoke('s3_conns'),
    row: (conn) => ({
      name: conn.name,
      note: [conn.endpoint, conn.bucket ? `버킷 ${conn.bucket}` : '', conn.locked ? '잠금 비밀번호' : '', conn.has_keys === false ? '키 없음' : '', conn.insecure ? '인증서 확인 안 함' : ''],
    }),
    secrets: () => '',
  },
  ssh: {
    label: 'SSH 서버', icon: '⇌',
    load: () => api.invoke('ssh_saved').then((listed) => listed.hosts || []),
    row: (host) => {
      const account = sshAccount(host, host.target);
      const named = host.name && host.name !== host.target;
      return { name: named ? host.name : account, note: [named ? account : '', host.has_password ? '비밀번호 저장됨' : ''] };
    },
    secrets: (list) => {
      const n = list.filter((host) => host.has_password).length;
      return n ? ` (비밀번호 ${count(n)}개)` : '';
    },
  },
  db: {
    label: 'DB 접속 정보', icon: '⛃',
    load: () => api.invoke('db_conns'),
    row: (conn) => ({
      name: conn.name || (conn.kind === 'sqlite' ? String(conn.database).split(/[\\/]/).pop() : conn.host ? `${conn.user}@${conn.host}` : conn.user),
      note: [DB_KINDS[conn.kind] || conn.kind, dbPlace(conn), conn.read_only ? '읽기 전용' : '', conn.has_password ? '비밀번호 저장됨' : ''],
    }),
    secrets: (list) => {
      const n = list.filter((conn) => conn.has_password).length;
      return n ? ` (비밀번호 ${count(n)}개)` : '';
    },
  },
  opensearch: {
    label: 'OpenSearch 접속 정보', icon: '⌕',
    load: () => api.invoke('os_conns'),
    row: (conn) => ({
      name: conn.name || conn.url,
      note: [conn.name ? conn.url : '', conn.user, conn.read_only ? '읽기 전용' : '', conn.insecure ? '인증서 확인 안 함' : '', conn.has_password ? '비밀번호 저장됨' : ''],
    }),
    secrets: (list) => {
      const n = list.filter((conn) => conn.has_password).length;
      return n ? ` (비밀번호 ${count(n)}개)` : '';
    },
  },
};
const ORDER = ['s3', 'ssh', 'db', 'opensearch'];

/** 목록 한 줄(이름과 덧붙임). `state`가 있으면 앞에 붙인다(가져오기의 추가·덮어쓰기). */
function rowOf(kind, { name, note, warn }, state = null) {
  const { make } = api;
  const row = make('div', `conns-row${warn ? ' warn' : ''}${state?.replace ? ' replace' : ''}`);
  if (state) row.append(make('span', 'conns-state', state.text));
  const text = note.filter(Boolean).join(' · ');
  row.append(make('span', 'conns-name', `${KINDS[kind].icon} ${name}`), make('span', 'conns-note', text));
  row.title = `${name}${text ? ` — ${text}` : ''}`;
  return row;
}

/**
 * 창이 닫힐 때 한 번 부른다(이 창의 내용이 아직 보이고 있으면 다음 닫힘을 기다린다: 닫힘 알림은 늦게 올 수 있다).
 * 팝업은 하나를 돌려 쓴다: 이 창이 닫히기 전에 다른 창(상단 메뉴 등)이 그 자리를 차지했으면 `fn(true)`로 부른다.
 * 그때는 사용자가 다른 일을 시작한 것이므로 부른 쪽이 창을 다시 열지 않는다.
 */
function whenClosed(node, fn) {
  const dialog = document.getElementById('popup');
  const onClose = () => {
    if (dialog.open && node.isConnected) { dialog.addEventListener('close', onClose, { once: true }); return; }
    fn(!node.isConnected);
  };
  dialog.addEventListener('close', onClose, { once: true });
}

/** 비밀(토큰)이 든 칸: 고른 글을 Ctrl+C·잘라내기·오른쪽 클릭으로 복사해도 클립보드 기록과 클라우드 동기화에 남기지 않는다. */
function guardCopy(input) {
  const onCopy = (ev) => {
    const picked = input.value.slice(input.selectionStart ?? 0, input.selectionEnd ?? 0);
    ev.preventDefault();
    if (!picked) return;
    api.invoke('clipboard_write_secret', { text: picked })
      .then(() => api.setStatus('암호화 토큰을 복사했습니다.'))
      .catch((err) => api.setStatus(String(err)));
  };
  input.addEventListener('copy', onCopy);
  input.addEventListener('cut', onCopy);
}

// ───────────────────────── 설정 → 접속 정보 ─────────────────────────

/**
 * 저장한 접속 정보를 종류별로 보여 주는 창(설정 → "접속 정보…"). 종류마다 [가져오기…]·[내보내기…]가 있다.
 * 보기만 한다: 추가·편집·삭제는 각 화면에서 한다.
 */
export async function showConnections() {
  const { make, openPopup } = api;
  // 한 종류를 읽지 못해도 나머지는 보인다.
  const loaded = await Promise.all(ORDER.map((kind) => KINDS[kind].load().then((list) => ({ list }), (err) => ({ list: [], error: String(err) }))));
  const nodes = [];
  let close = () => {};
  ORDER.forEach((kind, at) => {
    const spec = KINDS[kind];
    const { list, error } = loaded[at];
    const head = make('div', 'conns-head');
    const bring = make('button', '', '가져오기…');
    bring.title = `암호화된 파일(또는 텍스트)과 토큰으로 ${spec.label} 가져오기`;
    bring.onclick = async () => { if (await importConnections(kind) !== null) showConnections(); };
    const send = make('button', '', '내보내기…');
    send.title = `${spec.label}를 암호화해 내보내기(파일이나 텍스트)`;
    send.disabled = !list.length;
    send.onclick = () => exportConnections(kind, showConnections);
    head.append(make('b', '', `${spec.label} ${count(list.length)}개`), bring, send);
    nodes.push(head);
    if (error) nodes.push(make('p', 'form-problem', error));
    const box = make('div', 'conns-list conns-saved');
    if (list.length) for (const one of list) box.append(rowOf(kind, spec.row(one)));
    else if (!error) box.append(make('div', 'conns-row conns-none', '저장한 항목이 없습니다.'));
    nodes.push(box);
  });
  const ok = make('button', 'ssh-go', '닫기');
  ok.onclick = () => close();
  const buttons = make('div', 'ssh-buttons');
  buttons.append(ok);
  nodes.push(
    make('p', 'note', '키와 비밀번호는 Windows 계정으로 암호화해 이 PC에 저장합니다. 추가·편집·삭제는 각 화면에서 합니다.'),
    buttons,
  );
  close = openPopup('접속 정보', nodes);
}

// ───────────────────────── 내보내기 ─────────────────────────

/**
 * 접속 정보 한 종류(`kind`: 's3'·'ssh'·'db'·'opensearch')를 내보내는 창. `after`가 있으면 창(내보내기 창이나 마친 창)을 닫은 뒤 부른다
 * (설정의 접속 정보 창으로 돌아갈 때).
 */
export async function exportConnections(kind, after = null) {
  const { invoke, make, openPopup, setStatus } = api;
  const spec = KINDS[kind];
  if (!spec) return;
  let list = [];
  try {
    list = await spec.load();
  } catch (err) {
    setStatus(String(err));
    return;
  }
  if (!list.length) { setStatus(`내보낼 ${spec.label}가 없습니다.`); return; }
  const box = make('div', 'conns-list');
  box.append(make('div', 'menu-caption', `${spec.label} ${count(list.length)}개${spec.secrets(list)}`));
  for (const one of list) box.append(rowOf(kind, spec.row(one)));

  // 잠금 비밀번호로 잠근 S3 접속 정보: 비밀번호를 받아야 키를 풀어 넣는다.
  const locked = kind === 's3' ? list.filter((conn) => conn.locked && conn.has_keys !== false) : [];
  const unlockFields = locked.map((conn) => {
    const row = make('label', 'ssh-field');
    const input = make('input');
    Object.assign(input, { type: 'password', placeholder: '잠금 비밀번호 (비우면 키 없이)', autocomplete: 'off', spellcheck: false });
    row.append(make('span', '', conn.name), input);
    row.title = conn.endpoint;
    return { conn, row, input };
  });
  const unlockBox = make('div', 'ssh-form');
  if (unlockFields.length) unlockBox.append(make('div', 'menu-caption', '잠금 비밀번호를 설정한 S3 접속 정보'), ...unlockFields.map((field) => field.row));

  const problem = make('p', 'form-problem', '');
  const toFile = make('button', 'ssh-go', '파일로 저장…');
  const toText = make('button', '', '텍스트로 내보내기');
  toText.title = '파일 없이 암호화된 텍스트로 내보내기(클립보드·메신저 전달용)';
  const cancel = make('button', '', '취소');
  const buttons = make('div', 'ssh-buttons');
  buttons.append(toFile, toText, cancel);
  const note = make('p', 'note', '암호화된 파일(또는 텍스트)과 암호화 토큰을 만듭니다. 가져올 때 둘 다 필요합니다.');
  const close = openPopup(`${spec.label} 내보내기`, [box, unlockBox, note, problem, buttons]);
  cancel.onclick = () => close();
  // 닫히면 적어 둔 잠금 비밀번호를 지운다. 마친 창으로 넘어간 것이면(내용이 바뀜) 돌아가기는 그 창이 맡는다.
  whenClosed(box, (replaced) => {
    for (const field of unlockFields) field.input.value = '';
    if (!replaced) after?.();
  });
  let busy = false;
  const go = async (text) => {
    if (busy) return;
    problem.textContent = '';
    const unlock = {};
    for (const field of unlockFields) if (field.input.value) unlock[field.conn.id] = field.input.value;
    busy = true;
    toFile.disabled = toText.disabled = true;
    try {
      const done = await invoke('conns_export', { kind, unlock, text });
      if (!done) return; // 저장할 곳을 고르지 않았다: 창은 그대로 둔다(적은 잠금 비밀번호도).
      for (const field of unlockFields) field.input.value = '';
      setStatus(`${spec.label} ${count(done.count)}개를 내보냈습니다${done.path ? `: ${done.path}` : '(텍스트).'}`);
      showToken(kind, done, after);
    } catch (err) {
      if (problem.isConnected) problem.textContent = String(err);
      else setStatus(String(err));
    } finally {
      busy = false;
      toFile.disabled = toText.disabled = false;
    }
  };
  toFile.onclick = () => go(false);
  toText.onclick = () => go(true);
}

/** 내보내기를 마친 창: 파일 자리(또는 암호화된 텍스트)와 암호화 토큰(이 창에서만 보인다). */
function showToken(kind, done, after = null) {
  const { invoke, make, openPopup, setStatus } = api;
  const token = make('input', 'conns-token');
  Object.assign(token, { value: done.token, readOnly: true, spellcheck: false });
  // 칸에서 직접 복사해도 [토큰 복사]와 같은 길로 나간다. 처음부터 골라 두지는 않는다.
  guardCopy(token);
  const copy = make('button', '', '토큰 복사');
  copy.onclick = () => invoke('clipboard_write_secret', { text: done.token })
    .then(() => setStatus('암호화 토큰을 복사했습니다.'))
    .catch((err) => setStatus(String(err)));
  const tokenRow = make('div', 'ssh-field');
  tokenRow.append(make('span', '', '암호화 토큰'), token, copy);
  // 파일로 냈으면 그 자리, 텍스트로 냈으면 그 텍스트(암호화된 것이라 보통 복사로 옮긴다).
  const fileRow = make('div', 'ssh-field');
  const sealed = make('textarea', 'conns-text');
  if (done.text) {
    Object.assign(sealed, { value: done.text, readOnly: true, spellcheck: false, rows: 4 });
    sealed.onfocus = () => sealed.select();
    const copyText = make('button', '', '텍스트 복사');
    copyText.onclick = () => invoke('clipboard_write', { text: done.text })
      .then(() => setStatus('암호화된 텍스트를 복사했습니다. 토큰은 따로 복사해 다른 경로로 전달하세요.'))
      .catch((err) => setStatus(String(err)));
    fileRow.classList.add('top');
    fileRow.append(make('span', '', '텍스트'), sealed, copyText);
  } else {
    fileRow.append(make('span', '', '파일'), make('span', 'conns-file', done.path));
  }
  const nodes = [
    make('div', 'ssh-form', ''),
    make('p', 'note conns-warning', done.text
      ? '닫으면 텍스트와 토큰을 다시 볼 수 없습니다. 둘 다 복사해, 서로 다른 경로로 전달하세요.'
      : '토큰은 다시 볼 수 없습니다. 복사해 두고, 파일과 다른 경로로 전달하세요.'),
  ];
  nodes[0].append(fileRow, tokenRow);
  if (done.missing.length) {
    const list = make('div', 's3-conflicts');
    for (const line of done.missing) list.append(make('div', '', line));
    nodes.push(make('div', 'menu-caption', '키나 비밀번호 없이 내보낸 항목'), list);
  }
  const ok = make('button', 'ssh-go', '닫기');
  const row = make('div', 'ssh-buttons');
  row.append(ok);
  nodes.push(row);
  const close = openPopup(`${KINDS[kind].label} ${count(done.count)}개를 내보냈습니다`, nodes);
  // 닫을 때 화면에 남은 토큰을 지운다.
  const forget = () => { token.value = ''; done.token = ''; sealed.value = ''; };
  ok.onclick = () => close();
  whenClosed(token, (replaced) => { forget(); if (!replaced) after?.(); });
  ok.focus();
}

// ───────────────────────── 가져오기 ─────────────────────────

/** 가져오기 미리 보기의 한 줄에 보일 것. */
const PREVIEW_ROWS = {
  s3: (conn) => ({
    name: conn.name,
    note: [conn.endpoint, conn.keys ? '' : '키 없음', conn.unlocks ? '잠금 비밀번호 해제' : '', conn.insecure ? '인증서 확인 안 함' : ''],
    warn: conn.unlocks || conn.insecure,
  }),
  ssh: (host) => {
    const account = sshAccount(host, host.host);
    return { name: host.name || account, note: [host.name ? account : '', host.password ? '비밀번호 있음' : ''] };
  },
  db: (conn) => ({
    name: conn.name,
    note: [
      DB_KINDS[conn.kind] || conn.kind, conn.place, conn.read_only ? '읽기 전용' : '', conn.password ? '비밀번호 있음' : '', conn.props ? '추가 속성 있음' : '',
      conn.loosens ? '읽기 전용 해제' : '', conn.drops_password ? '저장한 비밀번호 삭제' : '',
    ],
    // 덮어쓰면 지금의 보호가 풀리거나 저장해 둔 비밀번호가 지워지는 줄은 눈에 띄게 한다.
    warn: conn.loosens || conn.drops_password,
  }),
  opensearch: (conn) => ({
    name: conn.name || conn.url,
    note: [
      conn.name ? conn.url : '', conn.user, conn.read_only ? '읽기 전용' : '', conn.password ? '비밀번호 있음' : '', conn.insecure ? '인증서 확인 안 함' : '',
      conn.loosens ? '읽기 전용 해제' : '', conn.drops_password ? '저장한 비밀번호 삭제' : '',
    ],
    warn: conn.insecure || conn.loosens || conn.drops_password,
  }),
};
const SAME = {
  s3: '같은 이름·주소의 S3 접속 정보는 덮어씁니다(여러 개면 키가 같은 것만). ',
  ssh: '같은 계정(주소·포트·사용자 이름)의 SSH 서버는 덮어씁니다. ',
  db: '같은 이름·서버·계정의 DB 접속 정보는 덮어씁니다. ',
  opensearch: '같은 이름·주소·사용자의 OpenSearch 접속 정보는 덮어씁니다. ',
};

/**
 * 접속 정보 한 종류(`kind`: 's3'·'ssh'·'db'·'opensearch') 가져오기: 암호화된 파일(또는 붙여 넣은 텍스트)과 암호화 토큰을 받아 열고, 무엇이 들어올지 보여 준 뒤
 * [가져오기]를 누르면 저장한다. 창이 닫힐 때 끝나는 약속을 돌려준다: 가져왔으면 참, 아니면 거짓,
 * 닫히기 전에 다른 창이 그 자리를 차지했으면 null(부른 쪽은 제 창을 다시 열지 않는다).
 */
export function importConnections(kind) {
  const { invoke, make, openPopup, setStatus } = api;
  const spec = KINDS[kind];
  if (!spec) return Promise.resolve(false);
  let path = '';
  const fileName = make('span', 'conns-file dim', '선택한 파일 없음');
  const pick = make('button', '', '파일 선택…');
  const fileRow = make('div', 'ssh-field');
  fileRow.append(make('span', '', '파일'), fileName, pick);
  // 파일 대신 암호화된 텍스트를 붙여 넣어도 된다(적혀 있으면 이것을 쓴다).
  const pasteRow = make('label', 'ssh-field top');
  const pasted = make('textarea', 'conns-text');
  Object.assign(pasted, { placeholder: '또는 암호화된 텍스트 붙여넣기 (cypher-conn:…)', spellcheck: false, rows: 3 });
  pasteRow.append(make('span', '', '텍스트'), pasted);
  const tokenRow = make('label', 'ssh-field');
  const token = make('input', 'conns-token');
  Object.assign(token, { type: 'password', placeholder: '내보낼 때 받은 32자', autocomplete: 'off', spellcheck: false });
  tokenRow.append(make('span', '', '암호화 토큰'), token);
  const form = make('div', 'ssh-form');
  form.append(fileRow, pasteRow, tokenRow);
  const body = make('div', 'conns-body');
  const problem = make('p', 'form-problem', '');
  const go = make('button', 'ssh-go', '열기');
  const cancel = make('button', '', '취소');
  const buttons = make('div', 'ssh-buttons');
  buttons.append(go, cancel);
  const close = openPopup(`${spec.label} 가져오기`, [
    make('p', 'note', `${spec.label}를 내보낼 때 만든 암호화된 파일(또는 텍스트)과 암호화 토큰을 입력하세요.`),
    form, body, problem, buttons,
  ]);
  let imported = false;
  let working = Promise.resolve(); // 하고 있는 열기·가져오기(닫혀도 끝난 뒤에 결과를 알린다)
  let edits = 0;                   // 파일·텍스트·토큰을 바꾼 횟수(여는 사이에 바뀌었으면 그 결과를 버린다)
  const finished = new Promise((resolve) => whenClosed(form, (replaced) => {
    token.value = '';
    pasted.value = '';
    working.then(() => resolve(replaced ? null : imported));
  }));
  cancel.onclick = () => close();
  let seen = null; // 연 결과(미리 보기). 있으면 [가져오기]가 저장한다.
  const reset = () => { seen = null; body.replaceChildren(); go.textContent = '열기'; go.className = 'ssh-go'; };
  const changed = () => { edits += 1; if (seen) reset(); };
  pick.onclick = async () => {
    const chosen = await invoke('conns_import_pick').catch(() => null);
    if (!chosen) return;
    path = chosen;
    pasted.value = '';
    showSource();
    changed();
    token.focus();
  };
  /** 무엇을 열지 보인다: 붙여 넣은 텍스트가 있으면 그것, 없으면 고른 파일. */
  function showSource() {
    const usingText = !!pasted.value.trim();
    fileName.textContent = usingText ? '붙여넣은 텍스트 사용' : path || '선택한 파일 없음';
    fileName.classList.toggle('dim', usingText || !path);
    fileName.title = usingText ? '' : path;
  }
  pasted.addEventListener('input', () => { showSource(); changed(); });
  token.addEventListener('input', changed);
  token.addEventListener('keydown', (ev) => { if (ev.key === 'Enter' && !ev.isComposing) { ev.preventDefault(); go.click(); } });

  const tell = () => { for (const fn of listeners) { try { fn(kind); } catch { /* 목록 새로 읽기 실패는 그 화면이 알린다 */ } } };
  let busy = false;
  go.onclick = () => { if (!busy) working = work(); };
  async function work() {
    if (busy) return;
    problem.textContent = '';
    // 붙여 넣은 텍스트가 있으면 그것을, 없으면 고른 파일을 연다.
    const text = pasted.value.trim() ? pasted.value : null;
    if (!text && !path) { problem.textContent = '파일을 선택하거나 암호화된 텍스트를 붙여넣으세요.'; pick.focus(); return; }
    if (!token.value.trim()) { problem.textContent = '암호화 토큰을 입력하세요.'; token.focus(); return; }
    const from = { path: text ? null : path, text };
    busy = true;
    go.disabled = true;
    const applying = !!seen;
    const asked = edits;
    try {
      if (!seen) {
        const opened = await invoke('conns_import_open', { ...from, token: token.value, kind });
        // 여는 사이에 파일·텍스트·토큰을 바꿨으면 이 결과는 지금 적힌 것의 미리 보기가 아니다.
        if (asked !== edits) return;
        seen = opened;
        showPreview(seen);
        return;
      }
      const done = await invoke('conns_import_apply', { ...from, digest: seen.digest, token: token.value, kind });
      imported = true;
      setStatus(`${spec.label}를 가져왔습니다: 추가 ${count(done.added)}개·덮어쓰기 ${count(done.replaced)}개`);
      tell();
      if (form.isConnected) close();
    } catch (err) {
      if (form.isConnected) problem.textContent = String(err);
      else setStatus(String(err));
      // 가져오지 못했으면 미리 보기를 걷는다([열기]부터 다시). 그 종류는 한 번에 저장하므로 일부만 들어가지는 않는다.
      if (applying) reset();
    } finally {
      busy = false;
      go.disabled = false;
    }
  }

  /** 연 파일에 든 것을 보여 주고 버튼을 [가져오기]로 바꾼다. */
  function showPreview(preview) {
    const rows = preview[kind] || [];
    const list = make('div', 'conns-list');
    list.append(make('div', 'menu-caption', `${spec.label} ${count(rows.length)}개`));
    for (const one of rows) list.append(rowOf(kind, PREVIEW_ROWS[kind](one), { text: one.replaces ? '덮어쓰기' : '추가', replace: one.replaces }));
    const replacing = rows.filter((one) => one.replaces).length;
    body.replaceChildren(
      ...(preview.exported_at ? [make('div', 'menu-caption', `내보낸 시각: ${preview.exported_at}`)] : []),
      list,
      ...(preview.others.length ? [make('p', 'note', `이 파일에는 ${preview.others.join(', ')}도 들어 있습니다. 여기서는 ${spec.label}만 가져옵니다.`)] : []),
      make('p', 'note', `${replacing ? SAME[kind] : ''}키와 비밀번호는 이 PC의 Windows 계정으로 암호화해 저장합니다.`),
    );
    go.className = replacing ? 's3-danger' : 'ssh-go';
    go.textContent = replacing ? `가져오기 (${count(replacing)}개 덮어쓰기)` : '가져오기';
  }

  return finished;
}
