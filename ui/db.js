// DB 항목: Oracle·MySQL·SQLite에 접속해 SQL을 돌리고 결과를 본다.
//
// - 왼쪽에 접근할 수 있는 스키마(Oracle)·데이터베이스(MySQL)와 그 테이블·뷰·열이 목록으로 보인다(펼칠 때만 읽는다).
//   테이블을 두 번 누르면 조회 문장(SELECT * FROM …;)을 편집기에 넣기만 한다: 실행은 사용자가 한다.
// - 가운데는 SQL 편집기(탭 여러 개), 아래는 결과 표와 메시지다. Ctrl+Enter는 커서가 놓인 문장(고른 부분이 있으면 그것),
//   F5·Ctrl+Shift+Enter는 전체를 돌린다. Alt+Shift+F는 SQL을 보기 좋게 다시 쓴다(포맷: 줄을 나누고 예약어·함수를 대문자로).
// - 자동 커밋은 꺼져 있다. 커밋하지 않은 변경이 있으면 창 전체의 색이 바뀌고, [커밋]·[롤백]을 누를 때까지 그대로다.
//   그 상태로 접속을 끊거나 항목·앱을 닫으려 하면 먼저 묻는다(닫으면 되돌린다).
// - 스스로 접속하지 않는다: [접속]을 누를 때만 DB에 붙는다. 다시 켠 뒤에도 적어 둔 SQL만 되살린다.
// - 접속은 항목 하나에 하나다(풀이 아니다). [접속 끊기]·[다시 접속]으로 사용자가 끊고, 한동안 쓰지 않으면 앱이 끊는다
//   (창을 보고만 있는 것은 쓰는 것이 아니다. 이 항목에서 글쇠·마우스를 쓰면 시간을 다시 센다).
//   커밋하지 않은 변경이 있으면 끊지 않는다(버튼으로도, 앱 스스로도): 커밋할지 롤백할지는 사용자가 먼저 정한다.
// - DB와 말하는 일, 문장을 나누고 위험한 문장을 가리는 일, 비밀번호를 보관하는 일은 모두 앱(db.rs)이 한다.
//   화면에는 비밀번호가 돌아오지 않는다.

import { exportConnections, importConnections, onConnsImported } from './conns.js';

let api = null; // { invoke, listen, make, openPopup, ask, setStatus, showMenu }
/** 실행 환경을 받는 중이면 그 진행을 받을 함수(받는 화면 하나만 그린다). */
let installSink = null;
let installing = false;
/** DB 실행 환경을 다운로드해 설치하는 중인지. */
export const dbInstalling = () => installing;
/** 실행 환경 설치가 끝나면(되든 안 되든) 다시 읽을 DB 항목들. */
const installWatchers = new Set();

/** 접속 번호 → "앱이 그 접속을 끊었다"를 받을 함수(그 접속을 쥔 DB 항목). */
const closedSinks = new Map();

export function initDb(given) {
  api = given;
  api.listen?.('db-runtime-progress', ({ payload }) => installSink?.(payload));
  api.listen?.('db-closed', ({ payload }) => closedSinks.get(payload.handle)?.(payload));
  // 화면이 새로 떴을 때 앱에 남아 있는 접속에는 주인이 없다(화면을 다시 읽었다): 닫게 한다(하던 일은 되돌린다).
  api.invoke('db_reset').catch(() => {});
}

/** 실행 환경을 받는 단계의 글. */
function installText(progress) {
  if (progress.stage === 'download' && progress.total) return `다운로드 중… ${Math.floor((progress.done * 100) / progress.total)}% (${Math.round(progress.total / 1048576)}MB)`;
  if (progress.stage === 'unpack') return '압축을 푸는 중…';
  if (progress.stage === 'replace') return '설치하는 중…';
  return '릴리스를 확인하는 중…';
}

const KIND_NAMES = { oracle: 'Oracle', mysql: 'MySQL', sqlite: 'SQLite' };
/** 정하지 않았을 때의 세션 시간대(앱의 기본값과 같다). */
const DEFAULT_ZONE = 'Asia/Seoul';
/** 시간대 칸이 권하는 값. 다른 이름(IANA 시간대)이나 시차(+09:00)도 직접 적을 수 있다. */
const ZONES = ['Asia/Seoul', 'UTC', 'Asia/Tokyo', 'Asia/Shanghai', 'Asia/Singapore', 'Asia/Kolkata', 'Europe/London', 'Europe/Berlin', 'America/New_York', 'America/Los_Angeles', '+09:00'];
let formSeq = 0;
const DEFAULT_PORT = { oracle: 1521, mysql: 3306 };
const PAGE = 500;              // 처음 가져오는 줄 수
const MAX_PAGE = 100000;       // 다시 돌려 가져올 수 있는 가장 많은 줄 수
const MAX_TABS = 8;            // SQL 탭 수
const MAX_SAVED_CHARS = 60000; // 이보다 긴 SQL은 다시 켰을 때 되살리지 않는다(상태 저장 공간이 작다)
const MAX_RESULTS = 20;        // 한 번 실행에서 표로 보여 주는 결과 수
const CHUNK = 200;             // 한 번에 그리는 줄 수(내리면 이어서 그린다)
const MAX_CELL = 300;          // 칸에 보이는 글자 수(전체는 고르면 아래에 보인다)
const MAX_HIGHLIGHT = 60000;   // 이보다 긴 SQL은 강조하지 않는다(칠 때마다 전체를 다시 칠하므로 길면 입력이 버벅인다)
const MAX_LOG = 500;           // 메시지 줄 수
const COPY_ROWS = 5000;        // 한 번에 복사하는 줄 수
const SAVE_MS = 800;           // 친 글을 상태에 적기까지 기다리는 시간
const IDLE_TICK_MS = 20000;    // 쓰고 있음을 앱에 알리고 끊기까지 남은 시간을 묻는 간격
const IDLE_WARN_SECS = 300;    // 끊기까지 이만큼 남으면 도구 줄에 알린다

const count = (n) => Number(n).toLocaleString('ko-KR');
const escapeHtml = (text) => text.replace(/[&<>]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;' }[c]));
const headOf = (sql, max = 60) => {
  const flat = sql.replace(/\s+/g, ' ').trim();
  return flat.length > max ? `${flat.slice(0, max)}…` : flat;
};
/** 비밀번호를 물어야 접속할 수 있는지(SQLite는 이 PC의 파일이라 계정이 없다). */
const asksPassword = (conn) => conn.kind !== 'sqlite' && !conn.has_password;
const placeText = (conn) => {
  if (conn.kind === 'sqlite') return conn.database;
  if (conn.url) return conn.url;
  const port = conn.port || DEFAULT_PORT[conn.kind];
  if (conn.kind === 'oracle') return `${conn.user}@${conn.host}:${port}${conn.sid ? ':' : '/'}${conn.service}`;
  return `${conn.user}@${conn.host}:${port}${conn.database ? `/${conn.database}` : ''}`;
};
const labelOf = (conn) => conn.name || (conn.kind === 'sqlite' && String(conn.database || '').split(/[\\/]/).pop()) || (conn.host ? `${conn.user}@${conn.host}` : conn.user) || 'DB';

// ───────────────────────── SQL 강조 ─────────────────────────

const keywordSets = new Map(); // 종류 → Set(대문자 예약어)

async function keywordsOf(kind) {
  if (!keywordSets.has(kind)) {
    const words = await api.invoke('db_keywords', { kind }).catch(() => []);
    keywordSets.set(kind, new Set(words));
  }
  return keywordSets.get(kind);
}

/** SQL 글을 강조한 HTML로 바꾼다: 주석, 문자열, 숫자, 예약어. 글자는 하나도 더하거나 빼지 않는다(편집 칸과 겹쳐 보이므로). */
export function paintSql(text, words, kind) {
  const mysql = kind === 'mysql';
  const sqlite = kind === 'sqlite';
  let out = '';
  let plain = '';
  const flush = () => { if (plain) { out += escapeHtml(plain); plain = ''; } };
  const span = (cls, part) => { flush(); out += `<span class="${cls}">${escapeHtml(part)}</span>`; };
  const size = text.length;
  let i = 0;
  while (i < size) {
    const c = text[i];
    const next = text[i + 1];
    if ((c === '-' && next === '-' && (!mysql || i + 2 >= size || /\s/.test(text[i + 2]))) || (mysql && c === '#')) {
      let end = text.indexOf('\n', i);
      if (end < 0) end = size;
      span('t-com', text.slice(i, end));
      i = end;
    } else if (c === '/' && next === '*') {
      let end = text.indexOf('*/', i + 2);
      end = end < 0 ? size : end + 2;
      span('t-com', text.slice(i, end));
      i = end;
    } else if (sqlite && c === '[') {
      let end = text.indexOf(']', i);
      end = end < 0 ? size : end + 1;
      span('t-attr', text.slice(i, end));
      i = end;
    } else if (c === "'" || c === '"' || ((mysql || sqlite) && c === '`')) {
      let end = i + 1;
      while (end < size) {
        if (mysql && c !== '`' && text[end] === '\\') { end += 2; continue; }
        if (text[end] === c) {
          if (text[end + 1] === c) { end += 2; continue; }
          end += 1;
          break;
        }
        end += 1;
      }
      end = Math.min(end, size);
      // 큰따옴표는 Oracle·SQLite에서 이름이고 MySQL에서는 문자열이다. 백틱은 이름이다.
      span(c === "'" || (mysql && c === '"') ? 't-str' : 't-attr', text.slice(i, end));
      i = end;
    } else if (c >= '0' && c <= '9') {
      let end = i + 1;
      while (end < size && /[0-9a-zA-Z_.]/.test(text[end])) end += 1;
      span('t-num', text.slice(i, end));
      i = end;
    } else if (/[A-Za-z_\u0080-￿]/.test(c)) {
      let end = i + 1;
      while (end < size && /[A-Za-z0-9_$#\u0080-￿]/.test(text[end])) end += 1;
      const word = text.slice(i, end);
      if (words.has(word.toUpperCase())) span('t-kw', word);
      else plain += word;
      i = end;
    } else {
      plain += c;
      i += 1;
    }
  }
  flush();
  return out;
}

// ───────────────────────── 값 보이기 ─────────────────────────

/** 칸에 보일 글과 꾸밈. */
function cellView(value) {
  if (value == null) return { text: 'NULL', cls: 'db-null' };
  if (typeof value === 'string') return { text: value.length > MAX_CELL ? `${value.slice(0, MAX_CELL)}…` : value, cls: '' };
  if (value.e != null) return { text: '(읽지 못함)', cls: 'db-null', tip: String(value.e) };
  if (value.x != null) return { text: `0x${value.x.slice(0, 64)}${value.n * 2 > 64 ? '…' : ''}`, cls: 'db-bin' };
  const text = String(value.s ?? '');
  return { text: `${text.slice(0, MAX_CELL)}…`, cls: '' };
}

/** 칸의 전체 값(아래 상세 칸과 복사에 쓴다). */
function cellFull(value) {
  if (value == null) return '';
  if (typeof value === 'string') return value;
  if (value.e != null) return '';
  if (value.x != null) return `0x${value.x}`;
  return String(value.s ?? '');
}

function cellNote(value) {
  if (value == null || typeof value === 'string') return '';
  if (value.e != null) return `읽지 못했습니다: ${value.e}`;
  if (value.x != null) return value.n * 2 > value.x.length ? `전체 ${count(value.n)}바이트 가운데 앞 ${count(value.x.length / 2)}바이트` : `${count(value.n)}바이트`;
  return `전체 ${count(value.n)}자 가운데 앞 ${count(String(value.s ?? '').length)}자`;
}

const tsvCell = (value) => cellFull(value).replace(/[\t\r\n]+/g, ' ');

// ───────────────────────── 접속 정보 창 ─────────────────────────

/** 접속 정보를 더하거나 고치는 창. 저장하면 `done(info, 접속할지, 이번 한 번 쓸 비밀번호)`를 부른다. */
export async function showDbConnForm(fill, done) {
  const { invoke, make, openPopup, setStatus } = api;
  const runtime = await invoke('db_runtime').catch(() => ({ ready: false, problem: '', drivers: {} }));
  const row = (labelText, control) => {
    const label = make('label', 'ssh-field');
    label.append(make('span', '', labelText), control);
    return label;
  };
  const input = (placeholder, value = '', title = '', type = 'text') => {
    const el = make('input');
    Object.assign(el, { placeholder, value: value ?? '', spellcheck: false, autocomplete: 'off', title, type });
    return el;
  };
  const check = (labelText, on, title) => {
    const label = make('label', 's3-check');
    const el = make('input');
    Object.assign(el, { type: 'checkbox', checked: !!on });
    label.title = title;
    label.append(el, make('span', '', labelText));
    return { row: label, input: el };
  };
  const editing = !!fill?.id;
  const $kind = make('select');
  for (const [value, text] of Object.entries(KIND_NAMES)) {
    const option = make('option', '', text);
    option.value = value;
    $kind.append(option);
  }
  $kind.value = fill?.kind || 'oracle';
  const $name = input('(선택) 예: 주문 개발 DB', fill?.name);
  // SQLite: 서버 대신 이 PC의 DB 파일을 고른다.
  const $file = input('C:\\자료\\app.db', fill?.kind === 'sqlite' ? fill.database : '', 'DB 파일의 전체 경로');
  const pickFile = async (create) => {
    problem.textContent = '';
    try {
      const path = await invoke('db_file_pick', { create });
      if (path && form.isConnected) { $file.value = path; stale(); }
    } catch (err) {
      problem.textContent = String(err);
    }
  };
  const $browse = make('button', '', '찾아보기…');
  $browse.onclick = () => pickFile(false);
  const $create = make('button', '', '새로 만들기…');
  $create.title = '빈 DB 파일을 만듭니다';
  $create.onclick = () => pickFile(true);
  const fileRow = make('div', 'ssh-field');
  fileRow.append(make('span', '', 'DB 파일'), $file, $browse, $create);
  const $host = input('서버 이름이나 IP', fill?.host);
  const $port = input('', fill?.port ? String(fill.port) : '', '비우면 기본 포트');
  const $service = input('', fill?.service);
  const $sid = check('SID로 접속', fill?.sid, '서비스 이름 대신 SID를 사용합니다(이전 방식).');
  const $database = input('(선택) 접속 후 사용할 데이터베이스', fill?.kind === 'sqlite' ? '' : fill?.database);
  const $user = input('', fill?.user);
  const $password = input(editing && fill.has_password ? '(그대로 두려면 비움)' : '', '', '', 'password');
  const $keep = check('비밀번호 저장', fill ? fill.has_password : true, '암호화해 이 PC에만 저장합니다. 끄면 접속할 때마다 묻습니다.');
  const $driver = make('select');
  const $readOnly = check('읽기 전용', fill?.read_only, '조회가 아닌 문장(INSERT·UPDATE·DELETE·DDL 등)을 실행하지 않습니다.');
  // 세션 시간대: NOW()·CURRENT_TIMESTAMP와 시간대를 따르는 열(TIMESTAMP 등)이 이 시간대의 시각으로 보인다.
  const $zone = input(DEFAULT_ZONE, fill?.time_zone || DEFAULT_ZONE, '세션 시간대. 예: Asia/Seoul, UTC, +09:00');
  const zones = make('datalist');
  zones.id = `db-zones-${++formSeq}`;
  for (const zone of ZONES) zones.append(Object.assign(make('option'), { value: zone }));
  $zone.setAttribute('list', zones.id);
  const $url = input('(선택) 비우면 위 주소로 접속', fill?.url, '입력하면 주소·포트·서비스 대신 이 주소로 접속합니다. 예: jdbc:oracle:thin:@(DESCRIPTION=…)');
  const $props = make('textarea');
  Object.assign($props, { placeholder: '(선택) 한 줄에 하나씩 이름=값 형식', value: fill?.props || '', spellcheck: false, rows: 3, title: 'JDBC 드라이버에 전달할 속성' });
  const serviceRow = row('서비스 이름', $service);
  const databaseRow = row('데이터베이스', $database);
  const urlRow = row('접속 주소', $url);
  const zoneRow = row('시간대', $zone);
  /** 서버에 접속하는 DB에만 있는 칸들. */
  const serverRows = [row('주소', $host), row('포트', $port), row('사용자 이름', $user), row('비밀번호', $password)];
  const advanced = make('details', 'db-advanced');
  advanced.append(make('summary', '', '고급 설정'), urlRow, row('추가 속성', $props));
  advanced.open = !!(fill?.url || fill?.props);
  const problem = make('p', 'form-problem', runtime.ready ? '' : runtime.problem);

  const drawKind = () => {
    const kind = $kind.value;
    const file = kind === 'sqlite';
    fileRow.hidden = !file;
    for (const el of [...serverRows, $keep.row, zoneRow, urlRow]) el.hidden = file;
    note.textContent = file
      ? 'DB 파일의 경로만 저장합니다. 파일을 옮기면 다시 선택하세요.'
      : '비밀번호는 Windows 계정으로 암호화해 이 PC에만 저장합니다. 주소나 사용자 이름을 수정하면 저장한 비밀번호는 삭제됩니다.';
    go.textContent = file ? '저장하고 열기' : '저장하고 접속';
    $test.textContent = testLabel();
    $test.title = file ? '저장하지 않고 이 파일을 열어 봅니다' : '저장하지 않고 이 설정으로 접속해 봅니다';
    $port.placeholder = String(DEFAULT_PORT[kind] ?? '');
    serviceRow.hidden = kind !== 'oracle';
    $sid.row.hidden = kind !== 'oracle';
    databaseRow.hidden = kind !== 'mysql';
    serviceRow.firstChild.textContent = $sid.input.checked ? 'SID' : '서비스 이름';
    const chosen = kind === fill?.kind ? fill.driver || '' : '';
    const list = runtime.drivers?.[kind] || [];
    $driver.replaceChildren();
    const auto = make('option', '', `자동(최신${list[0] ? ` ${list[0].version}` : ''})`);
    auto.value = '';
    $driver.append(auto);
    for (const driver of list) {
      const option = make('option', '', `${driver.version}${driver.note ? ` — ${driver.note}` : ''}`);
      option.value = driver.version;
      $driver.append(option);
    }
    // 저장해 둔 버전이 지금 묶음에 없어도 보이게 한다(접속할 때 없다고 알린다).
    if (chosen && !list.some((driver) => driver.version === chosen)) {
      const option = make('option', '', `${chosen} (없음)`);
      option.value = chosen;
      $driver.append(option);
    }
    $driver.value = chosen;
  };
  const testLabel = () => ($kind.value === 'sqlite' ? '열어 보기' : '접속 테스트');

  const read = () => {
    problem.textContent = '';
    if ($kind.value === 'sqlite') {
      if (!$file.value.trim()) { problem.textContent = 'DB 파일을 선택해 주세요.'; $file.focus(); return null; }
      return {
        id: fill?.id || null, name: $name.value, kind: 'sqlite', database: $file.value, password: '', forget_password: true,
        driver: $driver.value, read_only: $readOnly.input.checked, props: $props.value,
      };
    }
    const port = $port.value.trim();
    if (port && !(/^\d{1,5}$/.test(port) && Number(port) > 0 && Number(port) < 65536)) { problem.textContent = '포트는 1~65535의 숫자입니다.'; $port.focus(); return null; }
    if (!$url.value.trim() && !$host.value.trim()) { problem.textContent = '접속할 주소를 입력하세요.'; $host.focus(); return null; }
    if (!$user.value.trim()) { problem.textContent = '사용자 이름을 입력하세요.'; $user.focus(); return null; }
    return {
      id: fill?.id || null,
      name: $name.value, kind: $kind.value, host: $host.value, port: Number(port) || 0,
      service: $kind.value === 'oracle' ? $service.value : '', sid: $kind.value === 'oracle' && $sid.input.checked,
      database: $kind.value === 'mysql' ? $database.value : '',
      url: $url.value, user: $user.value, password: $password.value, forget_password: false,
      driver: $driver.value, read_only: $readOnly.input.checked, props: $props.value,
      time_zone: $zone.value.trim() || DEFAULT_ZONE,
    };
  };

  // ── 접속 테스트: 적은 그대로(저장하지 않고) 한 번 접속해 보고 바로 끊는다 ──
  const $result = make('div', 's3-test-result');
  $result.hidden = true;
  const $test = make('button', 's3-test');
  let testing = false;
  let edits = 0;
  $test.onclick = async () => {
    const conn = read();
    if (!conn || testing) return;
    const asked = edits;
    testing = true;
    $test.disabled = true;
    $test.textContent = '테스트 중…';
    $result.hidden = true;
    let ok = true;
    let text = '';
    try {
      text = await invoke('db_conn_test', { input: conn });
    } catch (err) {
      ok = false;
      text = String(err);
    }
    testing = false;
    $test.disabled = false;
    $test.textContent = testLabel();
    if (!form.isConnected) return;
    if (edits !== asked) { problem.textContent = '테스트 중에 내용이 바뀌었습니다. 다시 눌러 주세요.'; return; }
    $result.className = `s3-test-result ${ok ? 'ok' : 'bad'}`;
    $result.replaceChildren(make('div', 's3-test-line', `${ok ? '✔' : '✖'} ${text}`));
    $result.hidden = false;
  };

  let saving = false;
  const save = async (thenConnect) => {
    const conn = read();
    if (!conn || saving) return;
    // 저장하지 않기로 한 비밀번호는 파일에 적지 않고, 바로 접속할 때 한 번만 쓴다.
    const once = $keep.input.checked || conn.kind === 'sqlite' ? null : conn.password;
    if (!$keep.input.checked) { conn.password = ''; conn.forget_password = true; }
    saving = true;
    try {
      const info = await invoke('db_conn_save', { input: conn });
      $password.value = '';
      if (form.isConnected) close();
      setStatus(`DB 접속 정보를 저장했습니다: ${labelOf(info)}`);
      done?.(info, thenConnect, once || null);
    } catch (err) {
      problem.textContent = String(err);
    } finally {
      saving = false;
    }
  };
  const go = make('button', 'ssh-go');
  go.onclick = () => save(true);
  const only = make('button', '', '저장만');
  only.onclick = () => save(false);
  const buttons = make('div', 'ssh-buttons');
  buttons.append($test, go, only);
  const checks = make('div', 's3-checks');
  checks.append($keep.row, $readOnly.row);
  const form = make('div', 'ssh-form db-form');
  form.append(
    row('종류', $kind), row('이름', $name), fileRow, serverRows[0], serverRows[1], serviceRow, $sid.row, databaseRow,
    serverRows[2], serverRows[3], checks, row('드라이버', $driver), zoneRow, zones, advanced, $result, problem, buttons,
  );
  const note = make('p', 'note');
  $kind.onchange = drawKind;
  $sid.input.onchange = drawKind;
  drawKind();
  form.addEventListener('keydown', (ev) => {
    if (ev.key === 'Enter' && ev.target.tagName === 'INPUT' && ev.target.type !== 'checkbox') { ev.preventDefault(); go.click(); }
  });
  const stale = () => { edits += 1; $result.hidden = true; };
  form.addEventListener('input', stale);
  form.addEventListener('change', stale);
  const close = openPopup(editing ? `DB 접속 정보 편집 — ${labelOf(fill)}` : 'DB 접속 정보 추가', [
    form,
    note,
  ]);
  // 저장하지 않고 닫아도 칸에 적어 둔 비밀번호가 창 안에 남지 않게 지운다.
  const dialog = document.getElementById('popup');
  const wipe = () => {
    if (dialog.open && form.isConnected) { dialog.addEventListener('close', wipe, { once: true }); return; }
    $password.value = '';
  };
  dialog.addEventListener('close', wipe, { once: true });
  (editing ? $name : $kind.value === 'sqlite' ? $file : $host).focus();
}

// ───────────────────────── 항목 ─────────────────────────

export function createDb(item, host, saved = {}, onChange = () => {}) {
  const { invoke, make, openPopup, ask, setStatus, showMenu } = api;
  /** 고른 접속 정보. 아직 고르지 않았으면 null. */
  let conn = typeof saved.conn === 'string' && saved.conn
    ? { id: saved.conn, name: typeof saved.name === 'string' ? saved.name : '', kind: KIND_NAMES[saved.kind] ? saved.kind : 'oracle' }
    : null;
  let known = [];
  let knownLoaded = false;
  let knownError = '';
  let runtime = { ready: true, problem: '' };
  let handle = null;              // 접속해 있으면 접속 번호
  let session = null;             // 접속했을 때 받은 것 { info, product, driver, user, schema }
  let status = { dirty: false, autocommit: false, lost: false };
  let connecting = null;          // 접속하는 중이면 그 시도. 그만두면 null로 바꾸고, 늦게 온 접속은 끊는다
  let gateProblem = '';
  let running = false;            // 문장을 돌리는 중(또는 커밋·롤백·내보내기 중)
  let disposed = false;
  let words = new Set();
  let saveTimer = 0;

  // ── SQL 탭 ──
  let nextTab = 1;
  const newTab = (title, text = '') => ({ id: nextTab++, title, text, start: 0, end: 0, top: 0, left: 0, results: [], log: [], shown: 'log' });
  const tabs = [];
  if (Array.isArray(saved.tabs)) {
    for (const tab of saved.tabs.slice(0, MAX_TABS)) {
      if (tab && typeof tab.text === 'string') tabs.push(newTab(typeof tab.title === 'string' && tab.title ? tab.title.slice(0, 40) : `SQL ${tabs.length + 1}`, tab.text.slice(0, MAX_SAVED_CHARS)));
    }
  }
  if (!tabs.length) tabs.push(newTab('SQL 1'));
  let current = tabs[Math.min(Math.max(0, Number(saved.active) || 0), tabs.length - 1)];

  // ── 왼쪽 목록 ──
  /** 스키마들: { name, open, loaded, loading, error, more, groups: { table: {open, list}, view: {open, list} } } */
  let schemas = [];
  let treeError = '';
  let treeLoading = false;
  let filter = '';

  const button = (label, tip, action) => {
    const b = make('button', '', label);
    b.title = tip;
    b.onclick = action;
    return b;
  };

  // ── 화면 뼈대 ──
  const $conn = button('', '접속 정보 · 접속 끊기', (ev) => connMenu(ev));
  $conn.classList.add('db-conn');
  const $run = button('▶ 실행', '커서가 있는 문장(선택 영역이 있으면 선택 영역)을 실행 (Ctrl+Enter)', () => run('current'));
  const $runAll = button('전체 실행', '편집기의 모든 문장을 차례로 실행 (F5 · Ctrl+Shift+Enter)', () => run('all'));
  const $stop = button('■ 중지', '실행 중인 문장을 중지', () => cancel());
  const $format = button('서식 지정', 'SQL을 보기 좋게 정리 (Alt+Shift+F). 선택 영역이 있으면 선택 영역만', () => format());
  const $commit = button('커밋', '변경을 확정', () => finish('db_commit', '커밋했습니다.'));
  const $rollback = button('롤백', '커밋하지 않은 변경을 되돌림', () => finish('db_rollback', '롤백했습니다.'));
  $run.classList.add('db-run');
  $runAll.classList.add('db-run');
  $commit.classList.add('db-commit');
  const $txn = make('span', 'db-txn', '');
  const $idle = make('span', 'db-idle', '');
  const $server = make('span', 'db-server', '');
  const $reconnect = button('다시 접속', '접속을 끊고 새로 접속', () => reconnect());
  const $disconnect = button('접속 끊기', '접속을 끊음', () => disconnect());
  const bar = make('div', 'doc-bar db-bar');
  bar.append($conn, $run, $runAll, $stop, $format, make('span', 'db-gap'), $commit, $rollback, $txn, $idle, $server, $reconnect, $disconnect);

  const $gate = make('div', 's3-gate db-gate');
  $gate.tabIndex = -1;

  const $filter = make('input', 'tbl-filter db-filter');
  Object.assign($filter, { placeholder: '이름 필터', spellcheck: false, autocomplete: 'off' });
  const $tree = make('div', 'db-tree');
  $tree.tabIndex = 0;
  const $side = make('div', 'db-side');
  $side.append($filter, $tree);
  const $sideGrip = make('div', 'db-grip db-grip-x');

  const $tabs = make('div', 'db-tabs');
  const $gutter = make('pre', 'db-gutter');
  const $paint = make('pre', 'db-paint');
  $paint.setAttribute('aria-hidden', 'true');
  const $text = make('textarea', 'db-text');
  Object.assign($text, { spellcheck: false, autocomplete: 'off', wrap: 'off', placeholder: 'SQL을 입력하고 Ctrl+Enter' });
  const $sheet = make('div', 'db-sheet');
  $sheet.append($paint, $text);
  const $editor = make('div', 'db-editor');
  $editor.append($gutter, $sheet);
  const $editGrip = make('div', 'db-grip db-grip-y');

  const $resultTabs = make('div', 'db-result-tabs');
  const $log = make('div', 'db-log');
  $log.tabIndex = 0;
  const $head = make('thead');
  const $body = make('tbody');
  const $table = make('table', 'tbl db-table');
  $table.append($head, $body);
  const $grid = make('div', 'tbl-scroll db-grid');
  $grid.tabIndex = 0;
  $grid.append($table);
  const $detail = make('div', 'tbl-detail');
  $detail.hidden = true;
  const $count = make('span', 'db-count', '');
  const $more = button('더 가져오기', '다음 행을 가져옵니다', () => fetchMore());
  const $export = button('CSV로 내보내기', '이 조회를 다시 실행해 결과 전체를 CSV 파일로 저장', () => exportResult());
  const $foot = make('div', 'db-foot');
  $foot.append($count, $more, $export);
  const $results = make('div', 'db-results');
  $results.append($resultTabs, $log, $grid, $detail, $foot);

  const $work = make('div', 'db-work');
  $work.append($tabs, $editor, $editGrip, $results);
  const $main = make('div', 'db-main');
  $main.append($side, $sideGrip, $work);
  const root = make('div', 'doc db');
  root.append(bar, $gate, $main);
  host.append(root);

  // 나눈 자리(왼쪽 목록의 너비, 편집기의 높이)
  let sideWidth = Math.min(Math.max(Number(saved.side) || 240, 140), 600);
  let editShare = Math.min(Math.max(Number(saved.edit) || 0.45, 0.15), 0.85);
  const applySizes = () => {
    $side.style.width = `${sideWidth}px`;
    $editor.style.flex = `0 0 ${Math.round(editShare * 100)}%`;
  };
  applySizes();
  const drag = (grip, onMove) => {
    grip.addEventListener('pointerdown', (ev) => {
      ev.preventDefault();
      grip.setPointerCapture(ev.pointerId);
      const move = (e) => onMove(e);
      const up = () => { grip.removeEventListener('pointermove', move); grip.removeEventListener('pointerup', up); grip.removeEventListener('pointercancel', up); onChange(); };
      grip.addEventListener('pointermove', move);
      grip.addEventListener('pointerup', up);
      grip.addEventListener('pointercancel', up);
    });
  };
  drag($sideGrip, (ev) => {
    const box = $main.getBoundingClientRect();
    sideWidth = Math.min(Math.max(ev.clientX - box.left, 140), Math.max(140, box.width - 240));
    applySizes();
  });
  drag($editGrip, (ev) => {
    const box = $work.getBoundingClientRect();
    const top = $editor.getBoundingClientRect().top;
    editShare = Math.min(Math.max((ev.clientY - top) / Math.max(1, box.height), 0.15), 0.85);
    applySizes();
  });

  const connected = () => handle != null;
  const kindOf = () => session?.info.kind || conn?.kind || 'oracle';
  const title = () => (conn ? labelOf(session?.info || conn) : 'DB');

  // ───────────────────────── 접속 ─────────────────────────

  async function loadKnown() {
    try {
      [known, runtime] = await Promise.all([invoke('db_conns'), invoke('db_runtime')]);
      knownError = '';
      const mine = conn && known.find((other) => other.id === conn.id);
      if (mine && !connected()) conn = mine;
    } catch (err) {
      known = [];
      knownError = String(err);
    }
    knownLoaded = true;
    if (!disposed) { drawGate(); drawBar(); }
  }

  function drawGate() {
    $gate.hidden = connected();
    $main.hidden = !connected();
    if (connected()) return;
    const box = make('div', 's3-gate-box');
    if (!runtime.ready && runtime.problem) {
      // 실행 환경(JDK와 드라이버가 든 cypher-db 폴더)이 없다: 앱 안 업데이트로 옛 버전에서 올라왔으면 이 단추로 받는다.
      const get = make('button', '', installing ? '다운로드 중…' : 'DB 실행 환경 다운로드');
      get.title = 'GitHub의 이 버전 릴리스에서 DB 실행 환경(약 70MB)을 다운로드해 cypher.exe 옆에 설치합니다';
      get.disabled = installing;
      const progress = make('div', 'empty-hint', installing ? '다운로드 중…' : '');
      if (installing) installSink = (payload) => { progress.textContent = installText(payload); };
      get.onclick = async () => {
        if (installing || !confirm('GitHub에서 이 버전의 패키지(약 70MB)를 다운로드해 DB 실행 환경을 설치할까요?')) return;
        installing = true;
        get.disabled = true;
        get.textContent = '다운로드 중…';
        installSink = (payload) => { progress.textContent = installText(payload); };
        try {
          await invoke('db_runtime_install');
          setStatus('DB 실행 환경을 설치했습니다.');
        } catch (err) {
          gateProblem = String(err);
        }
        installing = false;
        installSink = null;
        // 다른 DB 항목도 "다운로드 중…"에 머물지 않게 모두 다시 읽는다.
        for (const again of [...installWatchers]) again();
      };
      const row = make('div', 'empty-actions');
      row.append(get);
      box.append(make('div', 's3-problem', runtime.problem), row, progress);
      if (gateProblem && !conn) box.append(make('div', 's3-problem', gateProblem));
    }
    const exists = conn && known.some((other) => other.id === conn.id);
    if (!knownLoaded) {
      box.append(make('div', 'empty-hint', '접속 정보를 읽는 중…'));
    } else if (conn && exists) {
      box.append(make('div', 'empty-title', `⛃ ${labelOf(conn)}`), make('div', 'empty-hint', `${KIND_NAMES[conn.kind] || ''} · ${placeText(conn)}${conn.read_only ? ' · 읽기 전용' : ''}`));
      const row = make('div', 'empty-actions');
      let password = null;
      const file = conn.kind === 'sqlite';
      const go = make('button', 's3-go', file ? (connecting ? '여는 중…' : '열기') : connecting ? '접속 중…' : '접속');
      go.disabled = !!connecting || !runtime.ready;
      if (asksPassword(conn)) {
        password = make('input', 'empty-path s3-password');
        Object.assign(password, { type: 'password', placeholder: '비밀번호', autocomplete: 'off' });
        password.addEventListener('keydown', (ev) => { if (ev.key === 'Enter') { ev.preventDefault(); ev.stopPropagation(); go.click(); } });
        row.append(password);
      }
      go.onclick = () => {
        if (password && !password.value) { password.focus(); return; }
        const typed = password ? password.value : null;
        if (password) password.value = '';
        connect(typed);
      };
      row.append(go);
      box.append(row);
      if (gateProblem) box.append(make('div', 's3-problem', gateProblem));
      const others = make('div', 'empty-actions');
      others.append(
        button('접속 정보 편집…', '', () => { giveUp(); showDbConnForm(conn, afterForm); }),
        button('다른 접속 정보…', '', () => { giveUp(); conn = null; gateProblem = ''; drawGate(); drawBar(); onChange(); loadKnown(); }),
      );
      box.append(others, make('div', 'empty-hint s3-quiet', `${file ? '[열기]를 누를 때만 파일을 엽니다.' : '[접속]을 누를 때만 DB에 연결합니다.'} 자동 커밋은 꺼져 있습니다.`));
    } else {
      box.append(make('div', 'empty-title', 'DB 클라이언트 (Oracle · MySQL · SQLite)'));
      box.append(make('div', 'empty-hint', conn ? '접속 정보가 삭제되었습니다. 다른 접속 정보를 선택하세요.' : '접속할 DB를 선택하세요.'));
      if (knownError) box.append(make('div', 's3-problem', knownError));
      const list = make('div', 's3-conns');
      for (const other of known) {
        const line = make('div', 'row');
        const use = make('button', 'row-title', `⛃ ${labelOf(other)}`);
        use.append(make('span', 'template-summary', `${KIND_NAMES[other.kind] || other.kind} · ${placeText(other)}${other.read_only ? ' · 읽기 전용' : ''}${asksPassword(other) ? ' · 비밀번호 입력 필요' : ''}`));
        use.title = placeText(other);
        use.onclick = () => { conn = other; gateProblem = ''; onChange(); drawBar(); if (!asksPassword(other) && runtime.ready) connect(null); else drawGate(); };
        const edit = make('button', 'close', '✎');
        edit.title = '편집';
        edit.onclick = () => showDbConnForm(other, (info, thenConnect, once) => {
          if (thenConnect) afterForm(info, thenConnect, once);
          else loadKnown();
        });
        const remove = make('button', 'close', '×');
        remove.title = '삭제';
        remove.onclick = async () => {
          if (!confirm(`DB 접속 정보 "${labelOf(other)}"을(를) 삭제할까요?\n저장한 비밀번호도 함께 삭제합니다(DB의 내용은 그대로입니다).`)) return;
          await invoke('db_conn_remove', { id: other.id }).catch((err) => setStatus(String(err)));
          loadKnown();
        };
        line.append(use, edit, remove);
        list.append(line);
      }
      box.append(list);
      const row = make('div', 'empty-actions');
      row.append(button('+ 접속 정보 추가…', '', () => showDbConnForm(null, afterForm)));
      // 접속 정보를 다른 PC로 옮긴다(conns.js): 암호화된 파일(또는 텍스트)과 암호화 토큰. S3·SSH와는 따로 옮긴다.
      const io = make('div', 'empty-actions');
      const send = button('내보내기…', 'DB 접속 정보를 암호화해 내보내기(파일이나 텍스트)', () => exportConnections('db'));
      send.disabled = !known.length;
      io.append(button('가져오기…', '암호화된 파일(또는 텍스트)과 토큰으로 DB 접속 정보 가져오기', () => importConnections('db')), send);
      box.append(row, io);
    }
    $gate.replaceChildren(box);
  }

  /** 접속하는 중에 다른 접속 정보를 고르거나 고치면 그 접속은 그만둔다(고른 것과 다른 DB에 접속되지 않게). */
  function giveUp() {
    if (!connecting) return;
    connecting = null;
    setStatus('접속을 취소했습니다.');
    drawGate();
  }

  /** 접속 정보 창에서 저장한 뒤: 그 접속 정보를 고르고, 바로 접속하기로 했으면 접속한다. */
  function afterForm(info, thenConnect, once) {
    giveUp();
    conn = info;
    gateProblem = '';
    onChange();
    // 목록을 다시 읽는 사이에 다른 접속 정보를 골랐으면 접속하지 않는다(이번에 적은 비밀번호가 다른 서버로 가면 안 된다).
    loadKnown().then(() => { if (thenConnect && conn?.id === info.id && (once || !asksPassword(info))) connect(once); });
  }

  /** 접속한다(사용자가 눌렀을 때만 부른다). */
  async function connect(password = null) {
    if (!conn || connected() || connecting) return false;
    const own = {};
    connecting = own;
    gateProblem = '';
    drawGate();
    try {
      const made = await invoke('db_connect', { id: conn.id, password });
      if (disposed || connecting !== own) { invoke('db_disconnect', { handle: made.handle }).catch(() => {}); return false; }
      handle = made.handle;
      session = made;
      conn = made.info;
      status = { dirty: false, autocommit: false, lost: false };
      closedSinks.delete(goneHandle);
      goneHandle = null;
      closedSinks.set(handle, onClosed);
      startIdle();
      words = await keywordsOf(made.info.kind);
      schemas = [];
      treeError = '';
      setStatus(made.info.kind === 'sqlite' ? `DB 파일을 열었습니다: ${made.info.database}` : `DB에 접속했습니다: ${made.product} · 시간대 ${made.zone}`);
      if (made.zone_note && current) {
        addLog(current, 'warn', made.zone_note);
        current.shown = 'log';
      }
    } catch (err) {
      if (connecting !== own) return false;
      gateProblem = String(err);
    } finally {
      if (connecting === own) connecting = null;
    }
    if (disposed) return false;
    drawGate();
    drawBar();
    onChange();
    if (!connected()) return false;
    drawTabs();
    showTab(current, true);
    loadSchemas();
    $text.focus();
    return true;
  }

  /** 커밋하지 않은 변경이 있으면 끊지 않는다: 커밋할지 롤백할지는 사용자가 먼저 정한다. */
  function holdsChanges() {
    if (!status.dirty) return false;
    setStatus('커밋하지 않은 변경이 있습니다. 먼저 [커밋]하거나 [롤백]하세요.');
    return true;
  }

  /** 접속을 끊는다. 커밋하지 않은 변경이 있으면 끊지 않는다. */
  async function disconnect(asked = false) {
    if (!connected()) return true;
    if (!asked && (holdsChanges() || !mayDrop('접속을 끊을까요?'))) return false;
    const own = handle;
    dropSession('');
    await invoke('db_disconnect', { handle: own }).catch(() => {});
    setStatus('DB 접속을 끊었습니다.');
    return true;
  }

  /** 접속을 끊고 같은 접속 정보로 새로 접속한다. 저장해 둔 비밀번호가 없으면 접속 화면에서 다시 묻는다. */
  async function reconnect() {
    if (!connected() || connecting) return false;
    if (holdsChanges() || !mayDrop('접속을 끊고 다시 접속할까요?')) return false;
    await disconnect(true);
    if (disposed || connected() || !conn) return false;
    if (asksPassword(conn)) {
      setStatus('비밀번호를 입력하고 [접속]을 누르세요.');
      $gate.querySelector('input')?.focus();
      return false;
    }
    return connect(null);
  }

  /** 앱이 접속을 끊었다: 오래 쓰지 않았거나 이미 끊겨 있었다. */
  function onClosed(closed) {
    const idle = closed.why === 'idle';
    const why = idle ? `${count(closed.minutes)}분 동안 쓰지 않아 접속을 끊었습니다.` : '접속이 끊겼습니다. 커밋하지 않은 변경은 서버가 되돌렸습니다. 다시 접속해 주세요.';
    if (handle === closed.handle) {
      dropSession(why);
      setStatus(why);
    } else if (idle && goneHandle === closed.handle && !connected() && !connecting) {
      // 그 접속으로 보낸 요청의 오류("끊겼습니다")가 이 알림보다 먼저 와서 이미 접속 화면으로 돌아갔다: 까닭을 바로잡는다.
      gateProblem = why;
      drawGate();
      setStatus(why);
    }
  }

  // ── 쓰지 않는 접속 ──
  // 끊는 것은 앱이 한다(화면이 멈춰도 끊긴다). 화면은 사용자가 이 항목을 쓰고 있음을 알리고, 끊기까지 남은 시간을 받아 보여 준다.
  let idleTimer = 0;
  let touched = false;   // 지난번에 알린 뒤로 사용자가 이 항목에서 글쇠·마우스를 썼다
  let touchedAt = 0;     // 마지막으로 앱에 알린 때
  let idleLeft = Infinity;
  let goneHandle = null; // 마지막으로 끊긴 접속(뒤늦게 온 "앱이 끊었다"는 알림을 알아보려고)

  function startIdle() {
    stopIdle();
    touched = false;
    touchedAt = Date.now();
    idleTimer = setInterval(idleTick, IDLE_TICK_MS);
  }

  function stopIdle() {
    clearInterval(idleTimer);
    idleTimer = 0;
    idleLeft = Infinity;
  }

  async function idleTick() {
    if (!connected()) return;
    const own = handle;
    const touch = touched;
    touched = false;
    if (touch) touchedAt = Date.now();
    try {
      const left = await invoke('db_idle', { handle: own, touch });
      if (handle !== own) return;
      // 커밋하지 않은 변경이 있으면 앱이 끊지 않는다(남은 시간이 없다).
      idleLeft = left ?? Infinity;
      drawIdle();
    } catch (err) {
      if (handle === own) applyLost(err);
    }
  }

  /** 사용자가 이 항목을 쓰고 있다. 한동안 쉬다 돌아왔으면 바로 알린다(다음 알림을 기다리는 사이에 끊기지 않게). */
  function active() {
    if (!connected()) return;
    touched = true;
    if (Date.now() - touchedAt >= IDLE_TICK_MS) idleTick();
  }

  function drawIdle() {
    const soon = connected() && !running && !status.dirty && idleLeft <= Math.min(IDLE_WARN_SECS, (session.idle_minutes * 60) / 2);
    $idle.textContent = soon ? `${count(Math.max(1, Math.ceil(idleLeft / 60)))}분 뒤 접속 끊김` : '';
    $idle.title = soon ? `${count(session.idle_minutes)}분 동안 쓰지 않으면 접속을 끊습니다. 이 항목을 사용하면 시간이 초기화됩니다.` : '';
  }

  /** 버려도 되는지 묻는다(실행 중이거나 커밋하지 않은 변경이 있을 때). */
  function mayDrop(question) {
    if (running && !confirm(`실행 중인 문장이 있습니다. 중지하고 ${question}`)) return false;
    if (status.dirty && !confirm(`커밋하지 않은 변경이 있습니다. 계속하면 변경을 되돌립니다(롤백).\n\n${question}`)) return false;
    return true;
  }

  /** 접속이 없어진 화면으로 돌아간다(적어 둔 SQL은 남는다). */
  function dropSession(why) {
    syncTab();
    goneHandle = handle;
    stopIdle();
    handle = null;
    session = null;
    status = { dirty: false, autocommit: false, lost: false };
    running = false;
    gateProblem = why;
    // 열어 둔 결과는 접속과 함께 사라졌다: 가져온 줄은 남기고 "더 있음"만 지운다.
    for (const tab of tabs) for (const result of tab.results) { result.cursor = null; result.more = false; result.requery = false; }
    schemas = [];
    drawGate();
    drawBar();
    onChange();
  }

  function applyStatus(next) {
    if (!next) return;
    status = next;
    // 사용자가 SQL로 세션 시간대를 바꿨으면 표시도 따라간다.
    if (next.zone && session) session.zone = next.zone;
    if (status.lost && connected()) {
      const own = handle;
      dropSession('접속이 끊겼습니다. 커밋하지 않은 변경은 서버가 되돌렸습니다. 다시 접속해 주세요.');
      invoke('db_disconnect', { handle: own }).catch(() => {});
      return;
    }
    drawBar();
    onChange();
  }

  function drawBar() {
    const on = connected();
    $conn.textContent = conn ? `${title()} ▾` : '접속 정보 ▾';
    for (const el of [$run, $runAll, $format, $commit, $rollback, $stop, $reconnect, $disconnect]) el.hidden = !on;
    // 커밋하지 않은 변경이 있으면 끊지 못한다.
    const held = on && status.dirty;
    $reconnect.disabled = !!connecting || held;
    $disconnect.disabled = held;
    $reconnect.title = held ? '커밋하거나 롤백한 뒤에 다시 접속할 수 있습니다' : '접속을 끊고 새로 접속';
    $disconnect.title = held ? '커밋하거나 롤백한 뒤에 끊을 수 있습니다' : '접속을 끊음';
    drawIdle();
    $run.disabled = running;
    $runAll.disabled = running;
    $stop.disabled = !running;
    // 자동 커밋을 켰어도 START TRANSACTION으로 연 변경이 남아 있으면 버튼으로 끝낼 수 있어야 한다.
    $commit.disabled = running || (status.autocommit && !status.dirty);
    $rollback.disabled = running || (status.autocommit && !status.dirty);
    // 커밋하지 않은 변경이 있으면 창 전체의 색을 바꾼다.
    root.classList.toggle('dirty', on && status.dirty);
    root.classList.toggle('running', on && running);
    $txn.textContent = !on ? '' : status.dirty ? '● 커밋하지 않은 변경이 있습니다' : status.autocommit ? '자동 커밋 켜짐' : '';
    $txn.className = `db-txn${status.dirty ? ' dirty' : ''}`;
    $server.textContent = on ? `${session.info.read_only ? '읽기 전용 · ' : ''}${session.product}` : '';
    $server.title = !on ? '' : kindOf() === 'sqlite' ? `${session.info.database}\n드라이버 ${session.driver}` : `${session.product}\n사용자 ${session.user} · 드라이버 ${session.driver} · 시간대 ${session.zone}`;
  }

  function connMenu(ev) {
    const items = [];
    if (connected()) {
      items.push(
        { caption: `${session.product} · 드라이버 ${session.driver}${session.zone ? ` · 시간대 ${session.zone}` : ''}` },
        { caption: `${count(session.idle_minutes)}분 동안 쓰지 않으면 접속을 끊습니다(커밋하지 않은 변경이 있으면 끊지 않음)` },
        { label: '접속 끊기', action: () => disconnect() },
        { label: '다시 접속', action: () => reconnect() },
        { label: '목록 새로 고침', action: () => loadSchemas() },
      );
    } else if (conn) {
      items.push({ label: '접속 정보 편집…', action: () => showDbConnForm(conn, afterForm) });
    }
    items.push({ label: '+ 접속 정보 추가…', action: () => showDbConnForm(null, (info, thenConnect, once) => { if (!connected()) afterForm(info, thenConnect, once); }) });
    showMenu(ev, items);
  }

  // ───────────────────────── 왼쪽 목록 ─────────────────────────

  const emptyGroups = () => ({ table: { open: true, list: [] }, view: { open: false, list: [] } });

  async function loadSchemas() {
    if (!connected()) return;
    const own = handle;
    const opened = new Set(schemas.filter((schema) => schema.open).map((schema) => schema.name));
    treeLoading = true;
    treeError = '';
    drawTree();
    try {
      const listed = await invoke('db_schemas', { handle: own });
      if (handle !== own) return;
      const now = session.schema;
      schemas = listed.nodes.map((node) => ({ name: node.name, open: false, loaded: false, loading: false, error: '', more: false, groups: emptyGroups() }));
      // 지금 스키마(데이터베이스)를 맨 위에 둔다.
      schemas.sort((a, b) => (b.name === now) - (a.name === now));
      treeError = listed.more ? '스키마가 너무 많아 일부만 표시됩니다.' : '';
      treeLoading = false;
      drawTree();
      // 지금 스키마와 보고 있던 스키마는 바로 펼친다.
      for (const schema of schemas) if (schema.name === now || opened.has(schema.name)) openSchema(schema, true);
    } catch (err) {
      if (handle !== own) return;
      treeLoading = false;
      treeError = String(err);
      drawTree();
      applyLost(err);
    }
  }

  /** 접속이 끊겨서 난 오류면 접속 화면으로 돌아간다. */
  function applyLost(err) {
    if (connected() && /접속이 끊겼습니다|실행 환경이 종료되었습니다/.test(String(err))) {
      const own = handle;
      dropSession(String(err));
      invoke('db_disconnect', { handle: own }).catch(() => {});
    }
  }

  async function openSchema(schema, fresh = false) {
    schema.open = true;
    if (schema.loaded && !fresh) { drawTree(); return; }
    if (schema.loading) return;
    const own = handle;
    schema.loading = true;
    schema.error = '';
    drawTree();
    try {
      const listed = await invoke('db_objects', { handle: own, schema: schema.name });
      if (handle !== own) return;
      const old = new Map([...schema.groups.table.list, ...schema.groups.view.list].map((object) => [`${object.kind}:${object.name}`, object]));
      const groups = { table: { open: schema.groups.table.open, list: [] }, view: { open: schema.groups.view.open, list: [] } };
      for (const node of listed.nodes) {
        const before = old.get(`${node.kind}:${node.name}`);
        groups[node.kind === 'view' ? 'view' : 'table'].list.push({ kind: node.kind, name: node.name, comment: node.comment, open: !!before?.open, columns: before?.columns || null, loading: false, error: '' });
      }
      schema.groups = groups;
      schema.more = listed.more;
      schema.loaded = true;
    } catch (err) {
      if (handle !== own) return;
      schema.error = String(err);
      applyLost(err);
    }
    schema.loading = false;
    drawTree();
  }

  async function openObject(schema, object) {
    object.open = true;
    if (object.columns || object.loading) { drawTree(); return; }
    const own = handle;
    object.loading = true;
    object.error = '';
    drawTree();
    try {
      const listed = await invoke('db_columns', { handle: own, schema: schema.name, table: object.name });
      if (handle !== own) return;
      object.columns = listed.nodes;
    } catch (err) {
      if (handle !== own) return;
      object.error = String(err);
      applyLost(err);
    }
    object.loading = false;
    drawTree();
  }

  function drawTree() {
    const keep = $tree.scrollTop;
    const needle = filter.trim().toLowerCase();
    const hit = (name) => !needle || name.toLowerCase().includes(needle);
    const nodes = [];
    const line = (depth, twist, icon, name, detail, tip, cls = '') => {
      const el = make('div', `db-node ${cls}`);
      el.style.paddingLeft = `${6 + depth * 14}px`;
      el.append(make('span', 'db-twist', twist), make('span', 'db-icon', icon), make('span', 'db-name', name));
      if (detail) el.append(make('span', 'db-detail', detail));
      if (tip) el.title = tip;
      nodes.push(el);
      return el;
    };
    const note = (depth, text, cls = '') => {
      const el = make('div', `db-node db-note ${cls}`, text);
      el.style.paddingLeft = `${6 + depth * 14 + 14}px`;
      nodes.push(el);
    };
    if (treeLoading) note(0, '목록을 읽는 중…');
    if (treeError) note(0, treeError, 'bad');
    const unit = kindOf() === 'mysql' ? '데이터베이스' : '스키마';
    for (const schema of schemas) {
      const tables = schema.groups.table.list.filter((object) => hit(object.name));
      const views = schema.groups.view.list.filter((object) => hit(object.name));
      // 걸러 보는 중에는 맞는 객체가 있는 스키마(와 이름이 맞는 스키마)만 남긴다. 아직 읽지 않은 스키마는 이름으로만 본다.
      if (needle && !hit(schema.name) && !tables.length && !views.length) continue;
      const head = line(0, schema.open ? '▾' : '▸', '⛁', schema.name, schema.name === session?.schema ? '현재' : '', `${unit} ${schema.name}`, 'db-schema');
      head.onclick = () => { if (schema.open) { schema.open = false; drawTree(); } else openSchema(schema); };
      head.oncontextmenu = (ev) => schemaMenu(ev, schema);
      if (!schema.open) continue;
      if (schema.loading) note(1, '읽는 중…');
      if (schema.error) note(1, schema.error, 'bad');
      if (!schema.loaded) continue;
      for (const [key, labelText, list] of [['table', '테이블', tables], ['view', '뷰', views]]) {
        const group = schema.groups[key];
        if (!group.list.length) continue;
        const open = group.open || (!!needle && list.length > 0);
        const groupLine = line(1, open ? '▾' : '▸', '', `${labelText} (${count(list.length)}${needle ? `/${count(group.list.length)}` : ''})`, '', '', 'db-group');
        groupLine.onclick = () => { group.open = !open; drawTree(); };
        if (!open) continue;
        for (const object of list) {
          const row = line(2, object.open ? '▾' : '▸', object.kind === 'view' ? '◫' : '▦', object.name, '', object.comment ? `${object.name}\n${object.comment}` : object.name, 'db-object');
          row.onclick = () => { if (object.open) { object.open = false; drawTree(); } else openObject(schema, object); };
          row.ondblclick = () => putQuery(schema, object);
          row.oncontextmenu = (ev) => objectMenu(ev, schema, object);
          if (!object.open) continue;
          if (object.loading) note(3, '읽는 중…');
          if (object.error) note(3, object.error, 'bad');
          for (const column of object.columns || []) {
            const col = line(3, '', column.key ? '🔑' : '·', column.name, column.detail, column.comment ? `${column.name} ${column.detail}\n${column.comment}` : `${column.name} ${column.detail}`, 'db-column');
            col.ondblclick = () => insertNames([column.name]);
          }
        }
      }
      if (schema.more) note(1, '객체가 너무 많아 일부만 표시됩니다.', 'bad');
      if (schema.loaded && !schema.groups.table.list.length && !schema.groups.view.list.length) note(1, '볼 수 있는 테이블·뷰가 없습니다.');
    }
    if (!treeLoading && !schemas.length && !treeError) note(0, `접근할 수 있는 ${unit}가 없습니다.`);
    $tree.replaceChildren(...nodes);
    $tree.scrollTop = keep;
  }

  /**
   * 스키마 이름까지 붙인 이름. 필요한 이름만 따옴표로 감싼다. 늘 스키마를 붙인다: 편집기에서 USE나
   * ALTER SESSION SET CURRENT_SCHEMA를 실행했으면 "지금 스키마"가 목록이 아는 것과 달라, 이름만 적으면 다른 테이블을 본다.
   */
  async function qualified(schema, object) {
    // SQLite의 main은 연 파일 자신이라 적지 않는다. 임시 테이블이 있으면 같은 이름이 그쪽을 가리킬 수 있으므로 적는다.
    const plain = kindOf() === 'sqlite' && schema.name === 'main' && !schemas.some((other) => other.name === 'temp');
    const names = plain ? [object.name] : [schema.name, object.name];
    const quoted = await invoke('db_quote', { names, kind: kindOf() });
    return quoted.join('.');
  }

  async function insertNames(names) {
    const quoted = await invoke('db_quote', { names, kind: kindOf() }).catch(() => names);
    insertText(quoted.join(', '));
  }

  /**
   * 편집기의 `start`~`end`를 `text`로 바꾼다. 되돌리기(Ctrl+Z)가 되게 편집 명령으로 넣는다.
   * 이 항목이 가려져 초점을 받지 못하면(목록을 읽느라 기다리는 사이 사용자가 다른 항목으로 갔다) 편집 명령은 초점이 있는
   * 다른 칸(터미널일 수도 있다)에 들어간다: 그때는 칸에 바로 적는다.
   */
  function typeInto(start, end, text) {
    $text.focus();
    if (document.activeElement === $text) {
      $text.setSelectionRange(start, end);
      document.execCommand('insertText', false, text);
    } else {
      $text.setRangeText(text, start, end, 'end');
      $text.dispatchEvent(new Event('input', { bubbles: true }));
    }
  }

  function insertText(text) {
    typeInto($text.selectionStart, $text.selectionEnd, text);
  }

  /**
   * 문장을 편집기의 끝에 새 문장으로 붙이고, 바로 조건을 이어 적거나 Ctrl+Enter로 돌릴 수 있게 그 문장의 끝(`;` 앞)에 커서를 둔다.
   * 앞의 글이 끝나지 않았으면 새 문장이 거기에 이어져 한 문장으로 실행된다(`;`가 없는 조회, `/`가 있어야 끝나는 Oracle의
   * 패키지, DELIMITER를 바꿔 둔 글): 사이에 무엇을 넣어야 따로 떨어지는지는 문장을 나누는 쪽(앱)에 묻는다.
   */
  async function putStatement(sql) {
    for (let tries = 0; tries < 3; tries++) {
      const whole = $text.value;
      const body = whole.replace(/\s+$/, '');
      const glue = body ? await invoke('db_joiner', { text: body, sql, kind: kindOf() }) : '';
      // 기다리는 사이 글이 바뀌었으면 다시 본다.
      if ($text.value !== whole) continue;
      if (glue == null) {
        setStatus('편집기에 닫지 않은 주석이나 문자열이 있어 문장을 넣지 않았습니다.');
        return false;
      }
      typeInto(body.length, whole.length, glue + sql);
      const at = $text.value.length - (sql.endsWith(';') ? 1 : 0);
      $text.setSelectionRange(at, at);
      $text.scrollTop = $text.scrollHeight;
      $text.scrollLeft = 0;
      syncScroll();
      return true;
    }
    return false;
  }

  /**
   * 테이블을 조회하는 문장을 포맷해 편집기에 넣는다. 실행하지는 않는다: 조건을 적고 돌리는 것은 사용자가 한다
   * (큰 테이블을 눌렀다고 바로 조회가 나가지 않게).
   */
  async function putQuery(schema, object, what = '*') {
    const own = handle;
    try {
      const name = await qualified(schema, object);
      const sql = await invoke('db_format', { text: `select ${what} from ${name};`, kind: kindOf() });
      if (handle === own && connected()) await putStatement(sql);
    } catch (err) {
      setStatus(String(err));
    }
  }

  function schemaMenu(ev, schema) {
    ev.preventDefault();
    const items = [{ caption: schema.name }, { label: '새로 고침', action: () => openSchema(schema, true) }, { label: '이름을 편집기에 넣기', action: () => insertNames([schema.name]) }];
    if (kindOf() === 'mysql') {
      items.push({ label: '기본 데이터베이스로 지정', action: async () => {
        const [name] = await invoke('db_quote', { names: [schema.name], kind: 'mysql' });
        const ran = await runSource(`USE ${name}`, 0, 0, 'all', current);
        if (ran && !ran.statements[0]?.error) { session.schema = schema.name; drawTree(); }
      } });
    }
    showMenu(ev, items);
  }

  function objectMenu(ev, schema, object) {
    ev.preventDefault();
    showMenu(ev, [
      { caption: object.comment ? `${object.name} — ${object.comment}` : object.name },
      { label: 'SELECT 문을 편집기에 넣기', action: () => putQuery(schema, object) },
      { label: '열 이름을 나열한 SELECT 문을 편집기에 넣기', action: () => insertSelect(schema, object) },
      { label: 'COUNT 문을 편집기에 넣기', action: () => putQuery(schema, object, 'count(*)') },
      { label: '이름을 편집기에 넣기', action: async () => insertText(await qualified(schema, object)) },
      { label: 'DDL 보기', action: () => showDdl(schema, object) },
      { label: '열 새로 고침', action: () => { object.columns = null; openObject(schema, object); } },
    ]);
  }

  /** 열 이름을 모두 적은 조회 문장을 편집기에 넣는다(열을 골라 지우기 좋게). */
  async function insertSelect(schema, object) {
    if (!object.columns) await openObject(schema, object);
    const columns = object.columns?.length ? await invoke('db_quote', { names: object.columns.map((column) => column.name), kind: kindOf() }).catch(() => null) : null;
    return putQuery(schema, object, columns ? columns.join(', ') : '*');
  }

  async function showDdl(schema, object) {
    setStatus('DDL을 읽는 중…');
    try {
      const text = await invoke('db_ddl', { handle, schema: schema.name, name: object.name, view: object.kind === 'view' });
      setStatus('');
      const pre = make('pre', 'db-ddl', text);
      const copy = button('복사', '', () => invoke('clipboard_write', { text }).then(() => setStatus('복사했습니다.')).catch((err) => setStatus(String(err))));
      const put = button('편집기에 넣기', '', () => { close(); insertText(text); });
      const buttons = make('div', 'ssh-buttons');
      buttons.append(copy, put);
      const close = openPopup(`${object.kind === 'view' ? '뷰' : '테이블'} ${schema.name}.${object.name}`, [pre, buttons]);
    } catch (err) {
      setStatus(String(err));
      applyLost(err);
    }
  }

  // ───────────────────────── 편집기 ─────────────────────────

  let painted = null;

  function paint() {
    const text = $text.value;
    const lines = (text.match(/\n/g)?.length || 0) + 1;
    if ($gutter.dataset.lines !== String(lines)) {
      let numbers = '';
      for (let i = 1; i <= lines; i++) numbers += `${i}\n`;
      $gutter.textContent = numbers;
      $gutter.dataset.lines = String(lines);
    }
    const plain = text.length > MAX_HIGHLIGHT;
    $sheet.classList.toggle('plain', plain);
    if (plain) { $paint.textContent = ''; painted = null; return; }
    if (painted === text) return;
    // 끝의 줄 바꿈 뒤에도 한 줄이 있어야 높이가 편집 칸과 같다.
    $paint.innerHTML = `${paintSql(text, words, kindOf())}\n `;
    painted = text;
  }

  const syncScroll = () => {
    // 강조한 글은 굴리지 않고 옮긴다(편집 칸의 스크롤 막대만큼 굴릴 수 있는 길이가 달라 끝에서 어긋나지 않게).
    $paint.style.transform = `translate(${-$text.scrollLeft}px, ${-$text.scrollTop}px)`;
    $gutter.scrollTop = $text.scrollTop;
  };

  // 화면 배치를 다시 지으면(다른 항목을 보다 돌아오면) 창을 떼었다 붙이면서 스크롤이 맨 위로 돌아가는데 scroll 사건은 오지 않는다.
  // 그대로 두면 강조한 글만 옛 자리에 남아 실제 글·커서와 어긋나므로, 보던 자리를 적어 두었다가 되돌린다.
  let held = null;
  const scrolled = [$text, $tree, $grid];
  function freeze() {
    if (held || !root.isConnected || root.clientHeight === 0) return;
    held = scrolled.map((el) => [el.scrollTop, el.scrollLeft]);
  }
  function resync() {
    if (held && root.clientHeight > 0) {
      scrolled.forEach((el, at) => { [el.scrollTop, el.scrollLeft] = held[at]; });
      held = null;
    }
    syncScroll();
  }

  /** 한 프레임에 한 번만 다시 칠한다(한글을 조합하는 동안 글자마다 전체를 칠하지 않게). */
  let paintQueued = false;
  function paintSoon() {
    if (paintQueued) return;
    paintQueued = true;
    requestAnimationFrame(() => { paintQueued = false; if (!disposed) { paint(); syncScroll(); } });
  }

  /** 편집 칸의 글과 커서를 지금 탭에 옮겨 적는다. */
  function syncTab() {
    if (!current) return;
    current.text = $text.value;
    current.start = $text.selectionStart;
    current.end = $text.selectionEnd;
    current.top = $text.scrollTop;
    current.left = $text.scrollLeft;
  }

  function showTab(tab, force = false) {
    if (tab !== current || force) {
      if (!force) syncTab();
      current = tab;
      $text.value = tab.text;
      $text.setSelectionRange(tab.start, tab.end);
      painted = null;
      paint();
      $text.scrollTop = tab.top;
      $text.scrollLeft = tab.left;
      syncScroll();
    }
    drawTabs();
    drawResults();
  }

  function drawTabs() {
    const nodes = tabs.map((tab) => {
      const el = make('button', `db-tab${tab === current ? ' on' : ''}`, tab.title);
      el.title = tab.text.length > MAX_SAVED_CHARS ? `${tab.title} — ${count(MAX_SAVED_CHARS)}자를 넘어 다시 시작하면 복원되지 않습니다` : '더블클릭: 이름 바꾸기';
      if (tab.text.length > MAX_SAVED_CHARS) el.classList.add('big');
      el.onclick = () => { showTab(tab); $text.focus(); };
      el.ondblclick = async () => {
        const name = await ask('탭 이름', '', tab.title);
        if (name?.trim()) { tab.title = name.trim().slice(0, 40); drawTabs(); onChange(); }
      };
      if (tabs.length > 1) {
        const close = make('span', 'db-tab-close', '×');
        close.title = '탭 닫기';
        close.onclick = (ev) => { ev.stopPropagation(); closeTab(tab); };
        el.append(close);
      }
      return el;
    });
    if (tabs.length < MAX_TABS) nodes.push(button('+', '새 SQL 탭', () => addTab()));
    $tabs.replaceChildren(...nodes);
  }

  function addTab(text = '') {
    if (tabs.length >= MAX_TABS) { setStatus(`SQL 탭은 ${MAX_TABS}개까지 엽니다.`); return null; }
    let n = tabs.length + 1;
    while (tabs.some((tab) => tab.title === `SQL ${n}`)) n += 1;
    const tab = newTab(`SQL ${n}`, text);
    tabs.push(tab);
    showTab(tab);
    $text.focus();
    onChange();
    return tab;
  }

  function closeTab(tab) {
    if (tabs.length <= 1) return;
    if ((tab === current ? $text.value : tab.text).trim() && !confirm(`"${tab.title}" 탭을 닫을까요? 입력한 SQL이 사라집니다.`)) return;
    dropResults(tab);
    const at = tabs.indexOf(tab);
    tabs.splice(at, 1);
    if (tab === current) {
      current = null;
      showTab(tabs[Math.min(at, tabs.length - 1)], true);
    } else {
      drawTabs();
    }
    onChange();
  }

  $text.addEventListener('input', () => {
    paintSoon();
    clearTimeout(saveTimer);
    saveTimer = setTimeout(() => { syncTab(); drawTabs(); onChange(); }, SAVE_MS);
  });
  $text.addEventListener('scroll', syncScroll);
  $text.addEventListener('keydown', (ev) => {
    // 한글을 조합하는 중의 글쇠는 입력기의 것이다(조합이 끝나면 진짜 글쇠가 다시 온다).
    if (ev.isComposing || ev.keyCode === 229) return;
    if (ev.key === 'Enter' && ev.ctrlKey) {
      ev.preventDefault();
      ev.stopPropagation();
      // 누르고 있으면 짧은 문장이 거듭 실행된다: 반복해서 온 글쇠로는 실행하지 않는다.
      if (!ev.repeat) run(ev.shiftKey ? 'all' : 'current');
    } else if (ev.key === 'Tab' && !ev.ctrlKey && !ev.altKey) {
      ev.preventDefault();
      const { selectionStart: from, selectionEnd: to, value } = $text;
      const many = value.slice(from, to).includes('\n');
      if (many || ev.shiftKey) {
        // 여러 줄을 골랐으면 고른 글을 지우지 않고 줄마다 들여 쓴다. Shift+Tab은 그 줄들을 내어 쓴다(초점을 밖으로 보내지 않는다).
        const head = value.lastIndexOf('\n', from - 1) + 1;
        const stop = value.indexOf('\n', to);
        const tail = many ? (value[to - 1] === '\n' ? to - 1 : to) : (stop < 0 ? value.length : stop);
        const lines = value.slice(head, tail);
        const changed = ev.shiftKey ? lines.replace(/^( {1,4}|\t)/gm, '') : lines.replace(/^/gm, '    ');
        if (changed !== lines) {
          $text.setSelectionRange(head, tail);
          if (changed) document.execCommand('insertText', false, changed);
          else document.execCommand('delete');
          if (many) $text.setSelectionRange(head, head + changed.length);
          else { const at = Math.max(head, from - (lines.length - changed.length)); $text.setSelectionRange(at, at); }
        }
      } else {
        document.execCommand('insertText', false, '    ');
      }
    } else if (ev.altKey && ev.shiftKey && ev.code === 'KeyF') {
      ev.preventDefault();
      format();
    }
  });

  /** SQL을 보기 좋게 다시 쓴다. 고른 부분이 있으면 그 부분만. 되돌리기(Ctrl+Z)로 돌아갈 수 있게 편집 명령으로 넣는다. */
  async function format() {
    const start = $text.selectionStart;
    const end = $text.selectionEnd;
    const part = start !== end;
    const before = part ? $text.value.slice(start, end) : $text.value;
    if (!before.trim()) return;
    const whole = $text.value;
    const after = await invoke('db_format', { text: before, kind: kindOf() }).catch((err) => { setStatus(String(err)); return null; });
    // 기다리는 사이 글이 바뀌었으면 넣지 않는다.
    if (after == null || $text.value !== whole) return;
    if (after === before) { setStatus('정리할 내용이 없습니다.'); return; }
    $text.focus();
    if (part) $text.setSelectionRange(start, end);
    else $text.select();
    document.execCommand('insertText', false, after);
    if (part) $text.setSelectionRange(start, start + after.length);
    else $text.setSelectionRange(0, 0);
    setStatus('SQL을 정리했습니다(Ctrl+Z로 되돌리기).');
  }

  // ───────────────────────── 실행 ─────────────────────────

  function setRunning(on) {
    running = on;
    // 문장이 끝난 때부터 다시 센다(남은 시간은 다음 알림 때 새로 받는다).
    idleLeft = Infinity;
    drawBar();
    onChange();
  }

  function run(mode) {
    if (!connected() || running) return null;
    syncTab();
    const start = $text.selectionStart;
    const end = $text.selectionEnd;
    return runSource(current.text, start, end, mode === 'all' ? 'all' : start !== end ? 'selection' : 'current', current, true);
  }

  /**
   * 글을 돌리고 결과를 그 탭에 보인다. `fromEditor`면 오류가 난 자리로 커서를 옮긴다.
   * 위험한 문장이 있으면 한 번 묻고 다시 부른다.
   */
  async function runSource(source, start, end, mode, tab, fromEditor = false) {
    if (!connected() || running) return null;
    const own = handle;
    setRunning(true);
    const began = performance.now();
    let ran = null;
    try {
      ran = await invoke('db_run', { handle: own, source, start, end, mode, confirmed: false, page: PAGE });
      if (ran.confirm.length) {
        const list = ran.confirm.slice(0, 8).map((one) => `• ${one.text}\n   → ${one.reason}`).join('\n');
        const more = ran.confirm.length > 8 ? `\n… 그 밖에 ${ran.confirm.length - 8}개` : '';
        const where = session.info.read_only ? '' : `\n\n접속: ${title()}`;
        if (!confirm(`주의가 필요한 문장이 있습니다. 실행할까요?\n\n${list}${more}${where}`)) { ran = null; return null; }
        if (handle !== own) return null;
        ran = await invoke('db_run', { handle: own, source, start, end, mode, confirmed: true, page: PAGE });
      }
    } catch (err) {
      if (handle === own) {
        addLog(tab, 'bad', String(err));
        tab.shown = 'log';
        if (tab === current) drawResults();
        setStatus(String(err));
        applyLost(err);
      }
      return null;
    } finally {
      if (handle === own) setRunning(false);
    }
    if (handle !== own || !ran) return null;
    showRan(tab, ran, Math.round(performance.now() - began), fromEditor ? source : null);
    applyStatus(ran.state);
    return ran;
  }

  function addLog(tab, level, text, extra = null) {
    tab.log.push({ at: new Date().toTimeString().slice(0, 8), level, text, extra });
    if (tab.log.length > MAX_LOG) tab.log.splice(0, tab.log.length - MAX_LOG);
  }

  /** 그 탭의 결과를 버린다(열어 둔 결과는 서버에서도 닫는다). */
  function dropResults(tab) {
    for (const result of tab.results) {
      if (result.cursor != null && connected()) invoke('db_cursor_close', { handle, cursor: result.cursor }).catch(() => {});
    }
    tab.results = [];
  }

  function showRan(tab, ran, elapsed, editorSource) {
    dropResults(tab);
    let rowsets = 0;
    let failed = null;
    for (const done of ran.statements) {
      const where = ran.statements.length > 1 || done.line > 1 ? `${done.line}번째 줄 · ` : '';
      const head = headOf(done.sql);
      if (done.error) {
        failed = done;
        addLog(tab, 'bad', `${where}${head}`, done.error.message);
        continue;
      }
      const parts = [];
      for (const result of done.results) {
        if (result.kind === 'rows') {
          rowsets += 1;
          parts.push(`${count(result.rows.length)}행${result.more ? ' (더 있음)' : ''}`);
          if (tab.results.length < MAX_RESULTS) {
            tab.results.push({
              title: `결과 ${tab.results.length + 1}`, sql: done.sql, columns: result.columns, rows: result.rows, more: !!result.more,
              cursor: result.cursor ?? null, requery: done.requery && !!result.more, exportable: done.kind === 'query' && done.results.length === 1,
              page: PAGE, ms: done.ms, picked: null, fetching: false,
            });
          }
        } else if (done.kind === 'dml' || result.count > 0) {
          parts.push(`${count(result.count)}행 적용`);
        }
      }
      if (!parts.length) parts.push('완료');
      addLog(tab, 'ok', `${where}${head}`, `${parts.join(' · ')} · ${count(done.ms)}ms`);
      for (const warning of done.warnings) addLog(tab, 'warn', `경고: ${warning}`);
      if (done.output) addLog(tab, 'out', 'DBMS_OUTPUT', done.output);
    }
    if (rowsets > MAX_RESULTS) addLog(tab, 'warn', `결과가 ${count(rowsets)}개여서 앞의 ${MAX_RESULTS}개만 표로 표시합니다.`);
    if (ran.skipped) addLog(tab, 'warn', failed ? `오류가 발생해 뒤의 문장 ${count(ran.skipped)}개는 실행하지 않았습니다.` : `중지해서 문장 ${count(ran.skipped)}개는 실행하지 않았습니다.`);
    tab.shown = failed || !tab.results.length ? 'log' : 0;
    if (tab === current) drawResults();
    const summary = failed ? `오류: ${failed.error.message.split('\n')[0]}` : `문장 ${count(ran.statements.length)}개를 실행했습니다 (${count(elapsed)}ms)`;
    setStatus(summary);
    // 오류가 난 자리(서버가 알려 주면 그 글자, 아니면 그 문장의 처음)로 커서를 옮긴다. 그 사이 글을 고쳤으면 옮기지 않는다.
    if (failed && editorSource != null && tab === current && $text.value === editorSource) {
      const at = failed.error.position ?? failed.start;
      $text.focus();
      $text.setSelectionRange(at, at);
    }
  }

  async function cancel() {
    if (!connected() || !running) return;
    setStatus('중지하는 중…');
    await invoke('db_cancel', { handle }).catch((err) => setStatus(String(err)));
  }

  async function finish(command, text) {
    if (!connected() || running) return;
    const own = handle;
    setRunning(true);
    try {
      const next = await invoke(command, { handle: own });
      if (handle !== own) return;
      addLog(current, 'ok', text);
      setStatus(text);
      setRunning(false);
      applyStatus(next);
      if (current.shown === 'log') drawResults();
    } catch (err) {
      if (handle !== own) return;
      setRunning(false);
      addLog(current, 'bad', String(err));
      setStatus(String(err));
      current.shown = 'log';
      drawResults();
      applyLost(err);
      // 실패한 커밋을 서버가 통째로 되돌렸을 수 있다: 앱이 서버에 다시 맞춘 상태(미커밋 여부)를 받아 보인다.
      if (connected() && handle === own) applyStatus(await invoke('db_state', { handle: own }).catch(() => null));
    }
  }

  // ───────────────────────── 결과 ─────────────────────────

  let drawn = 0;        // 표에 그린 줄 수
  let nudged = 0;       // 사용자가 표를 마지막으로 굴린 때(스스로 다음 줄을 가져오지 않으려고 본다)
  const shownResult = () => (typeof current.shown === 'number' ? current.results[current.shown] : null);

  function drawResults() {
    const nodes = [];
    const logTab = make('button', `db-tab${current.shown === 'log' ? ' on' : ''}`, '메시지');
    logTab.onclick = () => { current.shown = 'log'; drawResults(); };
    nodes.push(logTab);
    current.results.forEach((result, at) => {
      const el = make('button', `db-tab${current.shown === at ? ' on' : ''}`, result.title);
      el.title = headOf(result.sql, 300);
      el.onclick = () => { current.shown = at; drawResults(); };
      nodes.push(el);
    });
    $resultTabs.replaceChildren(...nodes);
    const result = shownResult();
    $log.hidden = !!result;
    $grid.hidden = !result;
    $foot.hidden = !result;
    $detail.hidden = true;
    if (!result) { drawLog(); return; }
    const head = make('tr');
    const corner = make('th', 'tbl-no', '#');
    head.append(corner);
    for (const column of result.columns) {
      const th = make('th', column.kind === 'n' ? 'num' : '', column.name);
      th.title = column.type ? `${column.name} · ${column.type}` : column.name;
      head.append(th);
    }
    $head.replaceChildren(head);
    $body.replaceChildren();
    drawn = 0;
    $grid.scrollTop = 0;
    $grid.scrollLeft = 0;
    drawMore();
    drawFoot();
  }

  function drawMore() {
    const result = shownResult();
    if (!result) return;
    const until = Math.min(result.rows.length, drawn + CHUNK);
    const rows = [];
    for (let r = drawn; r < until; r++) {
      const tr = make('tr');
      tr.append(make('td', 'tbl-no', String(r + 1)));
      const values = result.rows[r];
      for (let c = 0; c < result.columns.length; c++) {
        const view = cellView(values[c]);
        const td = make('td', `${result.columns[c].kind === 'n' ? 'num ' : ''}${view.cls}`, view.text);
        if (view.tip) td.title = view.tip;
        if (result.picked && result.picked.row === r && result.picked.column === c) td.classList.add('sel');
        tr.append(td);
      }
      rows.push(tr);
    }
    $body.append(...rows);
    drawn = until;
  }

  function drawFoot() {
    const result = shownResult();
    if (!result) return;
    $count.textContent = `${count(result.rows.length)}행${result.more ? ' · 더 있음' : ''} · ${count(result.ms)}ms`;
    $more.hidden = !result.more || (result.cursor == null && !result.requery);
    $more.disabled = result.fetching || running;
    $more.textContent = result.fetching ? '가져오는 중…' : result.cursor != null ? `다음 ${count(PAGE)}행` : `${count(Math.min(result.page * 4, MAX_PAGE))}행까지 다시 조회`;
    if (result.requery && result.page >= MAX_PAGE) $more.hidden = true;
    $export.hidden = !result.exportable;
    $export.disabled = running;
  }

  /** 줄을 더 가져온다: 열어 둔 결과(Oracle)에서 이어 읽거나, 같은 조회를 더 많은 줄로 다시 돌린다(MySQL). */
  async function fetchMore() {
    const result = shownResult();
    const tab = current;
    if (!result || !result.more || result.fetching || running || !connected()) return;
    const own = handle;
    result.fetching = true;
    drawFoot();
    try {
      if (result.cursor != null) {
        const got = await invoke('db_fetch', { handle: own, cursor: result.cursor, page: PAGE });
        if (handle !== own) return;
        result.rows.push(...got.rows);
        result.more = got.more;
        if (!got.more) result.cursor = null;
        if (shownResult() === result && current === tab) drawMore();
      } else if (result.requery) {
        const page = Math.min(result.page * 4, MAX_PAGE);
        setRunning(true);
        let ran;
        try {
          ran = await invoke('db_requery', { handle: own, sql: result.sql, page });
        } finally {
          if (handle === own) setRunning(false);
        }
        if (handle !== own) return;
        const done = ran.statements[0];
        const rows = done?.results.find((one) => one.kind === 'rows');
        // 접속이 끊겼으면 그 사실부터 화면에 옮긴다(아래에서 던지면 상태를 놓친다).
        if (done?.error || !rows) { applyStatus(ran.state); throw new Error(done?.error?.message || '결과를 받지 못했습니다.'); }
        const top = $grid.scrollTop;
        Object.assign(result, { columns: rows.columns, rows: rows.rows, more: !!rows.more, page, ms: done.ms, requery: !!rows.more, picked: null });
        applyStatus(ran.state);
        if (shownResult() === result && current === tab) { drawResults(); $grid.scrollTop = top; }
      }
    } catch (err) {
      if (handle !== own) return;
      // 열어 둔 결과가 닫혔으면(다른 결과에 밀렸거나 접속이 바뀜) 더 가져올 수 없다.
      result.cursor = null;
      result.more = false;
      result.requery = false;
      addLog(tab, 'bad', String(err.message || err));
      setStatus(String(err.message || err));
      applyLost(err);
    } finally {
      result.fetching = false;
      if (handle === own && shownResult() === result) drawFoot();
    }
  }

  async function exportResult() {
    const result = shownResult();
    if (!result || running || !connected()) return;
    const own = handle;
    setRunning(true);
    setStatus('내보내는 중… (조회를 다시 실행합니다)');
    try {
      const saved = await invoke('db_export', { handle: own, sql: result.sql, name: `${title()}-${result.title}` });
      if (handle !== own) return;
      setStatus(saved ? `${count(saved.rows)}행을 내보냈습니다: ${saved.path}` : '');
      if (saved) addLog(current, 'ok', `CSV로 내보냈습니다: ${saved.path}`, `${count(saved.rows)}행 · ${count(saved.ms)}ms`);
    } catch (err) {
      if (handle !== own) return;
      setStatus(String(err));
      addLog(current, 'bad', `내보내지 못했습니다: ${err}`);
      applyLost(err);
    } finally {
      if (handle === own) setRunning(false);
    }
  }

  function drawLog() {
    const nodes = current.log.map((entry) => {
      const el = make('div', `db-log-line ${entry.level}`);
      el.append(make('span', 'db-log-time', entry.at), make('span', 'db-log-text', entry.text));
      if (entry.extra) el.append(make(entry.level === 'out' || entry.level === 'bad' ? 'pre' : 'span', 'db-log-extra', entry.extra));
      return el;
    });
    if (!nodes.length) nodes.push(make('div', 'db-log-empty', '실행한 문장의 결과와 오류가 여기에 표시됩니다.'));
    $log.replaceChildren(...nodes);
    $log.scrollTop = $log.scrollHeight;
  }

  function pick(row, column) {
    const result = shownResult();
    if (!result) return;
    result.picked = { row, column };
    $body.querySelector('td.sel')?.classList.remove('sel');
    $body.children[row]?.children[column + 1]?.classList.add('sel');
    const value = result.rows[row]?.[column];
    const note = cellNote(value);
    $detail.replaceChildren(make('b', '', `${result.columns[column].name}${result.columns[column].type ? ` · ${result.columns[column].type}` : ''}${note ? ` · ${note}` : ''}`), document.createTextNode(value == null ? 'NULL' : cellFull(value)));
    $detail.hidden = false;
  }

  const copy = (text, what) => invoke('clipboard_write', { text }).then(() => setStatus(`${what} 복사했습니다.`)).catch((err) => setStatus(String(err)));

  function copyRows(result, rows) {
    const lines = [result.columns.map((column) => column.name).join('\t')];
    for (const row of rows.slice(0, COPY_ROWS)) lines.push(row.map(tsvCell).join('\t'));
    copy(lines.join('\n'), `${count(Math.min(rows.length, COPY_ROWS))}행을`);
  }

  const cellAt = (target) => {
    const td = target.closest?.('td');
    const tr = td?.parentElement;
    if (!td || !tr || tr.parentElement !== $body || td.cellIndex < 1) return null;
    return { row: tr.sectionRowIndex, column: td.cellIndex - 1 };
  };

  $grid.addEventListener('click', (ev) => {
    const at = cellAt(ev.target);
    if (at) pick(at.row, at.column);
  });
  $grid.addEventListener('contextmenu', (ev) => {
    const result = shownResult();
    if (!result) return;
    ev.preventDefault();
    const at = cellAt(ev.target);
    if (at) pick(at.row, at.column);
    const items = [];
    if (at) {
      items.push(
        { label: '셀 복사', action: () => { const value = result.rows[at.row][at.column]; copy(cellFull(value), cellNote(value) && value.e == null ? `셀의 앞부분만(${cellNote(value)})` : '셀을'); } },
        { label: '행 복사', action: () => copyRows(result, [result.rows[at.row]]) },
        { label: '열 이름 복사', action: () => copy(result.columns[at.column].name, '열 이름을') },
      );
    }
    items.push({ label: `가져온 행 모두 복사 (${count(Math.min(result.rows.length, COPY_ROWS))}행)`, action: () => copyRows(result, result.rows) });
    if (result.exportable) items.push({ label: 'CSV로 내보내기…', action: () => exportResult() });
    showMenu(ev, items);
  });
  $grid.addEventListener('keydown', (ev) => {
    const result = shownResult();
    if (!result?.picked) return;
    const { row, column } = result.picked;
    if (ev.ctrlKey && ev.key.toLowerCase() === 'c' && !String(getSelection())) {
      ev.preventDefault();
      copy(cellFull(result.rows[row][column]), '셀을');
      return;
    }
    const step = { ArrowUp: [-1, 0], ArrowDown: [1, 0], ArrowLeft: [0, -1], ArrowRight: [0, 1] }[ev.key];
    if (!step || ev.ctrlKey || ev.altKey) return;
    ev.preventDefault();
    const nextRow = Math.min(Math.max(row + step[0], 0), result.rows.length - 1);
    const nextColumn = Math.min(Math.max(column + step[1], 0), result.columns.length - 1);
    while (nextRow >= drawn && drawn < result.rows.length) drawMore();
    pick(nextRow, nextColumn);
    $body.children[nextRow]?.children[nextColumn + 1]?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  });
  for (const type of ['wheel', 'keydown', 'pointerdown']) $grid.addEventListener(type, () => { nudged = performance.now(); }, { passive: true });
  $grid.addEventListener('scroll', () => {
    const result = shownResult();
    if (!result || $grid.scrollTop + $grid.clientHeight < $grid.scrollHeight - 200) return;
    if (drawn < result.rows.length) drawMore();
    // 끝까지 내렸으면 다음 줄을 이어 읽는다(열어 둔 결과만. 다시 돌려야 하는 것은 단추로만). 사용자가 굴렸을 때만 한다.
    else if (result.more && result.cursor != null && performance.now() - nudged < 1500) fetchMore();
  });

  $filter.addEventListener('input', () => { filter = $filter.value; drawTree(); });
  for (const type of ['keydown', 'pointerdown', 'wheel']) root.addEventListener(type, active, { passive: true, capture: true });
  root.addEventListener('keydown', (ev) => {
    if (ev.key === 'Enter' && ev.ctrlKey && connected() && ev.target !== $text) {
      ev.preventDefault();
      if (!ev.repeat) run(ev.shiftKey ? 'all' : 'current');
    }
  });

  const reloadAfterInstall = () => { if (!disposed && !connected()) loadKnown(); };
  installWatchers.add(reloadAfterInstall);
  // DB 접속 정보를 가져왔으면(이 화면이나 설정 → 접속 정보에서) 목록을 다시 읽는다. 접속해 있는 것은 그대로 쓴다.
  const offImported = onConnsImported((kind) => { if (kind === 'db' && !disposed) loadKnown(); });

  drawBar();
  drawGate();
  drawTabs();
  showTab(current, true);

  const view = {
    ready: loadKnown(),
    focus: () => { if (connected()) $text.focus(); else ($gate.querySelector('input, .s3-go, button') || $gate).focus(); },
    title,
    state: () => {
      syncTab();
      return {
        conn: conn?.id || '', name: conn ? labelOf(conn) : '', kind: conn?.kind || '',
        // 너무 긴 SQL은 적지 않는다(탭에 표시해 둔다).
        tabs: tabs.map((tab) => ({ title: tab.title, text: tab.text.length <= MAX_SAVED_CHARS ? tab.text : '' })),
        active: tabs.indexOf(current), side: Math.round(sideWidth), edit: Math.round(editShare * 100) / 100,
      };
    },
    /** 사이드바의 색: 커밋하지 않은 변경이 있으면 빨강, 실행 중이면 노랑. */
    tone: () => (connected() && status.dirty ? 'fail' : connected() && running ? 'busy' : ''),
    async close() {
      if (connected() && !mayDrop('이 항목을 닫을까요?')) return false;
      return true;
    },
    dispose() {
      disposed = true;
      installWatchers.delete(reloadAfterInstall);
      offImported();
      clearTimeout(saveTimer);
      stopIdle();
      closedSinks.delete(goneHandle);
      if (handle != null) {
        const own = handle;
        closedSinks.delete(own);
        handle = null;
        invoke('db_cancel', { handle: own }).catch(() => {}).finally(() => invoke('db_disconnect', { handle: own }).catch(() => {}));
      }
      root.remove();
    },
    freeze,
    resync,
    conn: () => conn,
    connected,
    dirty: () => connected() && status.dirty,
    /** 닫으면 중지되는 일(없으면 빈 글). */
    work: () => (connected() && running ? 'SQL 실행 중' : ''),
    /** 닫으면 잃는 것이 있다: 커밋하지 않은 변경이 있거나 문장을 돌리는 중이다(끝나야 변경이 있는지 안다). */
    unsaved: () => connected() && (status.dirty || running),
    running: () => running,
    product: () => session?.product || '',
    run,
    // 아래는 시험과 다른 모듈이 쓰는 창구다.
    connect, disconnect, reconnect, cancel, format, addTab, showTab, loadSchemas, openSchema, openObject, putQuery, insertSelect, fetchMore, runSource,
    idleLeft: () => idleLeft,
    commit: () => finish('db_commit', '커밋했습니다.'),
    rollback: () => finish('db_rollback', '롤백했습니다.'),
    text: () => { syncTab(); return current.text; },
    setText: (text) => { $text.value = text; $text.setSelectionRange(text.length, text.length); syncTab(); painted = null; paint(); },
    select: (start, end) => { $text.setSelectionRange(start, end); },
    tabs: () => tabs,
    current: () => current,
    schemas: () => schemas,
    status: () => status,
    session: () => session,
    problem: () => gateProblem,
    root,
  };
  return view;
}
